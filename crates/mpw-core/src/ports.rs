//! Architectural port traits for MPW (`docs/design/architecture.md` §3, ADR-001).
//!
//! Standalone adapters (files + SQLite) and Mind Place integration adapters
//! (`state.sqlite3`, curation pipeline, hosted tunnel) implement these traits
//! and are verified by the `mpw-conformance` test suite.

use crate::error::Result;
use crate::llm::{LlmRequest, LlmResponse};
use crate::notify::Notification;
use serde::{Deserialize, Serialize};

/// Canonical architectural port names defined by ADR-001.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum PortKind {
    Store,
    MemoryPort,
    ArchivePort,
    Notifier,
    Runner,
    LlmClient,
}

impl PortKind {
    /// Complete set of ports required by the MPW ports-and-adapters contract.
    pub const ALL: [Self; 6] = [
        Self::Store,
        Self::MemoryPort,
        Self::ArchivePort,
        Self::Notifier,
        Self::Runner,
        Self::LlmClient,
    ];

    /// Canonical identifier matching the architecture specification.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Store => "Store",
            Self::MemoryPort => "MemoryPort",
            Self::ArchivePort => "ArchivePort",
            Self::Notifier => "Notifier",
            Self::Runner => "Runner",
            Self::LlmClient => "LlmClient",
        }
    }
}

/// Health and identity report returned by an adapter implementing a port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortHealth {
    pub port: PortKind,
    pub adapter: String,
    pub ready: bool,
    pub detail: Option<String>,
}

impl PortHealth {
    /// Constructs a healthy status record for a given port and adapter name.
    pub fn ready(port: PortKind, adapter: impl Into<String>) -> Self {
        Self {
            port,
            adapter: adapter.into(),
            ready: true,
            detail: None,
        }
    }
}

/// Persistence port for MPW op logs, projected state, claims, and ledger (`WP03`/`WP04`).
pub trait Store {
    fn adapter_name(&self) -> &'static str;
    fn health(&self) -> Result<PortHealth>;
}

/// Curated memory read/write port integrated with Mind Place (`WP19`).
pub trait MemoryPort {
    fn adapter_name(&self) -> &'static str;
    fn health(&self) -> Result<PortHealth>;
}

/// Session transcript archive port preserving stable source identity (`WP19`).
pub trait ArchivePort {
    fn adapter_name(&self) -> &'static str;
    fn health(&self) -> Result<PortHealth>;
}

/// Outbound notification port (e.g., ntfy / Telegram, `WP16`).
pub trait Notifier {
    fn adapter_name(&self) -> &'static str;
    fn health(&self) -> Result<PortHealth>;
    /// Sends one notification. A failure is an error; retrying is the caller's job.
    fn notify(&self, notification: &Notification) -> Result<()>;
}

/// Agent execution runner port (`copy-prompt`, `headless`, `pty`, Orca, `WP06`/`WP08`/`WP09`).
pub trait Runner {
    fn adapter_name(&self) -> &'static str;
    fn health(&self) -> Result<PortHealth>;
}

/// Direct LLM invocation port for planner, reviewer, and distiller (`WP13`).
pub trait LlmClient {
    fn adapter_name(&self) -> &'static str;
    fn health(&self) -> Result<PortHealth>;
    fn complete(&self, request: &LlmRequest) -> Result<LlmResponse>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_kind_enumerates_all_six_canonical_ports() {
        let names: Vec<&str> = PortKind::ALL.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "Store",
                "MemoryPort",
                "ArchivePort",
                "Notifier",
                "Runner",
                "LlmClient"
            ]
        );
        for port in PortKind::ALL {
            let json = serde_json::to_value(port).expect("PortKind serializes");
            assert_eq!(json.as_str(), Some(port.as_str()));
        }
    }
}
