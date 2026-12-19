//! Tauri commands: a thin translation layer over the existing Elora crates.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use elora_cleanup::{
    CleanupContext, JsonlAudit, RealProbe, SystemClock, default_backend, dry_run, execute,
};
use elora_core::category::FileCategory;
use elora_core::duplicates::{DuplicateOptions, DuplicateProgress, DuplicateStage};
use elora_core::index::RootInfo;
use elora_core::lease_guard::EpochBoard;
use elora_core::progress::CancelToken;
use elora_core::scan::{ScanOptions, ScanProgress};
use elora_core::volume::probe::SysinfoProbe;
use elora_core::volume::{MediaClass, VolumeId, VolumeInfo};
use elora_core::volumes::load_volumes;
use elora_engine::{
    AnalysisOptions, DuplicatePlanOptions, DuplicatePolicy, DuplicateReplacement,
    RootDuplicateReport, analyze_with_duplicates, plan_duplicate_actions,
};
use tauri::{AppHandle, Emitter, State};

use crate::dto::{
    AnalysisProgressView, AnalysisView, BackendInfo, BrowseEntry, BrowseView, CleanupRequest,
    CleanupResult, Dashboard, HistoryEntry, ScanProgressView, ScanResult, VolumeSampleView,
    analysis_view, build_volume_views, category_key, category_view, cleanup_result,
    duplicate_group_views, err_string, relative_scope_string, same_mount_str, scan_result,
};
use crate::state::{
    AppCleanupGuard, AppState, CachedAnalysis, ProbeScanGuard, backend_info, build_cleanup_plan,
    expected_snapshot, lock, now_unix, refresh_locked, sync_epochs,
};

async fn blocking<T, F>(task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| format!("Background task failed: {error}"))?
}

fn pick_primary(volumes: &[crate::dto::VolumeView]) -> Option<i64> {
    let system_drive = std::env::var("SystemDrive")
        .ok()
        .map(|drive| format!("{drive}\\"));
    volumes
        .iter()
        .filter(|volume| volume.online)
        .find(|volume| {
            volume.mount_point.as_deref().is_some_and(|mount| {
                mount == "/"
                    || system_drive
                        .as_deref()
                        .is_some_and(|expected| same_mount_str(mount, expected))
            })
        })
        .or_else(|| {
            volumes.iter().find(|volume| {
                volume.online && (volume.media == "ssd" || volume.media == "hdd")
            })
        })
        .or_else(|| volumes.iter().find(|volume| volume.online))
        .or_else(|| volumes.first())
        .map(|volume| volume.id)
}

// ---------------------------------------------------------------------------
// Dashboard, history, filesystem browsing, backend status
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_backend_status() -> BackendInfo {
    backend_info()
}

#[tauri::command]
pub async fn get_dashboard(state: State<'_, AppState>) -> Result<Dashboard, String> {
    let core_arc = Arc::clone(&state.core);
    let reader_arc = Arc::clone(&state.reader);
    let epochs = Arc::clone(&state.epochs);
    blocking(move || {
        let (lease_mounts, live) = {
            let mut core = lock(&core_arc);
            refresh_locked(&mut core, &epochs)?;
            let volumes = core.index.volumes().map_err(err_string)?;
            let mut lease_mounts = HashMap::new();
            for volume in volumes {
                if let Some(lease) = core.registry.lease(volume.id) {
                    lease_mounts.insert(
                        volume.id.0,
                        lease.mount_point.to_string_lossy().into_owned(),
                    );
                }
            }
            let live = load_volumes().map_err(err_string)?;
            (lease_mounts, live)
        };

        let reader = lock(&reader_arc);
        let volumes = build_volume_views(&reader, &lease_mounts, &live)?;
        let mut category_totals: HashMap<&'static str, (u64, u64)> = HashMap::new();
        for volume in &volumes {
            for root in &volume.roots {
                let totals = reader.category_totals(root.id).map_err(err_string)?;
                for total in totals {
                    let entry = category_totals
                        .entry(crate::dto::category_key(total.category))
                        .or_insert((0, 0));
                    entry.0 = entry.0.saturating_add(total.bytes);
                    entry.1 = entry.1.saturating_add(total.file_count);
                }
            }
        }
        let categories = FileCategory::ALL
            .into_iter()
            .filter_map(|category| {
                category_totals
                    .get(category_key(category))
                    .filter(|(bytes, _)| *bytes > 0)
                    .map(|(bytes, files)| category_view(category, *bytes, *files))
            })
            .collect();
        let primary_volume_id = pick_primary(&volumes);
        let samples = primary_volume_id
            .map(|id| reader.volume_samples(VolumeId(id), 64))
            .transpose()
            .map_err(err_string)?
            .unwrap_or_default()
            .into_iter()
            .map(|sample| VolumeSampleView {
                captured_at: sample.captured_at,
                total_bytes: sample.total_bytes,
                available_bytes: sample.available_bytes,
            })
            .collect();
        let total_files_indexed = volumes
            .iter()
            .map(|volume| volume.files_indexed)
            .sum::<u64>();
        let total_indexed_bytes = volumes
            .iter()
            .map(|volume| volume.indexed_bytes)
            .sum::<u64>();
        Ok(Dashboard {
            generated_at: now_unix(),
            volumes,
            primary_volume_id,
            categories,
            samples,
            total_files_indexed,
            total_indexed_bytes,
        })
    })
    .await
}

#[tauri::command]
pub async fn get_history(state: State<'_, AppState>) -> Result<Vec<HistoryEntry>, String> {
    let reader_arc = Arc::clone(&state.reader);
    blocking(move || {
        let reader = lock(&reader_arc);
        let volumes = reader.volumes().map_err(err_string)?;
        let mut entries = Vec::new();
        for volume in volumes {
            let label = if volume.label.is_empty() {
                "Volume".to_string()
            } else {
                volume.label.clone()
            };
            let roots = reader.roots_of_volume(volume.id).map_err(err_string)?;
            for root in roots {
                let scans = reader.completed_scans(root.id, 0).map_err(err_string)?;
                for scan in scans {
                    entries.push(HistoryEntry {
                        id: scan.id,
                        volume_id: volume.id.0,
                        volume_label: label.clone(),
                        root_id: root.id,
                        root_scope: root.scope.clone(),
                        started_at: scan.started_at,
                        finished_at: scan.finished_at,
                        recorded_at: scan.recorded_at,
                        file_count: scan.file_count,
                        bytes: scan.bytes,
                        skipped_dirs: scan.skipped_dirs,
                        status: "completed".to_string(),
                    });
                }
            }
        }
        entries.sort_by(|left, right| {
            right
                .started_at
                .cmp(&left.started_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        entries.truncate(200);
        Ok(entries)
    })
    .await
}

#[tauri::command]
pub async fn browse_directory(
    state: State<'_, AppState>,
    path: Option<String>,
) -> Result<BrowseView, String> {
    let core_arc = Arc::clone(&state.core);
    blocking(move || {
        let raw = path.filter(|value| !value.trim().is_empty());
        let Some(raw) = raw else {
            let mut live = load_volumes().map_err(err_string)?;
            live.sort_by(|left, right| left.mount_point.cmp(&right.mount_point));
            let entries = live
                .into_iter()
                .map(|volume| {
                    let name = if volume.device_name.is_empty() {
                        volume.title.clone()
                    } else {
                        format!("{} ({})", volume.device_name, volume.title)
                    };
                    BrowseEntry {
                        name,
                        path: volume.mount_point,
                        is_dir: true,
                        size: Some(volume.total),
                        modified: None,
                        kind: "volume".to_string(),
                    }
                })
                .collect();
            return Ok(BrowseView {
                path: String::new(),
                parent: None,
                entries,
                volume_id: None,
                relative_scope: None,
            });
        };

        let absolute = std::path::absolute(Path::new(&raw))
            .map_err(|error| format!("Invalid path '{raw}': {error}"))?;
        let metadata = fs::metadata(&absolute)
            .map_err(|error| format!("Cannot open {}: {error}", absolute.display()))?;
        if !metadata.is_dir() {
            return Err(format!("{} is not a folder.", absolute.display()));
        }
        let directory = fs::read_dir(&absolute)
            .map_err(|error| format!("Cannot read {}: {error}", absolute.display()))?;
        let mut entries = Vec::new();
        for item in directory.flatten() {
            let metadata = item.metadata().ok();
            let is_dir = metadata
                .as_ref()
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false);
            let modified = metadata
                .as_ref()
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX));
            let size = if is_dir {
                None
            } else {
                metadata.as_ref().map(|metadata| metadata.len())
            };
            entries.push(BrowseEntry {
                name: item.file_name().to_string_lossy().into_owned(),
                path: item.path().to_string_lossy().into_owned(),
                is_dir,
                size,
                modified,
                kind: if is_dir {
                    "directory".to_string()
                } else {
                    "file".to_string()
                },
            });
        }
        entries.sort_by(|left, right| {
            right
                .is_dir
                .cmp(&left.is_dir)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
                .then_with(|| left.name.cmp(&right.name))
        });
        let (volume_id, relative_scope) = {
            let core = lock(&core_arc);
            match core.registry.lease_for_path(&absolute) {
                Some((lease, relative)) => (
                    Some(lease.volume_id.0),
                    Some(relative_scope_string(&relative)),
                ),
                None => (None, None),
            }
        };
        Ok(BrowseView {
            path: absolute.to_string_lossy().into_owned(),
            parent: absolute
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned()),
            entries,
            volume_id,
            relative_scope,
        })
    })
    .await
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn start_scan(
    app: AppHandle,
    state: State<'_, AppState>,
    path: Option<String>,
) -> Result<ScanResult, String> {
    let core_arc = Arc::clone(&state.core);
    let epochs = Arc::clone(&state.epochs);
    let scan_cancel = Arc::clone(&state.scan_cancel);
    let cancel = {
        let mut slot = lock(&scan_cancel);
        if slot.is_some() {
            return Err("A scan is already running. Wait for it to finish or cancel it.".into());
        }
        let token = CancelToken::new();
        *slot = Some(token.clone());
        token
    };
    let result = blocking(move || run_scan(&app, &core_arc, &epochs, &cancel, path.as_deref())).await;
    *lock(&scan_cancel) = None;
    result
}

#[tauri::command]
pub fn cancel_scan(state: State<'_, AppState>) -> Result<(), String> {
    let slot = lock(&state.scan_cancel);
    match slot.as_ref() {
        Some(token) => {
            token.cancel();
            Ok(())
        }
        None => Err("No scan is currently running.".into()),
    }
}

fn scan_error_message(error: &elora_core::Error) -> String {
    match error {
        elora_core::Error::Cancelled => "Scan cancelled.".to_string(),
        elora_core::Error::LeaseStale { .. } | elora_core::Error::IdentityChanged { .. } => {
            format!(
                "{error}. The scan was not applied because the volume could not be reconfirmed when the walk finished."
            )
        }
        other => other.to_string(),
    }
}

fn run_scan(
    app: &AppHandle,
    core_arc: &Arc<Mutex<crate::state::Core>>,
    epochs: &Arc<EpochBoard>,
    cancel: &CancelToken,
    path: Option<&str>,
) -> Result<ScanResult, String> {
    let started = Instant::now();
    let (mut session, lease, scope, volume_label, mount_display) = {
        let mut core = lock(core_arc);
        refresh_locked(&mut core, epochs)?;
        let (lease, scope) = match path {
            Some(raw) if !raw.trim().is_empty() => {
                let absolute = std::path::absolute(Path::new(raw))
                    .map_err(|error| format!("Invalid folder '{raw}': {error}"))?;
                let metadata = fs::metadata(&absolute)
                    .map_err(|error| format!("Cannot open {}: {error}", absolute.display()))?;
                if !metadata.is_dir() {
                    return Err(format!("{} is not a folder.", absolute.display()));
                }
                let (lease, relative) = core.registry.lease_for_path(&absolute).ok_or_else(
                    || {
                        "That folder is not on a connected volume known to Elora. Refresh drives and try again."
                            .to_string()
                    },
                )?;
                (lease, relative)
            }
            _ => {
                let volumes = core.index.volumes().map_err(err_string)?;
                let leases: Vec<(VolumeInfo, elora_core::volume::registry::VolumeLease)> = volumes
                    .into_iter()
                    .filter(|info| info.online && !info.read_only)
                    .filter_map(|info| {
                        let lease = core.registry.lease(info.id)?;
                        Some((info, lease))
                    })
                    .collect();
                if leases.is_empty() {
                    return Err("No connected writable volume is available to scan.".into());
                }
                let system_drive = std::env::var("SystemDrive")
                    .ok()
                    .map(|drive| format!("{drive}\\"));
                let chosen = leases
                    .iter()
                    .find(|(_, lease)| {
                        lease.mount_point == Path::new("/")
                            || system_drive.as_deref().is_some_and(|expected| {
                                same_mount_str(&lease.mount_point.to_string_lossy(), expected)
                            })
                    })
                    .or_else(|| {
                        leases
                            .iter()
                            .find(|(info, _)| matches!(info.media, MediaClass::Ssd | MediaClass::Hdd))
                    })
                    .or_else(|| leases.first())
                    .ok_or_else(|| "No connected writable volume is available to scan.".to_string())?;
                (chosen.1.clone(), PathBuf::new())
            }
        };
        let session = core.index.session().map_err(err_string)?;
        let volume_label = core
            .index
            .volume(lease.volume_id)
            .ok()
            .flatten()
            .map(|volume| {
                if volume.label.is_empty() {
                    "Volume".to_string()
                } else {
                    volume.label
                }
            })
            .unwrap_or_else(|| format!("Volume {}", lease.volume_id.0));
        let mount_display = lease.mount_point.to_string_lossy().into_owned();
        (session, lease, scope, volume_label, mount_display)
    };

    let expected = expected_snapshot(&lease)?;
    let guard = ProbeScanGuard {
        board: Arc::clone(epochs),
        probe: SysinfoProbe,
        expected,
        mount_point: lease.mount_point.clone(),
    };
    let volume_id = lease.volume_id.0;
    let app_handle = app.clone();
    let progress = move |event: ScanProgress| {
        let _ = app_handle.emit(
            "scan-progress",
            ScanProgressView {
                volume_id,
                files: event.files,
                dirs: event.dirs,
                bytes: event.bytes,
                skipped: event.skipped,
            },
        );
    };
    let scope_display = relative_scope_string(&scope);
    let outcome = session.scan(
        &lease,
        &scope,
        &ScanOptions::default(),
        &progress,
        cancel,
        &guard,
    );
    match outcome {
        Ok(summary) => {
            if let Ok(live) = load_volumes() {
                let mount = lease.mount_point.to_string_lossy();
                if let Some(volume) = live
                    .iter()
                    .find(|volume| same_mount_str(&volume.mount_point, &mount))
                {
                    let _ = session.record_volume_sample(
                        lease.volume_id,
                        volume.total,
                        volume.available,
                    );
                }
            }
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            Ok(scan_result(
                &summary,
                volume_label,
                mount_display,
                scope_display,
                duration_ms,
            ))
        }
        Err(error) => {
            if let elora_core::Error::DeviceLost { volume_id } = &error {
                let mut core = lock(core_arc);
                let crate::state::Core { index, registry } = &mut *core;
                let _ = registry.report_device_lost(index, VolumeId(*volume_id));
                let _ = sync_epochs(&core, epochs);
            }
            Err(scan_error_message(&error))
        }
    }
}

// ---------------------------------------------------------------------------
// Analysis and duplicate detection
// ---------------------------------------------------------------------------

fn duplicate_stage_name(stage: DuplicateStage) -> &'static str {
    match stage {
        DuplicateStage::Collecting => "collecting",
        DuplicateStage::QuickHash => "quick_hash",
        DuplicateStage::Identity => "identity",
        DuplicateStage::FullHash => "full_hash",
    }
}

struct RootTask {
    volume: VolumeInfo,
    root: RootInfo,
    lease: elora_core::volume::registry::VolumeLease,
}

#[tauri::command]
pub async fn run_analysis(
    app: AppHandle,
    state: State<'_, AppState>,
    include_duplicates: bool,
) -> Result<AnalysisView, String> {
    let core_arc = Arc::clone(&state.core);
    let reader_arc = Arc::clone(&state.reader);
    let epochs = Arc::clone(&state.epochs);
    let cache_arc = Arc::clone(&state.cache);
    let analysis_cancel = Arc::clone(&state.analysis_cancel);
    let cancel = {
        let mut slot = lock(&analysis_cancel);
        if slot.is_some() {
            return Err(
                "An analysis is already running. Wait for it to finish or cancel it.".into(),
            );
        }
        let token = CancelToken::new();
        *slot = Some(token.clone());
        token
    };
    let result = blocking(move || {
        run_analysis_work(
            &app,
            &core_arc,
            &reader_arc,
            &epochs,
            &cache_arc,
            include_duplicates,
            &cancel,
        )
    })
    .await;
    *lock(&analysis_cancel) = None;
    result
}

#[tauri::command]
pub fn cancel_analysis(state: State<'_, AppState>) -> Result<(), String> {
    let slot = lock(&state.analysis_cancel);
    match slot.as_ref() {
        Some(token) => {
            token.cancel();
            Ok(())
        }
        None => Err("No analysis is currently running.".into()),
    }
}

#[tauri::command]
pub async fn get_cached_analysis(state: State<'_, AppState>) -> Result<Option<AnalysisView>, String> {
    let cache_arc = Arc::clone(&state.cache);
    blocking(move || {
        let cache = lock(&cache_arc);
        Ok(cache.as_ref().map(|cached| {
            analysis_view(
                &cached.analysis,
                cached.include_duplicates,
                &cached.volume_views,
                &cached.duplicate_groups,
            )
        }))
    })
    .await
}

#[allow(clippy::too_many_arguments)]
fn run_analysis_work(
    app: &AppHandle,
    core_arc: &Arc<Mutex<crate::state::Core>>,
    reader_arc: &Arc<Mutex<elora_core::index::IndexReader>>,
    epochs: &Arc<EpochBoard>,
    cache_arc: &Arc<Mutex<Option<CachedAnalysis>>>,
    include_duplicates: bool,
    cancel: &CancelToken,
) -> Result<AnalysisView, String> {
    let _ = app.emit(
        "analysis-progress",
        AnalysisProgressView {
            phase: "prepare".to_string(),
            root_id: None,
            scope: None,
            stage: None,
            files_done: 0,
            files_total: 0,
            bytes_read: 0,
        },
    );

    let (session, tasks, lease_mounts) = {
        let mut core = lock(core_arc);
        refresh_locked(&mut core, epochs)?;
        let session = core.index.session().map_err(err_string)?;
        let volumes = core.index.volumes().map_err(err_string)?;
        let mut tasks = Vec::new();
        let mut lease_mounts = HashMap::new();
        for info in &volumes {
            let Some(lease) = core.registry.lease(info.id) else {
                continue;
            };
            lease_mounts.insert(
                info.id.0,
                lease.mount_point.to_string_lossy().into_owned(),
            );
            if !info.online || info.read_only {
                continue;
            }
            let roots = core.index.roots_of_volume(info.id).map_err(err_string)?;
            for root in roots {
                tasks.push(RootTask {
                    volume: info.clone(),
                    root,
                    lease: lease.clone(),
                });
            }
        }
        (session, tasks, lease_mounts)
    };

    let live = load_volumes().map_err(err_string)?;
    let mut roots: HashMap<i64, RootInfo> = HashMap::new();
    for task in &tasks {
        roots.insert(task.root.id, task.root.clone());
    }

    let mut reports: HashMap<i64, elora_core::duplicates::DuplicateReport> = HashMap::new();
    if include_duplicates {
        let duplicate_options = DuplicateOptions::default();
        for task in &tasks {
            if cancel.is_cancelled() {
                return Err("Analysis cancelled.".into());
            }
            let _ = app.emit(
                "analysis-progress",
                AnalysisProgressView {
                    phase: "duplicates".to_string(),
                    root_id: Some(task.root.id),
                    scope: Some(task.root.scope.clone()),
                    stage: Some("collecting".to_string()),
                    files_done: 0,
                    files_total: 0,
                    bytes_read: 0,
                },
            );
            let app_for_progress = app.clone();
            let root_id = task.root.id;
            let scope = task.root.scope.clone();
            let progress = move |event: DuplicateProgress| {
                let _ = app_for_progress.emit(
                    "analysis-progress",
                    AnalysisProgressView {
                        phase: "duplicates".to_string(),
                        root_id: Some(root_id),
                        scope: Some(scope.clone()),
                        stage: Some(duplicate_stage_name(event.stage).to_string()),
                        files_done: event.files_done,
                        files_total: event.files_total,
                        bytes_read: event.bytes_read,
                    },
                );
            };
            let report = session
                .find_duplicates(&task.lease, task.root.id, &duplicate_options, &progress, cancel)
                .map_err(|error| match error {
                    elora_core::Error::Cancelled => "Analysis cancelled.".to_string(),
                    other => format!("Duplicate detection failed: {other}"),
                })?;
            reports.insert(task.root.id, report);
        }
    }

    let _ = app.emit(
        "analysis-progress",
        AnalysisProgressView {
            phase: "analyze".to_string(),
            root_id: None,
            scope: None,
            stage: None,
            files_done: 0,
            files_total: 0,
            bytes_read: 0,
        },
    );

    let now = now_unix();
    let options = AnalysisOptions::default();
    let root_reports: Vec<RootDuplicateReport> = if include_duplicates {
        tasks
            .iter()
            .filter_map(|task| {
                reports.get(&task.root.id).map(|report| RootDuplicateReport {
                    root_id: task.root.id,
                    report: report.clone(),
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let analysis = {
        let reader = lock(reader_arc);
        analyze_with_duplicates(&reader, now, &options, &root_reports).map_err(err_string)?
    };

    let mut duplicate_plans: HashMap<i64, elora_engine::DuplicatePlan> = HashMap::new();
    for (root_id, report) in &reports {
        let Some(task) = tasks.iter().find(|task| task.root.id == *root_id) else {
            continue;
        };
        let Some(root) = roots.get(root_id) else {
            continue;
        };
        let plan = plan_duplicate_actions(
            &task.volume,
            root,
            report,
            &task.lease.mount_point,
            &DuplicatePlanOptions {
                policy: DuplicatePolicy {
                    replacement: DuplicateReplacement::Delete,
                },
                protection: options.protection.clone(),
            },
        );
        duplicate_plans.insert(*root_id, plan);
    }

    let mut duplicate_groups: HashMap<i64, Vec<crate::dto::DuplicateGroupView>> = HashMap::new();
    for task in &tasks {
        if let Some(report) = reports.get(&task.root.id) {
            let views = duplicate_group_views(
                task.volume.id.0,
                task.root.id,
                &task.root.scope,
                report,
                duplicate_plans.get(&task.root.id),
            );
            duplicate_groups
                .entry(task.volume.id.0)
                .or_default()
                .extend(views);
        }
    }

    let volume_views_vec = {
        let reader = lock(reader_arc);
        build_volume_views(&reader, &lease_mounts, &live)?
    };
    let volume_views: HashMap<i64, crate::dto::VolumeView> = volume_views_vec
        .into_iter()
        .map(|view| (view.id, view))
        .collect();
    let view = analysis_view(&analysis, include_duplicates, &volume_views, &duplicate_groups);

    let mount_points: HashMap<i64, PathBuf> = tasks
        .iter()
        .map(|task| (task.volume.id.0, task.lease.mount_point.clone()))
        .collect();
    let cached = CachedAnalysis {
        analysis,
        include_duplicates,
        reports,
        roots,
        duplicate_plans,
        volume_views,
        mount_points,
        duplicate_groups,
    };
    *lock(cache_arc) = Some(cached);
    Ok(view)
}

// ---------------------------------------------------------------------------
// Cleanup preview and execution
// ---------------------------------------------------------------------------

fn prepare_plan(
    core_arc: &Arc<Mutex<crate::state::Core>>,
    epochs: &Arc<EpochBoard>,
    cache_arc: &Arc<Mutex<Option<CachedAnalysis>>>,
    request: &CleanupRequest,
) -> Result<(elora_cleanup::CleanupPlan, elora_core::volume::registry::VolumeLease), String> {
    let mut core = lock(core_arc);
    refresh_locked(&mut core, epochs)?;
    let volume_id = VolumeId(request.volume_id);
    let volume = core
        .index
        .volume(volume_id)
        .map_err(err_string)?
        .ok_or_else(|| format!("Volume {} is not known to Elora.", request.volume_id))?;
    let lease = core
        .registry
        .lease(volume_id)
        .ok_or_else(|| "The volume is not connected; cleanup is unavailable.".to_string())?;
    if !volume.online {
        return Err("The volume is offline; cleanup is unavailable.".into());
    }
    if volume.read_only {
        return Err("The volume is read-only; cleanup is unavailable.".into());
    }
    let cache_guard = lock(cache_arc);
    let Some(cache) = cache_guard.as_ref() else {
        return Err("No analysis is available. Run analysis before cleanup.".into());
    };
    let plan = build_cleanup_plan(cache, &volume, &lease.mount_point, request)?;
    Ok((plan, lease))
}

#[tauri::command]
pub async fn preview_cleanup(
    state: State<'_, AppState>,
    request: CleanupRequest,
) -> Result<CleanupResult, String> {
    let core_arc = Arc::clone(&state.core);
    let epochs = Arc::clone(&state.epochs);
    let cache_arc = Arc::clone(&state.cache);
    blocking(move || {
        let (plan, lease) = prepare_plan(&core_arc, &epochs, &cache_arc, &request)?;
        let guard = AppCleanupGuard {
            core: Arc::clone(&core_arc),
            epochs: Arc::clone(&epochs),
            lease,
        };
        let backend = default_backend();
        let cancel = CancelToken::new();
        let context = CleanupContext {
            probe: &RealProbe,
            guard: &guard,
            backend: backend.as_ref(),
            clock: &SystemClock,
            cancel: &cancel,
            operation_id: "dry-run",
        };
        let report = dry_run(&plan, &context);
        Ok(cleanup_result(&plan, &report, backend_info(), None))
    })
    .await
}

#[tauri::command]
pub async fn execute_cleanup(
    state: State<'_, AppState>,
    request: CleanupRequest,
) -> Result<CleanupResult, String> {
    let core_arc = Arc::clone(&state.core);
    let epochs = Arc::clone(&state.epochs);
    let cache_arc = Arc::clone(&state.cache);
    let audit_dir = state.audit_dir.clone();
    blocking(move || {
        let (plan, lease) = prepare_plan(&core_arc, &epochs, &cache_arc, &request)?;
        let permit = {
            let core = lock(&core_arc);
            core.index.begin_cleanup(plan.volume_id).map_err(|error| {
                format!("Cleanup was not started (nothing was removed): {error}")
            })?
        };
        fs::create_dir_all(&audit_dir).map_err(|error| {
            format!(
                "Could not create the audit folder {}; nothing was removed: {error}",
                audit_dir.display()
            )
        })?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis());
        let operation_id = format!("op-{stamp}-{}", std::process::id());
        let audit_path = audit_dir.join(format!("cleanup-{stamp}.jsonl"));
        let mut audit = JsonlAudit::open(&audit_path, &plan).map_err(|error| {
            format!("Cleanup audit log could not be opened; nothing was removed: {error}")
        })?;
        let guard = AppCleanupGuard {
            core: Arc::clone(&core_arc),
            epochs: Arc::clone(&epochs),
            lease,
        };
        let backend = default_backend();
        let cancel = CancelToken::new();
        let context = CleanupContext {
            probe: &RealProbe,
            guard: &guard,
            backend: backend.as_ref(),
            clock: &SystemClock,
            cancel: &cancel,
            operation_id: &operation_id,
        };
        let report = execute(&plan, &permit, &mut audit, &context);
        let audit_display = crate::dto::display_absolute_path(audit.path());
        Ok(cleanup_result(
            &plan,
            &report,
            backend_info(),
            Some(audit_display),
        ))
    })
    .await
}
