use crate::runtime::{unavailable, Runtime};
use mpw_core::llm::{ApiDialect, ApiKey, HttpApiLlmClient, LlmClient, LlmRequest, LlmRole};
use mpw_core::{MpwError, Result, SqliteStore};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const MAX_RUNNING: usize = 2;
const MAX_RECENT: usize = 32;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Anthropic,
    OpenAi,
}

impl Provider {
    fn config(self) -> (&'static str, ApiDialect, &'static str) {
        match self {
            Self::Anthropic => (
                "anthropic",
                ApiDialect::AnthropicMessages,
                "MPW_CHAT_ANTHROPIC_API_KEY",
            ),
            Self::OpenAi => ("open_ai", ApiDialect::OpenAiChat, "MPW_CHAT_OPENAI_API_KEY"),
        }
    }
}

pub(crate) fn capabilities() -> Value {
    json!([Provider::Anthropic, Provider::OpenAi]
        .iter()
        .filter_map(|provider| {
            let (id, _, key) = provider.config();
            std::env::var(key)
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(|_| id)
        })
        .collect::<Vec<_>>())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChatRequest {
    project: String,
    provider: Provider,
    model: String,
    effort: Option<String>,
    prompt: String,
}

#[derive(Default)]
pub(crate) struct ChatQueue(Mutex<VecDeque<ChatJob>>);

struct ChatJob {
    id: String,
    result: Option<Value>,
}

impl ChatQueue {
    pub(crate) fn result(&self, id: &str) -> Result<Value> {
        let entries = self.0.lock().map_err(unavailable)?;
        entries
            .iter()
            .find(|job| job.id == id)
            .map(|job| {
                job.result
                    .clone()
                    .unwrap_or_else(|| json!({"status":"running"}))
            })
            .ok_or_else(|| MpwError::InvalidInput("unknown chat request".into()))
    }

    fn start(self: &Arc<Self>, client: HttpApiLlmClient, request: LlmRequest) -> Result<Value> {
        let mut entries = self.0.lock().map_err(unavailable)?;
        if entries.iter().filter(|job| job.result.is_none()).count() >= MAX_RUNNING {
            return Err(MpwError::Unavailable("project chat is busy".into()));
        }
        if entries.len() == MAX_RECENT {
            let finished = entries
                .iter()
                .position(|job| job.result.is_some())
                .ok_or_else(|| MpwError::Unavailable("project chat is busy".into()))?;
            entries.remove(finished);
        }
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(unavailable)?;
        let id: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        entries.push_back(ChatJob {
            id: id.clone(),
            result: None,
        });
        let queue = Arc::clone(self);
        let key = id.clone();
        if let Err(error) = std::thread::Builder::new().spawn(move || {
            let result = match client.complete(&request) {
                Ok(response) => {
                    json!({"status":"done","text":response.text.chars().take(16_000).collect::<String>(),"model":response.model})
                }
                Err(error) => json!({"status":"failed","message":error.to_string()}),
            };
            if let Ok(mut entries) = queue.0.lock() {
                if let Some(job) = entries.iter_mut().find(|job| job.id == key) {
                    job.result = Some(result);
                }
            }
        }) {
            entries.pop_back();
            return Err(unavailable(error));
        }
        Ok(json!({"id":id}))
    }
}

impl Runtime {
    pub(crate) fn start_chat(&self, request: ChatRequest) -> Result<Value> {
        if request.prompt.trim().is_empty()
            || request.prompt.len() > 16 * 1024
            || request.model.trim().is_empty()
            || request.model.len() > 128
            || request
                .effort
                .as_deref()
                .is_some_and(|effort| !matches!(effort, "low" | "medium" | "high"))
        {
            return Err(MpwError::InvalidInput(
                "chat needs a prompt, a model and a supported effort".into(),
            ));
        }
        let mut index = SqliteStore::open_in_memory()?;
        index.rebuild(&self.project)?;
        if !index
            .projects()?
            .iter()
            .any(|project| project.id == request.project)
        {
            return Err(MpwError::InvalidInput("unknown project".into()));
        }
        let (_, dialect, variable) = request.provider.config();
        let key = std::env::var(variable).map_err(|_| {
            MpwError::Unavailable("chat provider is not configured on this daemon".into())
        })?;
        let client = HttpApiLlmClient::new(dialect, None, request.model, ApiKey::new(key)?)?
            .with_effort(request.effort);
        let prompt = LlmRequest::new(LlmRole::Chat,
            format!("You are a read-only conversational assistant for project {}. The operator supplies all conversation context. You have no access to the repository or task actions.", request.project),
            request.prompt);
        self.chat.start(client, prompt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    #[test]
    fn chat_job_runs_an_http_turn_with_the_selected_model_and_effort() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = BufReader::new(&stream);
            let mut size = 0;
            loop {
                let mut line = String::new();
                assert!(request.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; size];
            request.read_exact(&mut body).unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["model"], "fixture-model");
            assert_eq!(body["reasoning_effort"], "high");
            assert_eq!(body["messages"][1]["content"], "Tell me about the fixture.");
            let response = r#"{"model":"fixture-model","choices":[{"message":{"content":"Fixture answer."}}]}"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        });
        let client = HttpApiLlmClient::new(
            ApiDialect::OpenAiChat,
            Some(format!("http://{address}")),
            "fixture-model",
            ApiKey::new("fixture-key").unwrap(),
        )
        .unwrap()
        .with_effort(Some("high".into()));
        let queue = Arc::new(ChatQueue::default());
        let accepted = queue
            .start(
                client,
                LlmRequest::new(LlmRole::Chat, "Conversation", "Tell me about the fixture."),
            )
            .unwrap();
        let id = accepted["id"].as_str().unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let result = queue.result(id).unwrap();
            if result["status"] != "running" {
                assert_eq!(result["status"], "done", "{result}");
                assert_eq!(result["text"], "Fixture answer.");
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        server.join().unwrap();
    }
}
