//! Local read-only adapters for AI coding agents and harnesses.
//!
//! All adapters enforce privacy-by-type-system: only allowlisted metadata and
//! numeric counters are deserialized; prompts, transcripts, and credentials are
//! never retained, cached, or exported.
//!
//! Internal library of the `convoylens` command-line tool and the ConvoyLens desktop app. It has
//! no stable API: any release can change or remove any item.

pub mod admit;
pub mod aider;
pub mod antigravity;
pub mod cache;
pub mod claude;
pub mod cline;
pub mod codex;
pub mod common;
pub mod copilot;
pub mod cursor;
pub mod gemini;
pub mod grok;
pub mod hermes;
pub mod liveness;
pub mod locations;
pub mod opencode;
pub mod registry;
pub mod t3;

pub use cache::MetadataCache;
pub use common::{Adapter, AdapterOutput, CollectContext, Presence};
pub use convoylens_core;
pub use locations::{LocationCandidate, Origin, Role, ScanEnv};
pub use registry::AdapterRegistry;

// The SQL access log (`sql-access-log`) is a test instrument: it must never end up
// in an optimized (release) build. Debug test builds enable it through the self
// dev-dependency; `cargo test --release` / `--all-features` release builds fail here on purpose.
#[cfg(all(feature = "sql-access-log", not(debug_assertions)))]
compile_error!(
    "feature `sql-access-log` is test-only and must not be enabled in release builds \
     (no `--release` together with this feature or `--all-features`)"
);
