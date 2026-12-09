//! Core domain, format pin, and architectural ports for Mind Place Workstation (MPW).
//!
//! `WP03` adds the SQLite index ([`store`]), the deterministic log projection
//! ([`projection`]), the effective ruleset and rule chain ([`ruleset`]), and the board lane
//! engine ([`lanes`]). `WP04` adds the task status machine ([`status`]) and claims with
//! leases and fencing ([`claims`]). `WP06` adds the worker contract ([`worker`]).
//! `WP07` adds the context compiler ([`compiler`]) and its writer ([`materialize`]). Later
//! work packages add the ledger and eviction (`WP10`/`WP14`).

mod acceptance;
pub mod agent_loop;
pub mod claims;
pub use acceptance::{AcceptanceCheck, AcceptanceGate};
pub mod compiler;
pub mod distiller;
pub mod error;
pub mod format;
pub mod lanes;
pub mod ledger;
pub mod llm;
pub mod materialize;
pub mod notify;
pub mod op_log;
pub mod planner;
pub mod ports;
pub mod projection;
pub mod record;
pub mod reviewer;
pub mod ruleset;
pub mod skills;
pub mod status;
pub mod store;
pub mod utility;
pub mod worker;

pub use claims::ClaimStore;
pub use error::{MpwError, Result};
pub use format::{pinned_cnf_format, CnfLimits, FormatPin, CNF_DIALECT_VERSION, CNF_SPEC_VERSION};
pub use ports::{
    ArchivePort, LlmClient, MemoryPort, Notifier, PortHealth, PortKind, Runner, Store,
};
pub use store::SqliteStore;

use serde::Serialize;

/// Crate version compiled from `Cargo.toml`.
pub const CRATE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Machine-readable summary of core version, pinned CNF format, and registered ports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootstrapManifest {
    pub crate_version: &'static str,
    pub format_pin: FormatPin,
    pub ports: Vec<&'static str>,
}

/// Returns the deterministic bootstrap manifest for `mpw-core`.
pub fn bootstrap_manifest() -> BootstrapManifest {
    BootstrapManifest {
        crate_version: CRATE_VERSION,
        format_pin: pinned_cnf_format(),
        ports: PortKind::ALL.iter().map(|p| p.as_str()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_manifest_serializes_cleanly() {
        let manifest = bootstrap_manifest();
        assert_eq!(manifest.ports.len(), 6);
        let json = serde_json::to_value(&manifest).expect("manifest serializes to JSON");
        assert_eq!(json["format_pin"]["spec_version"], "cnf-v1");
        assert_eq!(json["ports"][0], "Store");
    }
}
