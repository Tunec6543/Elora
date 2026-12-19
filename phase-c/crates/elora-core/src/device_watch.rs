//! Deciding when a device is lost during a scan or a sample check (A2, step 3).
//!
//! Rules, on top of the classification in [`crate::device_error`]:
//! - a *definitive* error means the device is lost, at once;
//! - a *suspect* error is only counted; when the count reaches the threshold the
//!   device is re-probed (the scan root is stat'ed through [`Fs`] with a timeout);
//! - the probe confirms the loss if it times out or fails with a `DeviceLost`,
//!   `Suspect` or `NotFound` class error (a root that vanished right after
//!   suspicious errors is a vanished drive); it does not confirm if it succeeds
//!   or fails with `Permission` or `Other`;
//! - an unconfirmed probe resets the count and the scan goes on as before;
//! - errors of class `NotFound`, `Permission` and `Other` met during the scan never
//!   count toward device loss.
//!
//! A probe runs on a helper thread. The caller waits in short slices, so cancellation is noticed
//! within a slice even while the probe call itself is stuck. A probe that is not waited for
//! until its end (timeout or cancellation) is registered as an abandoned thread in the scan's
//! reservation (see `scan_workers`); it is uncounted when the thread exits. A timed-out or
//! cancelled probe ends the scan, so a scan leaves at most one probe thread behind.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::device_error::{DeviceErrorClass, classify_io};
use crate::fs::Fs;
use crate::progress::CancelToken;
use crate::scan_workers::Reservation;
use crate::{Error, Result};

/// How often a waiting probe looks at the cancellation flag.
const PROBE_SLICE: Duration = Duration::from_millis(10);

/// Suspect errors that trigger a re-probe.
pub const DEFAULT_SUSPECT_THRESHOLD: u32 = 3;
/// How long a re-probe may take before it counts as a loss.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// A directory read that takes this long triggers an immediate re-probe.
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// A directory read that takes this long ends the scan (`DeviceLost` if the device is confirmed lost,
/// a timeout error otherwise).
pub const DEFAULT_HANG_CAP: Duration = Duration::from_secs(120);

/// What the errors of one directory listing said about the device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Fault {
    /// A definitive device-loss error was met.
    pub lost: bool,
    /// Number of suspect errors met.
    pub suspects: u32,
}

impl Fault {
    pub(crate) fn note(&mut self, error: &io::Error) {
        match classify_io(error) {
            DeviceErrorClass::DeviceLost => self.lost = true,
            DeviceErrorClass::Suspect => self.suspects += 1,
            _ => {}
        }
    }
}

/// `true` if the error is of a class that confirms a lost device when it is the result of a re-probe.
fn confirms_loss(error: &io::Error) -> bool {
    matches!(
        classify_io(error),
        DeviceErrorClass::DeviceLost | DeviceErrorClass::Suspect | DeviceErrorClass::NotFound
    )
}

/// How a probe ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProbeOutcome {
    /// The device answered (or answered with an error that says nothing about its presence).
    Alive,
    /// The device is confirmed lost.
    Lost,
    /// The scan was cancelled while the probe was running.
    Cancelled,
}

/// Stats `path` through `fs` on a helper thread, waiting at most `timeout` and looking at `cancel`
/// every few milliseconds. A helper thread that has not finished when this returns (timeout or
/// cancellation) is registered as abandoned in `accounting` (if given).
pub(crate) fn probe(
    fs: &Arc<dyn Fs>,
    path: &Path,
    timeout: Duration,
    cancel: &CancelToken,
    accounting: Option<&Reservation>,
) -> ProbeOutcome {
    let (sender, receiver) = mpsc::channel();
    let ticket = accounting.map(Reservation::thread_ticket);
    let (ticket, notice) = match ticket {
        Some((ticket, notice)) => (Some(ticket), Some(notice)),
        None => (None, None),
    };
    let fs = Arc::clone(fs);
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let _notice = notice; // uncounts the thread when it exits, however it exits
        let _ = sender.send(fs.symlink_metadata(&path));
    });
    let abandon = || {
        if let Some(ticket) = &ticket {
            ticket.abandon();
        }
    };
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.is_cancelled() {
            abandon();
            return ProbeOutcome::Cancelled;
        }
        let now = Instant::now();
        if now >= deadline {
            abandon();
            return ProbeOutcome::Lost;
        }
        match receiver.recv_timeout(PROBE_SLICE.min(deadline - now)) {
            Ok(Ok(_)) => return ProbeOutcome::Alive,
            Ok(Err(error)) => {
                return if confirms_loss(&error) {
                    ProbeOutcome::Lost
                } else {
                    ProbeOutcome::Alive
                };
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // The probe thread died without an answer: nothing is known.
            Err(mpsc::RecvTimeoutError::Disconnected) => return ProbeOutcome::Alive,
        }
    }
}

/// Counts suspect errors and decides when the device counts as lost.
#[derive(Debug)]
pub(crate) struct DeviceWatch {
    fs: Arc<dyn Fs>,
    probe_path: PathBuf,
    threshold: u32,
    timeout: Duration,
    suspects: u32,
    cancel: CancelToken,
    accounting: Option<Reservation>,
}

impl DeviceWatch {
    pub(crate) fn new(
        fs: Arc<dyn Fs>,
        probe_path: PathBuf,
        threshold: u32,
        timeout: Duration,
        cancel: CancelToken,
        accounting: Option<Reservation>,
    ) -> Self {
        Self {
            fs,
            probe_path,
            threshold: threshold.max(1),
            timeout,
            suspects: 0,
            cancel,
            accounting,
        }
    }

    fn run_probe(&mut self) -> Result<bool> {
        self.suspects = 0;
        match probe(
            &self.fs,
            &self.probe_path,
            self.timeout,
            &self.cancel,
            self.accounting.as_ref(),
        ) {
            ProbeOutcome::Alive => Ok(false),
            ProbeOutcome::Lost => Ok(true),
            ProbeOutcome::Cancelled => Err(Error::Cancelled),
        }
    }

    /// Records one class of error seen `times` times. `Ok(true)` = the device is lost;
    /// `Err(Cancelled)` if the scan was cancelled during a probe.
    pub(crate) fn observe(&mut self, class: DeviceErrorClass, times: u32) -> Result<bool> {
        match class {
            DeviceErrorClass::DeviceLost => Ok(true),
            DeviceErrorClass::Suspect => {
                self.suspects = self.suspects.saturating_add(times);
                if self.suspects < self.threshold {
                    return Ok(false);
                }
                self.run_probe()
            }
            DeviceErrorClass::Permission | DeviceErrorClass::NotFound | DeviceErrorClass::Other => {
                Ok(false)
            }
        }
    }

    /// Re-probes the device right now (a read took too long). `Ok(true)` = confirmed lost.
    /// A healthy answer also resets the suspect count.
    pub(crate) fn probe_now(&mut self) -> Result<bool> {
        self.run_probe()
    }

    /// Records the errors of one directory listing. `Ok(true)` = the device is lost.
    pub(crate) fn observe_fault(&mut self, fault: Fault) -> Result<bool> {
        if fault.lost {
            return Ok(true);
        }
        if fault.suspects > 0 {
            return self.observe(DeviceErrorClass::Suspect, fault.suspects);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::fake::{DEVICE_GONE_CODE, DeviceId, ErrorSpec, FakeFs, Op, Rule, SUSPECT_CODE};
    use crate::scan_workers::AbandonLedger;

    const MOUNT: &str = "/m/usb";

    fn rig() -> (FakeFs, DeviceId) {
        let fs = FakeFs::new();
        let device = fs.add_device();
        fs.mount(device, MOUNT);
        fs.write(Path::new(MOUNT).join("a.bin"), b"x");
        (fs, device)
    }

    fn watch(fs: &FakeFs, threshold: u32) -> DeviceWatch {
        DeviceWatch::new(
            Arc::new(fs.clone()),
            PathBuf::from(MOUNT),
            threshold,
            Duration::from_secs(2),
            CancelToken::new(),
            None,
        )
    }

    fn run_probe(fs: FakeFs, timeout: Duration) -> ProbeOutcome {
        probe(
            &(Arc::new(fs) as Arc<dyn Fs>),
            Path::new(MOUNT),
            timeout,
            &CancelToken::new(),
            None,
        )
    }

    fn probe_failing_with(spec: ErrorSpec) -> bool {
        let (fs, _) = rig();
        fs.inject(Rule::fail(spec).op(Op::Metadata));
        run_probe(fs, Duration::from_secs(2)) == ProbeOutcome::Lost
    }

    #[test]
    fn defaults_are_the_approved_values() {
        assert_eq!(DEFAULT_SUSPECT_THRESHOLD, 3);
        assert_eq!(DEFAULT_PROBE_TIMEOUT, Duration::from_secs(5));
        assert_eq!(DEFAULT_READ_TIMEOUT, Duration::from_secs(30));
        assert_eq!(DEFAULT_HANG_CAP, Duration::from_secs(120));
        let options = crate::scan::ScanOptions::default();
        assert_eq!(
            (options.suspect_threshold, options.probe_timeout),
            (3, Duration::from_secs(5))
        );
        assert_eq!(
            (options.read_timeout, options.hang_cap),
            (Duration::from_secs(30), Duration::from_secs(120))
        );
    }

    #[test]
    fn a_definitive_error_is_a_loss_without_a_probe() {
        let (fs, _) = rig();
        // A healthy device: if a probe ran, it would not confirm anything.
        let mut watch = watch(&fs, 3);
        assert!(watch.observe(DeviceErrorClass::DeviceLost, 1).unwrap());
        assert!(
            watch
                .observe_fault(Fault {
                    lost: true,
                    suspects: 0
                })
                .unwrap()
        );
        assert_eq!(fs.count(Op::Metadata), 0, "no probe was made");
    }

    #[test]
    fn suspects_below_the_threshold_do_not_probe_and_the_threshold_does() {
        let (fs, device) = rig();
        fs.disconnect(device);
        let mut watch = watch(&fs, 3);
        assert!(!watch.observe(DeviceErrorClass::Suspect, 1).unwrap());
        assert!(!watch.observe(DeviceErrorClass::Suspect, 1).unwrap());
        assert_eq!(
            fs.count(Op::Metadata),
            0,
            "below the threshold nothing is probed"
        );
        assert!(
            watch.observe(DeviceErrorClass::Suspect, 1).unwrap(),
            "third suspect: probe, device is gone"
        );
        assert_eq!(fs.count(Op::Metadata), 1);
    }

    #[test]
    fn an_unconfirmed_probe_resets_the_count() {
        let (fs, _) = rig();
        let mut watch = watch(&fs, 3);
        assert!(
            !watch
                .observe_fault(Fault {
                    lost: false,
                    suspects: 3
                })
                .unwrap(),
            "healthy device: not confirmed"
        );
        assert_eq!(fs.count(Op::Metadata), 1);
        assert!(
            !watch.observe(DeviceErrorClass::Suspect, 2).unwrap(),
            "the count started again from 0"
        );
        assert_eq!(fs.count(Op::Metadata), 1, "no second probe yet");
        assert!(!watch.observe(DeviceErrorClass::Suspect, 1).unwrap());
        assert_eq!(fs.count(Op::Metadata), 2, "the next threshold probes again");
    }

    #[test]
    fn errors_that_say_nothing_about_the_device_never_count() {
        let (fs, device) = rig();
        fs.disconnect(device); // a probe would confirm a loss
        let mut watch = watch(&fs, 1);
        for class in [
            DeviceErrorClass::NotFound,
            DeviceErrorClass::Permission,
            DeviceErrorClass::Other,
        ] {
            assert!(!watch.observe(class, 10).unwrap(), "{class:?}");
        }
        assert_eq!(fs.count(Op::Metadata), 0);
    }

    #[test]
    fn the_probe_verdict_depends_on_how_it_fails() {
        assert!(
            probe_failing_with(ErrorSpec::Raw(DEVICE_GONE_CODE)),
            "definitive"
        );
        assert!(probe_failing_with(ErrorSpec::Raw(SUSPECT_CODE)), "suspect");
        assert!(
            probe_failing_with(ErrorSpec::NOT_FOUND),
            "NotFound after suspects confirms the loss"
        );
        assert!(
            !probe_failing_with(ErrorSpec::ACCESS_DENIED),
            "permission: the device answered"
        );
        assert!(
            !probe_failing_with(ErrorSpec::Kind(io::ErrorKind::InvalidInput)),
            "other: the device answered"
        );

        let (fs, _) = rig();
        assert_eq!(run_probe(fs, Duration::from_secs(2)), ProbeOutcome::Alive);
    }

    #[test]
    fn a_probe_that_hangs_times_out_counts_as_a_loss_and_registers_an_abandoned_thread() {
        let (fs, _) = rig();
        let (rule, guard) = Rule::hang();
        fs.inject(rule.op(Op::Metadata));
        let ledger = AbandonLedger::new(2);
        let reservation = ledger.reserve(1).unwrap();
        let started = Instant::now();

        let outcome = probe(
            &(Arc::new(fs) as Arc<dyn Fs>),
            Path::new(MOUNT),
            Duration::from_millis(150),
            &CancelToken::new(),
            Some(&reservation),
        );

        assert_eq!(outcome, ProbeOutcome::Lost);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the caller did not wait for the hung call"
        );
        assert_eq!(
            ledger.live(),
            1,
            "the blocked probe thread is counted, not forgotten"
        );
        guard.release();
        assert!(
            wait_for(|| ledger.live() == 0),
            "counted once, uncounted when the thread exits"
        );
    }

    #[test]
    fn cancelling_during_a_probe_returns_promptly_and_registers_the_probe_thread() {
        let (fs, _) = rig();
        let (rule, guard) = Rule::hang();
        fs.inject(rule.op(Op::Metadata));
        let ledger = AbandonLedger::new(2);
        let reservation = ledger.reserve(1).unwrap();
        let cancel = CancelToken::new();
        let fs: Arc<dyn Fs> = Arc::new(fs);

        let started = Instant::now();
        let outcome = std::thread::scope(|scope| {
            scope.spawn(|| {
                // The probe call is blocked inside the OS: only now is the cancellation sent.
                assert!(guard.wait_until_blocked(1, Duration::from_secs(10)));
                cancel.cancel();
            });
            // A long timeout: only the cancellation can end this probe early.
            probe(
                &fs,
                Path::new(MOUNT),
                Duration::from_secs(60),
                &cancel,
                Some(&reservation),
            )
        });

        assert_eq!(outcome, ProbeOutcome::Cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "returned within a few slices"
        );
        assert_eq!(ledger.live(), 1);
        guard.release();
        assert!(wait_for(|| ledger.live() == 0));
    }

    #[test]
    fn a_watch_turns_a_cancelled_probe_into_a_cancelled_error() {
        let (fs, _) = rig();
        let cancel = CancelToken::new();
        cancel.cancel();
        let mut watch = DeviceWatch::new(
            Arc::new(fs.clone()),
            PathBuf::from(MOUNT),
            1,
            Duration::from_secs(2),
            cancel,
            None,
        );
        assert!(matches!(
            watch.observe(DeviceErrorClass::Suspect, 1),
            Err(Error::Cancelled)
        ));
        assert!(matches!(watch.probe_now(), Err(Error::Cancelled)));
        assert!(
            watch.observe(DeviceErrorClass::DeviceLost, 1).unwrap(),
            "no probe needed, no cancellation seen"
        );
    }

    fn wait_for(mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        condition()
    }
}
