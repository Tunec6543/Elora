//! The audit log (C5): one JSON object per line (JSON Lines), appended and synced per record.
//!
//! The format is documented and stable: fixed field order, every field always present (`null` when
//! not applicable), strings escaped per RFC 8259, no file contents. No dependency is used.
//!
//! ```text
//! {"v":1,"seq":1,"ts":1700000000,"op":"op-1","event":"run_start","volume_id":1,"lease_epoch":4,
//!  "index_generation":9,"mode":"recycle_bin","item":null,"origin":null,"path":null,"path_lossy":false,
//!  "expected_size":null,"expected_modified":null,"observed_size":null,"observed_modified":null,
//!  "outcome":null,"reason":null,"destination":null}
//! ```
//! (shown wrapped; a real record is a single line).

use std::fmt::{self, Debug, Write as _};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::model::{CleanupPlan, ExpectedFile, ObservedFile};
use crate::plan::path_key;

/// Version of the line format; bump on any incompatible change.
pub const AUDIT_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditEvent {
    /// First record of a run; written before anything else (the audit preflight).
    RunStart,
    /// The run did nothing: refused before it started.
    RunRefused,
    /// An item was blocked (selection time or live verification); nothing was touched.
    ItemBlocked,
    /// An item was not processed because the run stopped.
    ItemSkipped,
    /// About to act on one path; written *before* the removal.
    PathIntent,
    /// The result of the action on one path.
    PathResult,
    /// Last record of a run.
    RunEnd,
}

impl AuditEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RunStart => "run_start",
            Self::RunRefused => "run_refused",
            Self::ItemBlocked => "item_blocked",
            Self::ItemSkipped => "item_skipped",
            Self::PathIntent => "path_intent",
            Self::PathResult => "path_result",
            Self::RunEnd => "run_end",
        }
    }
}

/// One audit record. `seq` is assigned by the sink.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditRecord {
    pub timestamp: i64,
    pub operation_id: String,
    pub event: AuditEvent,
    pub volume_id: i64,
    pub lease_epoch: u64,
    pub index_generation: u64,
    pub mode: &'static str,
    pub item: Option<usize>,
    pub origin: Option<&'static str>,
    pub path: Option<PathBuf>,
    pub expected: Option<ExpectedFile>,
    pub observed: Option<ObservedFile>,
    pub outcome: Option<&'static str>,
    pub reason: Option<String>,
    pub destination: Option<PathBuf>,
}

fn escape_into(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 || control as u32 == 0x7f => {
                let _ = write!(out, "\\u{:04x}", control as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

fn optional_string(out: &mut String, text: Option<&str>) {
    match text {
        Some(text) => escape_into(out, text),
        None => out.push_str("null"),
    }
}

fn optional_number(out: &mut String, number: Option<impl fmt::Display>) {
    match number {
        Some(number) => {
            let _ = write!(out, "{number}");
        }
        None => out.push_str("null"),
    }
}

impl AuditRecord {
    /// The record as one JSON line (no trailing newline).
    pub fn to_json_line(&self, seq: u64) -> String {
        let mut out = String::with_capacity(320);
        let _ = write!(
            out,
            "{{\"v\":{AUDIT_SCHEMA_VERSION},\"seq\":{seq},\"ts\":{},\"op\":",
            self.timestamp
        );
        escape_into(&mut out, &self.operation_id);
        let _ = write!(
            out,
            ",\"event\":\"{}\",\"volume_id\":{},\"lease_epoch\":{},\"index_generation\":{},\"mode\":\"{}\",\"item\":",
            self.event.as_str(),
            self.volume_id,
            self.lease_epoch,
            self.index_generation,
            self.mode
        );
        optional_number(&mut out, self.item);
        out.push_str(",\"origin\":");
        optional_string(&mut out, self.origin);
        let path_text = self.path.as_ref().map(|path| path.to_string_lossy());
        out.push_str(",\"path\":");
        optional_string(&mut out, path_text.as_deref());
        let lossy = self
            .path
            .as_ref()
            .is_some_and(|path| path.to_str().is_none());
        let _ = write!(out, ",\"path_lossy\":{lossy}");
        out.push_str(",\"expected_size\":");
        optional_number(&mut out, self.expected.map(|expected| expected.size));
        out.push_str(",\"expected_modified\":");
        optional_number(&mut out, self.expected.map(|expected| expected.modified));
        out.push_str(",\"observed_size\":");
        optional_number(&mut out, self.observed.map(|observed| observed.size));
        out.push_str(",\"observed_modified\":");
        optional_number(
            &mut out,
            self.observed.and_then(|observed| observed.modified),
        );
        out.push_str(",\"outcome\":");
        optional_string(&mut out, self.outcome);
        out.push_str(",\"reason\":");
        optional_string(&mut out, self.reason.as_deref());
        let destination = self.destination.as_ref().map(|path| path.to_string_lossy());
        out.push_str(",\"destination\":");
        optional_string(&mut out, destination.as_deref());
        out.push('}');
        out
    }
}

/// An audit write failed or an audit location was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditError(pub String);

impl fmt::Display for AuditError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Where audit records go. `append` must not return until the record is durable (or has failed).
pub trait AuditSink: Debug + Send {
    fn append(&mut self, record: &AuditRecord) -> Result<(), AuditError>;

    /// The audit log's own path when it is a file the cleanup could reach: it is then never removable,
    /// whatever the plan says.
    fn reserved_path(&self) -> Option<&Path> {
        None
    }

    /// Asked before a run starts: confirms that the log is outside every cleanup scope of `plan` and
    /// still intact. An error aborts the whole run before anything is touched.
    fn check_preserved(&mut self, _plan: &CleanupPlan) -> Result<(), AuditError> {
        Ok(())
    }
}

/// A file's identity, as far as the platform exposes it without `unsafe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity(u64, u64);

#[cfg(unix)]
fn identity_of(metadata: &std::fs::Metadata) -> Identity {
    use std::os::unix::fs::MetadataExt;
    Identity(metadata.dev(), metadata.ino())
}

#[cfg(windows)]
fn identity_of(metadata: &std::fs::Metadata) -> Identity {
    use std::os::windows::fs::MetadataExt;
    Identity(metadata.creation_time(), 0)
}

#[cfg(not(any(unix, windows)))]
fn identity_of(_metadata: &std::fs::Metadata) -> Identity {
    Identity(0, 0)
}

/// The audit log may live on the volume being cleaned, but never inside a cleanup scope and never
/// as one of the files the plan removes or keeps. A scope that cannot be resolved, or a plan with
/// items but no known scope, refuses (preservation could not be guaranteed).
pub fn audit_placement(plan: &CleanupPlan, resolved: &Path) -> Result<(), AuditError> {
    if !plan.items.is_empty() && plan.scopes.is_empty() {
        return Err(AuditError(
            "no cleanup scope is known, so the audit log cannot be placed safely".into(),
        ));
    }
    for scope in &plan.scopes {
        let canonical = std::fs::canonicalize(scope)
            .map_err(|error| AuditError(format!("cleanup scope {}: {error}", scope.display())))?;
        if resolved.starts_with(&canonical) || resolved.starts_with(scope) {
            return Err(AuditError(format!(
                "audit path {} is inside the cleanup scope {}",
                resolved.display(),
                scope.display()
            )));
        }
    }
    let wanted = path_key(resolved);
    let selected = plan.items.iter().flat_map(|item| {
        item.paths
            .iter()
            .chain(item.keeper.iter().map(|keeper| &keeper.path))
    });
    if selected
        .into_iter()
        .any(|path| path_key(&path.absolute) == wanted)
    {
        return Err(AuditError(format!(
            "audit path {} is one of the files of the cleanup plan",
            resolved.display()
        )));
    }
    Ok(())
}

/// Append-only JSONL file, flushed and synced after every record.
///
/// Protection against loss: the path is checked against the plan's cleanup scopes and selected files
/// when it is opened and again before a run; it is registered as reserved so no item can remove it;
/// before every record it is checked that the path still names the very file that was opened (a
/// removed or replaced log stops the run before anything else is touched); on Windows the file is
/// opened without delete/rename sharing, so it cannot be removed while the run holds it.
#[derive(Debug)]
pub struct JsonlAudit {
    file: File,
    path: PathBuf,
    identity: Identity,
    seq: u64,
}

impl JsonlAudit {
    /// Opens (creating if needed) the audit file at `path` for `plan`. The path must be absolute, its
    /// parent directory must exist, the file must not be a symlink and its resolved location must pass
    /// [`audit_placement`].
    pub fn open(path: &Path, plan: &CleanupPlan) -> Result<Self, AuditError> {
        if !path.is_absolute() {
            return Err(AuditError(format!(
                "audit path {} is not absolute",
                path.display()
            )));
        }
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(AuditError(format!(
                "audit path {} has no file name",
                path.display()
            )));
        };
        let canonical_parent = std::fs::canonicalize(parent).map_err(|error| {
            AuditError(format!("audit directory {}: {error}", parent.display()))
        })?;
        let resolved = canonical_parent.join(name);
        audit_placement(plan, &resolved)?;
        if let Ok(metadata) = std::fs::symlink_metadata(&resolved)
            && !metadata.file_type().is_file()
        {
            return Err(AuditError(format!(
                "audit path {} is not a regular file",
                resolved.display()
            )));
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ only: nobody can delete or rename the log while this handle is open.
            options.share_mode(1);
        }
        let file = options.open(&resolved).map_err(|error| {
            AuditError(format!(
                "cannot open audit file {}: {error}",
                resolved.display()
            ))
        })?;
        let identity = identity_of(&file.metadata().map_err(|error| {
            AuditError(format!(
                "cannot inspect audit file {}: {error}",
                resolved.display()
            ))
        })?);
        let audit = Self {
            file,
            path: resolved,
            identity,
            seq: 0,
        };
        audit.ensure_preserved()?;
        Ok(audit)
    }

    /// The resolved location of the audit file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The path must still name the regular file that was opened.
    fn ensure_preserved(&self) -> Result<(), AuditError> {
        let lost = |what: &str| AuditError(format!("audit file {} {what}", self.path.display()));
        let metadata = std::fs::symlink_metadata(&self.path)
            .map_err(|error| lost(&format!("is gone: {error}")))?;
        if !metadata.file_type().is_file() {
            return Err(lost("is no longer a regular file"));
        }
        if identity_of(&metadata) != self.identity {
            return Err(lost("was replaced"));
        }
        Ok(())
    }
}

impl AuditSink for JsonlAudit {
    fn append(&mut self, record: &AuditRecord) -> Result<(), AuditError> {
        self.ensure_preserved()?;
        self.seq += 1;
        let mut line = record.to_json_line(self.seq);
        line.push('\n');
        self.file
            .write_all(line.as_bytes())
            .and_then(|()| self.file.flush())
            .and_then(|()| self.file.sync_data())
            .map_err(|error| {
                AuditError(format!(
                    "cannot write audit file {}: {error}",
                    self.path.display()
                ))
            })
    }

    fn reserved_path(&self) -> Option<&Path> {
        Some(&self.path)
    }

    fn check_preserved(&mut self, plan: &CleanupPlan) -> Result<(), AuditError> {
        audit_placement(plan, &self.path)?;
        self.ensure_preserved()
    }
}

/// An in-memory sink for tests and embedding. `fail_from` makes every append from the given
/// (1-based) record number on fail, to exercise the fail-closed paths.
#[derive(Debug, Default)]
pub struct MemoryAudit {
    pub records: Vec<AuditRecord>,
    pub fail_from: Option<usize>,
}

impl AuditSink for MemoryAudit {
    fn append(&mut self, record: &AuditRecord) -> Result<(), AuditError> {
        if self
            .fail_from
            .is_some_and(|from| self.records.len() + 1 >= from)
        {
            return Err(AuditError("memory audit configured to fail".into()));
        }
        self.records.push(record.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        DeletionMode, ItemId, ItemOrigin, ItemStatus, PlanItem, PlanPath, PlanStatus,
    };
    use elora_core::volume::VolumeId;
    use elora_engine::ProtectionPolicy;

    fn record() -> AuditRecord {
        AuditRecord {
            timestamp: 1_700_000_000,
            operation_id: "op-1".into(),
            event: AuditEvent::PathResult,
            volume_id: 3,
            lease_epoch: 4,
            index_generation: 9,
            mode: "recycle_bin",
            item: Some(2),
            origin: Some("duplicate_copy"),
            path: Some(PathBuf::from("/data/a \"b\"\\c\n.txt")),
            expected: Some(ExpectedFile {
                size: 10,
                modified: 5,
            }),
            observed: Some(ObservedFile {
                size: 11,
                modified: None,
            }),
            outcome: Some("recycled"),
            reason: Some("tab\there".into()),
            destination: Some(PathBuf::from("/trash/files/a")),
        }
    }

    #[test]
    fn a_record_serializes_with_stable_field_order_and_escaping() {
        assert_eq!(
            record().to_json_line(7),
            concat!(
                r#"{"v":1,"seq":7,"ts":1700000000,"op":"op-1","event":"path_result","volume_id":3,"#,
                r#""lease_epoch":4,"index_generation":9,"mode":"recycle_bin","item":2,"#,
                r#""origin":"duplicate_copy","path":"/data/a \"b\"\\c\n.txt","path_lossy":false,"#,
                r#""expected_size":10,"expected_modified":5,"observed_size":11,"observed_modified":null,"#,
                r#""outcome":"recycled","reason":"tab\there","destination":"/trash/files/a"}"#
            )
        );
    }

    #[test]
    fn absent_fields_are_null_and_control_characters_are_escaped() {
        let mut bare = record();
        bare.item = None;
        bare.origin = None;
        bare.path = None;
        bare.expected = None;
        bare.observed = None;
        bare.outcome = None;
        bare.destination = None;
        bare.reason = Some("a\u{1}b\u{7f}c".into());
        let line = bare.to_json_line(1);
        assert!(
            line.contains(r#""item":null,"origin":null,"path":null,"path_lossy":false"#),
            "{line}"
        );
        assert!(line.contains(r#""reason":"a\u0001b\u007fc""#), "{line}");
        assert!(!line.contains('\n'));
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_path_is_marked_lossy() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let mut odd = record();
        odd.path = Some(PathBuf::from(OsStr::from_bytes(b"/x/\xff.bin")));
        let line = odd.to_json_line(1);
        assert!(line.contains(r#""path_lossy":true"#), "{line}");
    }

    struct Dirs(PathBuf);
    impl Dirs {
        fn new(label: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("elora-audit-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(path.join("volume/data/sub")).unwrap();
            std::fs::create_dir_all(path.join("volume/logs")).unwrap();
            std::fs::create_dir_all(path.join("app")).unwrap();
            Self(path)
        }
        fn plan(&self, scopes: &[&str]) -> CleanupPlan {
            CleanupPlan {
                volume_id: VolumeId(1),
                mount_point: self.0.join("volume"),
                index_generation: 1,
                mode: DeletionMode::RecycleBin,
                protection: ProtectionPolicy::new(),
                scopes: scopes
                    .iter()
                    .map(|scope| self.0.join("volume").join(scope))
                    .collect(),
                status: PlanStatus::Ready,
                items: Vec::new(),
            }
        }
    }
    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_file_sink_appends_one_synced_line_per_record() {
        let dirs = Dirs::new("append");
        let path = dirs.0.join("app/audit.jsonl");
        let plan = dirs.plan(&["data"]);
        let mut sink = JsonlAudit::open(&path, &plan).unwrap();
        assert_eq!(sink.reserved_path(), Some(sink.path()));
        sink.append(&record()).unwrap();
        sink.append(&record()).unwrap();
        drop(sink);
        let mut reopened = JsonlAudit::open(&path, &plan).unwrap();
        reopened.append(&record()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "append-only across reopen");
        assert!(lines[0].starts_with(r#"{"v":1,"seq":1,"#));
        assert!(lines[1].starts_with(r#"{"v":1,"seq":2,"#));
        assert!(
            lines[2].starts_with(r#"{"v":1,"seq":1,"#),
            "a new sink starts its own sequence"
        );
    }

    #[test]
    fn the_log_may_live_on_the_cleaned_volume_outside_every_scope() {
        let dirs = Dirs::new("same-volume");
        let plan = dirs.plan(&["data"]);
        let mut sink = JsonlAudit::open(&dirs.0.join("volume/logs/audit.jsonl"), &plan).unwrap();
        sink.append(&record()).unwrap();
        sink.check_preserved(&plan).unwrap();
    }

    #[test]
    fn a_log_inside_any_cleanup_scope_is_rejected_and_nothing_is_created() {
        let dirs = Dirs::new("inside");
        let plan = dirs.plan(&["data", "logs/never"]);
        std::fs::create_dir_all(dirs.0.join("volume/logs/never")).unwrap();
        for inside in [
            dirs.0.join("volume/data/audit.jsonl"),
            dirs.0.join("volume/data/sub/audit.jsonl"),
            dirs.0.join("volume/logs/never/audit.jsonl"),
        ] {
            let error = JsonlAudit::open(&inside, &plan).unwrap_err();
            assert!(error.0.contains("inside the cleanup scope"), "{error}");
            assert!(!inside.exists(), "nothing was created");
        }
    }

    #[test]
    fn an_unknown_or_unresolvable_scope_refuses_instead_of_guessing() {
        let dirs = Dirs::new("scopes");
        // The whole volume as scope (scope unknown): every location on the volume is refused.
        let whole = dirs.plan(&[""]);
        assert!(JsonlAudit::open(&dirs.0.join("volume/logs/audit.jsonl"), &whole).is_err());
        // But a log outside the volume is fine.
        assert!(JsonlAudit::open(&dirs.0.join("app/audit.jsonl"), &whole).is_ok());
        // A scope that cannot be resolved refuses.
        let missing = dirs.plan(&["no-such-dir"]);
        let error =
            JsonlAudit::open(&dirs.0.join("volume/logs/audit.jsonl"), &missing).unwrap_err();
        assert!(error.0.contains("cleanup scope"), "{error}");
    }

    #[test]
    fn a_plan_with_items_but_no_known_scope_refuses() {
        let dirs = Dirs::new("no-scope");
        let mut plan = dirs.plan(&[]);
        plan.items.push(PlanItem {
            id: ItemId(0),
            origin: ItemOrigin::Recommendation {
                rule_id: "large_file".into(),
            },
            paths: vec![PlanPath {
                relative: PathBuf::from("data/x"),
                absolute: dirs.0.join("volume/data/x"),
            }],
            expected: None,
            content_hash: None,
            keeper: None,
            status: ItemStatus::Selected,
        });
        assert!(JsonlAudit::open(&dirs.0.join("app/audit.jsonl"), &plan).is_err());
    }

    #[test]
    fn a_selected_or_kept_file_can_never_be_the_log() {
        let dirs = Dirs::new("selected");
        let mut plan = dirs.plan(&["data"]);
        let target = dirs.0.join("volume/logs/precious.jsonl");
        plan.items.push(PlanItem {
            id: ItemId(0),
            origin: ItemOrigin::Recommendation {
                rule_id: "large_file".into(),
            },
            paths: vec![PlanPath {
                relative: PathBuf::from("logs/precious.jsonl"),
                absolute: target.clone(),
            }],
            expected: None,
            content_hash: None,
            keeper: None,
            status: ItemStatus::Selected,
        });
        let error = JsonlAudit::open(&target, &plan).unwrap_err();
        assert!(error.0.contains("files of the cleanup plan"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_route_into_a_scope_is_rejected() {
        let dirs = Dirs::new("symlink-route");
        let plan = dirs.plan(&["data"]);
        std::os::unix::fs::symlink(dirs.0.join("volume/data/sub"), dirs.0.join("app/shortcut"))
            .unwrap();
        let error = JsonlAudit::open(&dirs.0.join("app/shortcut/audit.jsonl"), &plan).unwrap_err();
        assert!(error.0.contains("inside the cleanup scope"), "{error}");
        assert!(!dirs.0.join("volume/data/sub/audit.jsonl").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_audit_file_is_rejected() {
        let dirs = Dirs::new("symlink-file");
        let plan = dirs.plan(&["data"]);
        let real = dirs.0.join("app/real.jsonl");
        std::fs::write(&real, b"").unwrap();
        let link = dirs.0.join("app/link.jsonl");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(
            JsonlAudit::open(&link, &plan)
                .unwrap_err()
                .0
                .contains("not a regular file")
        );
    }

    #[test]
    fn relative_and_missing_locations_are_rejected() {
        let dirs = Dirs::new("bad");
        let plan = dirs.plan(&["data"]);
        assert!(JsonlAudit::open(Path::new("audit.jsonl"), &plan).is_err());
        assert!(JsonlAudit::open(&dirs.0.join("missing-dir/audit.jsonl"), &plan).is_err());
    }

    /// Removal and replacement are only reachable on platforms that let an open file be unlinked or
    /// renamed; on Windows the open handle forbids both, which is the protection there.
    #[cfg(unix)]
    #[test]
    fn a_removed_or_replaced_log_stops_the_run_before_anything_else_is_written() {
        let dirs = Dirs::new("lost");
        let plan = dirs.plan(&["data"]);
        let path = dirs.0.join("volume/logs/audit.jsonl");
        let mut sink = JsonlAudit::open(&path, &plan).unwrap();
        sink.append(&record()).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(sink.append(&record()).unwrap_err().0.contains("is gone"));
        assert!(sink.check_preserved(&plan).is_err());
        assert!(!path.exists(), "a lost log is not silently re-created");

        let mut sink = JsonlAudit::open(&path, &plan).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"impostor\n").unwrap();
        assert!(
            sink.append(&record())
                .unwrap_err()
                .0
                .contains("was replaced")
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"impostor\n",
            "the impostor was not written to"
        );
    }

    #[test]
    fn the_memory_sink_can_be_told_to_fail() {
        let mut sink = MemoryAudit {
            fail_from: Some(2),
            ..MemoryAudit::default()
        };
        sink.append(&record()).unwrap();
        assert!(sink.append(&record()).is_err());
        assert_eq!(sink.records.len(), 1);
    }
}
