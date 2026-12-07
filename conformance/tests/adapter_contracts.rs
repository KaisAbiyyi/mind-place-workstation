use mpw_conformance::{verify_all_ports, verify_llm_client_port, verify_store_port, AdapterBundle};
use mpw_core::llm::{ApiDialect, ApiKey, HttpApiLlmClient, LlmRequest, LlmResponse};
use mpw_core::{
    ArchivePort, LlmClient, MemoryPort, MpwError, Notifier, PortHealth, PortKind, Result, Runner,
    Store,
};

struct StubStore(&'static str, bool);
impl Store for StubStore {
    fn adapter_name(&self) -> &'static str {
        self.0
    }
    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth {
            port: PortKind::Store,
            adapter: self.0.to_string(),
            ready: self.1,
            detail: None,
        })
    }
}

struct StubMemory;
impl MemoryPort for StubMemory {
    fn adapter_name(&self) -> &'static str {
        "stub-memory"
    }
    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth::ready(PortKind::MemoryPort, self.adapter_name()))
    }
}

struct StubArchive;
impl ArchivePort for StubArchive {
    fn adapter_name(&self) -> &'static str {
        "stub-archive"
    }
    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth::ready(
            PortKind::ArchivePort,
            self.adapter_name(),
        ))
    }
}

struct StubNotifier;
impl Notifier for StubNotifier {
    fn adapter_name(&self) -> &'static str {
        "stub-notifier"
    }
    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth::ready(PortKind::Notifier, self.adapter_name()))
    }
    fn notify(&self, _notification: &mpw_core::notify::Notification) -> Result<()> {
        Ok(())
    }
}

struct StubRunner;
impl Runner for StubRunner {
    fn adapter_name(&self) -> &'static str {
        "stub-runner"
    }
    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth::ready(PortKind::Runner, self.adapter_name()))
    }
}

struct StubLlm;
impl LlmClient for StubLlm {
    fn adapter_name(&self) -> &'static str {
        "stub-llm"
    }
    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth::ready(PortKind::LlmClient, self.adapter_name()))
    }
    fn complete(&self, request: &LlmRequest) -> Result<LlmResponse> {
        Ok(LlmResponse {
            text: format!("ok:{}", request.role.as_str()),
            model: request.model.clone().unwrap_or_else(|| "stub-model".into()),
            provider: self.adapter_name().into(),
            structured: None,
            usage: None,
        })
    }
}

struct FailingStore;
impl Store for FailingStore {
    fn adapter_name(&self) -> &'static str {
        "broken-store"
    }
    fn health(&self) -> Result<PortHealth> {
        Err(MpwError::Unavailable("sqlite locked".into()))
    }
}

#[test]
fn conformance_passes_for_compliant_six_port_bundle() {
    let store = StubStore("stub-sqlite-store", true);
    let memory = StubMemory;
    let archive = StubArchive;
    let notifier = StubNotifier;
    let runner = StubRunner;
    let llm = StubLlm;

    let report = verify_all_ports(&AdapterBundle {
        store: &store,
        memory: &memory,
        archive: &archive,
        notifier: &notifier,
        runner: &runner,
        llm_client: &llm,
    });

    assert!(report.passed, "expected conformance pass: {:?}", report);
    assert_eq!(report.results.len(), 6);
}

#[test]
fn conformance_rejects_empty_adapter_name_and_unhealthy_ports() {
    let empty_name = StubStore("", true);
    let empty_res = verify_store_port(&empty_name);
    assert!(!empty_res.passed);

    let unready = StubStore("unready-store", false);
    let unready_res = verify_store_port(&unready);
    assert!(!unready_res.passed);

    let err_res = verify_store_port(&FailingStore);
    assert!(!err_res.passed);
    assert!(err_res.message.contains("MPW_UNAVAILABLE"));
}

#[test]
fn sqlite_store_passes_the_store_port_check() {
    let store = mpw_core::SqliteStore::open_in_memory().expect("in-memory index");
    let result = verify_store_port(&store);
    assert!(result.passed, "{}", result.message);
}

#[test]
fn http_api_llm_client_passes_the_llm_port_check() {
    let key = ApiKey::new("test-key").expect("valid key");
    let client = HttpApiLlmClient::new(
        ApiDialect::AnthropicMessages,
        Some("https://api.anthropic.com".into()),
        "claude-sonnet-5-5",
        key,
    )
    .expect("valid http client");
    let result = verify_llm_client_port(&client);
    assert!(result.passed, "{}", result.message);
}
