use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::thread::JoinHandle;

use eframe::egui;

use super::filters::SearchFilter;
use super::results::{ScanReport, SearchResult};
use super::scanner::{self, ScanProgress};

pub enum SearchMessage {
    Results(Vec<SearchResult>),
    Progress(ScanProgress),
    Finished(ScanReport),
}

pub struct SearchTask {
    receiver: Receiver<SearchMessage>,
    cancellation: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl SearchTask {
    pub fn cancel(&self) {
        self.cancellation.store(true, Ordering::Relaxed);
    }

    pub fn try_recv(&self) -> Result<SearchMessage, TryRecvError> {
        self.receiver.try_recv()
    }

    pub fn join_if_finished(&mut self) -> Option<Result<(), String>> {
        let worker = self.worker.as_ref()?;
        if !worker.is_finished() {
            return None;
        }
        self.worker.take().map(|worker| {
            worker
                .join()
                .map_err(|_| "Search worker panicked".to_string())
        })
    }
}

impl Drop for SearchTask {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub fn start(
    roots: Vec<PathBuf>,
    filter: SearchFilter,
    include_hidden: bool,
    ctx: egui::Context,
) -> SearchTask {
    let (sender, receiver) = mpsc::sync_channel(8);
    let cancellation = Arc::new(AtomicBool::new(false));
    let worker_cancellation = Arc::clone(&cancellation);

    let worker = thread::spawn(move || {
        let report = scanner::scan(
            &roots,
            &filter,
            include_hidden,
            &worker_cancellation,
            |results| {
                if send(&sender, SearchMessage::Results(results)).is_err() {
                    worker_cancellation.store(true, Ordering::Relaxed);
                }
            },
            |progress| {
                let _ = sender.try_send(SearchMessage::Progress(progress));
                ctx.request_repaint();
            },
        );
        let _ = send(&sender, SearchMessage::Finished(report));
        ctx.request_repaint();
    });

    SearchTask {
        receiver,
        cancellation,
        worker: Some(worker),
    }
}

fn send(sender: &SyncSender<SearchMessage>, message: SearchMessage) -> Result<(), ()> {
    sender.send(message).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn delivers_result_batches_before_completion_and_joins_the_worker() {
        let directory =
            std::env::temp_dir().join(format!("elora_search_engine_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("stream.txt"), "").unwrap();

        let mut task = start(
            vec![directory.clone()],
            SearchFilter::parse(
                ".txt",
                super::super::filters::SearchMode::Automatic,
                "",
                "",
                "",
                "",
            )
            .unwrap(),
            false,
            egui::Context::default(),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut received_results = false;
        let mut received_completion = false;
        while !received_completion && Instant::now() < deadline {
            match task.receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(SearchMessage::Results(results)) => {
                    assert_eq!(results.len(), 1);
                    received_results = true;
                }
                Ok(SearchMessage::Progress(_)) => {}
                Ok(SearchMessage::Finished(report)) => {
                    assert_eq!(report.matched_count, 1);
                    received_completion = true;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert!(received_results);
        assert!(received_completion);

        let deadline = Instant::now() + Duration::from_secs(5);
        let joined = loop {
            if let Some(result) = task.join_if_finished() {
                break result;
            }
            assert!(Instant::now() < deadline, "search worker did not terminate");
            thread::sleep(Duration::from_millis(1));
        };
        assert!(joined.is_ok());
        drop(task);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
