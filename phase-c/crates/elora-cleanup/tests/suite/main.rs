//! Integration tests of `elora-cleanup`, one crate so that the shared fakes are compiled once.
//!
//! * `plan`: C1 selection and plan model
//! * `verify`: C2 live verification
//! * `guard`: C3 volume guard
//! * `coordinator`: C5 orchestration, audit and fail-closed behavior
//! * `end_to_end`: C6a real index, real engine, real Linux Trash backend, real audit file

#[cfg(test)]
mod common;
#[cfg(test)]
mod coordinator;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod end_to_end;
#[cfg(test)]
mod guard;
#[cfg(test)]
mod plan;
#[cfg(test)]
mod verify;
