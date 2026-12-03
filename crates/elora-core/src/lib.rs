//! Elora core.
//!
//! Rule: this crate never depends on Tauri, egui or any other UI framework.
//! Long-running work reports through [`progress::ProgressSink`] and is
//! stopped through [`progress::CancelToken`].

pub mod category;
pub mod duplicates;
pub mod error;
pub mod format;
pub mod index;
pub mod progress;
pub mod scan;
pub mod volumes;

pub use error::{Error, Result};
