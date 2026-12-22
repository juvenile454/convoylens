//! Shared SYNTHETIC test fixtures for the adapter integration tests.
//!
//! Every integration test crate compiles this module separately and uses only parts of it.
#![allow(dead_code)]

pub mod cline_v4;
pub mod core_set;
pub mod extended_set;
pub mod extended_set_extra;
pub mod kit;
pub mod layout;
#[cfg(target_os = "linux")]
pub mod process;
