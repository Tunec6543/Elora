//! Elora desktop shell: Tauri commands over the existing `elora-core`,
//! `elora-engine` and `elora-cleanup` crates.

mod commands;
mod dto;
mod state;

use std::sync::{Arc, Mutex};

use elora_core::index::Index;
use elora_core::lease_guard::EpochBoard;
use elora_core::volume::probe::SysinfoProbe;
use elora_core::volume::registry::VolumeRegistry;
use tauri::Manager;

use crate::state::{AppState, Core, sync_epochs};

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let app_data_dir = app
                .path()
                .app_data_dir()
                .map_err(|error| format!("Cannot locate the app data folder: {error}"))?;
            std::fs::create_dir_all(&app_data_dir)
                .map_err(|error| format!("Cannot create {}: {error}", app_data_dir.display()))?;
            let database_path = app_data_dir.join("elora.db");
            let mut index = Index::open(&database_path).map_err(|error| {
                format!(
                    "Elora cannot open its index at {}: {error}. Another Elora window may already be running.",
                    database_path.display()
                )
            })?;
            let mut registry = VolumeRegistry::new(SysinfoProbe);
            registry
                .refresh(&mut index)
                .map_err(|error| format!("Cannot read connected volumes: {error}"))?;
            let epochs = EpochBoard::new();
            let core = Core { index, registry };
            sync_epochs(&core, &epochs).map_err(|error| {
                format!("Cannot publish volume leases: {error}")
            })?;
            let reader = core
                .index
                .reader()
                .map_err(|error| format!("Cannot open the index reader: {error}"))?;
            let audit_dir = app_data_dir.join("audit");
            app.manage(AppState {
                core: Arc::new(Mutex::new(core)),
                reader: Arc::new(Mutex::new(reader)),
                epochs,
                scan_cancel: Arc::new(Mutex::new(None)),
                analysis_cancel: Arc::new(Mutex::new(None)),
                cache: Arc::new(Mutex::new(None)),
                audit_dir,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_backend_status,
            commands::get_dashboard,
            commands::get_history,
            commands::browse_directory,
            commands::start_scan,
            commands::cancel_scan,
            commands::run_analysis,
            commands::cancel_analysis,
            commands::get_cached_analysis,
            commands::preview_cleanup,
            commands::execute_cleanup,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Elora");
}
