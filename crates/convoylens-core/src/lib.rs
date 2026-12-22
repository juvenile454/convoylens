//! Core domain engine for ConvoyLens.
//!
//! Strictly local, metadata-only data model, iterative session tree builder,
//! O(n) faceted filtering, token/cost analytics, OpenRouter pricing estimator,
//! settings persistence, and atomic CSV/JSON export.
//!
//! Internal library of the `convoylens` command-line tool and the ConvoyLens desktop app. It has
//! no stable API: any release can change or remove any item.

pub mod export;
pub mod filters;
pub mod health;
pub mod links;
pub mod model;
pub mod paths;
pub mod prices;
pub mod settings;
pub mod sources;
pub mod tree;
pub mod usage;
pub mod view;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
