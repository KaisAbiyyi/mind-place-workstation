//! Adapter conformance suite for Mind Place Workstation (`docs/design/architecture.md` §3).
//!
//! Both standalone adapters (file + SQLite) and Mind Place integration adapters
//! (`MPW-WP19`) run this suite to verify contract compliance across all six
//! architectural ports (`Store`, `MemoryPort`, `ArchivePort`, `Notifier`, `Runner`, `LlmClient`).

use mpw_core::{
    ArchivePort, LlmClient, MemoryPort, Notifier, PortHealth, PortKind, Result, Runner, Store,
};

/// Borrowed bundle of all six port implementations under test.
pub struct AdapterBundle<'a> {
    pub store: &'a dyn Store,
    pub memory: &'a dyn MemoryPort,
    pub archive: &'a dyn ArchivePort,
    pub notifier: &'a dyn Notifier,
    pub runner: &'a dyn Runner,
    pub llm_client: &'a dyn LlmClient,
}

/// Result of checking one port adapter against the conformance contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortConformanceResult {
    pub port: PortKind,
    pub adapter: String,
    pub passed: bool,
    pub message: String,
}

/// Aggregated result across all checked ports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceReport {
    pub passed: bool,
    pub results: Vec<PortConformanceResult>,
}

fn verify_port(
    expected: PortKind,
    adapter_name: &str,
    health: Result<PortHealth>,
) -> PortConformanceResult {
    if adapter_name.trim().is_empty() {
        return PortConformanceResult {
            port: expected,
            adapter: String::new(),
            passed: false,
            message: format!("{} adapter_name() must not be empty", expected.as_str()),
        };
    }

    match health {
        Err(err) => PortConformanceResult {
            port: expected,
            adapter: adapter_name.to_string(),
            passed: false,
            message: format!(
                "{} health() failed [{}]: {}",
                expected.as_str(),
                err.code(),
                err
            ),
        },
        Ok(report) if report.port != expected => PortConformanceResult {
            port: expected,
            adapter: adapter_name.to_string(),
            passed: false,
            message: format!(
                "{} adapter reported mismatched port {}",
                expected.as_str(),
                report.port.as_str()
            ),
        },
        Ok(report) if report.adapter != adapter_name => PortConformanceResult {
            port: expected,
            adapter: adapter_name.to_string(),
            passed: false,
            message: format!(
                "{} health().adapter '{}' did not match adapter_name() '{}'",
                expected.as_str(),
                report.adapter,
                adapter_name
            ),
        },
        Ok(report) if !report.ready => PortConformanceResult {
            port: expected,
            adapter: adapter_name.to_string(),
            passed: false,
            message: format!("{} adapter reported ready=false", expected.as_str()),
        },
        Ok(_) => PortConformanceResult {
            port: expected,
            adapter: adapter_name.to_string(),
            passed: true,
            message: format!("{} contract OK ({})", expected.as_str(), adapter_name),
        },
    }
}

/// Verifies a [`Store`] adapter implementation.
pub fn verify_store_port(store: &dyn Store) -> PortConformanceResult {
    verify_port(PortKind::Store, store.adapter_name(), store.health())
}

/// Verifies a [`MemoryPort`] adapter implementation.
pub fn verify_memory_port(memory: &dyn MemoryPort) -> PortConformanceResult {
    verify_port(PortKind::MemoryPort, memory.adapter_name(), memory.health())
}

/// Verifies an [`ArchivePort`] adapter implementation.
pub fn verify_archive_port(archive: &dyn ArchivePort) -> PortConformanceResult {
    verify_port(
        PortKind::ArchivePort,
        archive.adapter_name(),
        archive.health(),
    )
}

/// Verifies a [`Notifier`] adapter implementation.
pub fn verify_notifier_port(notifier: &dyn Notifier) -> PortConformanceResult {
    verify_port(
        PortKind::Notifier,
        notifier.adapter_name(),
        notifier.health(),
    )
}

/// Verifies a [`Runner`] adapter implementation.
pub fn verify_runner_port(runner: &dyn Runner) -> PortConformanceResult {
    verify_port(PortKind::Runner, runner.adapter_name(), runner.health())
}

/// Verifies an [`LlmClient`] adapter implementation.
pub fn verify_llm_client_port(llm: &dyn LlmClient) -> PortConformanceResult {
    verify_port(PortKind::LlmClient, llm.adapter_name(), llm.health())
}

/// Runs the full baseline conformance suite against all six architectural ports.
pub fn verify_all_ports(bundle: &AdapterBundle<'_>) -> ConformanceReport {
    let results = vec![
        verify_store_port(bundle.store),
        verify_memory_port(bundle.memory),
        verify_archive_port(bundle.archive),
        verify_notifier_port(bundle.notifier),
        verify_runner_port(bundle.runner),
        verify_llm_client_port(bundle.llm_client),
    ];
    let passed = results.iter().all(|r| r.passed);
    ConformanceReport { passed, results }
}
