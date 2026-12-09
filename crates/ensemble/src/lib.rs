//! ACP worker supervision and its independently validated configuration.

// ACP's nested connection driver exceeds the default recursion limit when
// proving `Send`, even with the callback futures erased (rust-lang/rust#159228).
#![recursion_limit = "256"]

pub mod config;
mod supervisor;
pub use supervisor::{EnsembleSupervisor, preflight_existing_logs};
