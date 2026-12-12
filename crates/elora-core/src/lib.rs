//! Elora core.
//!
//! Rule: this crate never depends on Tauri, egui or any other UI framework.
//! Long-running work reports through [`progress::ProgressSink`] and is
//! stopped through [`progress::CancelToken`].

pub mod category;
pub mod coordinator;
pub mod device_error;
pub mod device_watch;
pub mod duplicates;
pub mod error;
pub mod format;
pub mod fs;
pub mod index;
pub mod jobs;
pub mod lease_guard;
pub mod progress;
pub mod scan;
pub mod scan_status;
pub mod scan_workers;
pub mod staging_policy;
pub mod volume;
pub mod volumes;

pub use error::{Error, Result};

#[cfg(test)]
mod testutil;
