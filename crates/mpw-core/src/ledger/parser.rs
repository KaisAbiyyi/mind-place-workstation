use super::{Provider, Tokens, Usage};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};

/// Accepts Claude transcripts and print-mode results, Codex JSONL, and agy JSON
/// usage when present. Never infers missing tokens from transcript text.
pub fn parse(provider: Provider, input: impl Read) -> Usage {
    let mut input = BufReader::new(input);
    let mut line = Vec::new();
    let mut multiline = Vec::new();
    let mut aggregate = Parser::default();
    loop {
        line.clear();
        // Keep draining oversize lines, with a bound on per-record storage.
        let Ok(size) = input
            .by_ref()
            .take(4 * 1024 * 1024 + 1)
            .read_until(b'\n', &mut line)
        else {
            break;
        };
        if size == 0 {
            break;
        }
        if size > 4 * 1024 * 1024 {
            while !line.ends_with(b"\n") {
                line.clear();
                if !input
                    .by_ref()
                    .take(8192)
                    .read_until(b'\n', &mut line)
                    .is_ok_and(|size| size > 0)
                {
                    break;
                }
            }
            multiline.clear();
            continue;
        }
        if multiline.is_empty()
            && provider == Provider::Claude
            && line
                .iter()
                .copied()
                .filter(|byte| !byte.is_ascii_whitespace())
                .eq(b"{".iter().copied())
        {
            multiline.extend_from_slice(&line);
            continue;
        }
        if !multiline.is_empty() {
            multiline.extend_from_slice(&line);
            if line.starts_with(b"}") {
                if let Ok(value) = serde_json::from_slice(&multiline) {
                    aggregate.add(provider, &value);
                }
                multiline.clear();
            } else if multiline.len() > 4 * 1024 * 1024 {
                multiline.clear();
            }
        } else if let Ok(value) = serde_json::from_slice(&line) {
            aggregate.add(provider, &value);
        }
    }
    aggregate.finish(provider)
}

#[derive(Default)]
struct Parser {
    result: Option<Usage>,
    stream: Usage,
    // Claude can repeat the cumulative usage for a message across streamed blocks.
    messages: BTreeMap<String, (Option<String>, Tokens)>,
}

fn model(root: &Value) -> Option<String> {
    root["model"].as_str().map(str::to_owned)
}

fn count(value: &Value, fields: &[&str]) -> Option<u64> {
    fields.iter().find_map(|field| value[field].as_u64())
}

fn tokens(value: &Value) -> Option<Tokens> {
    let input = count(
        value,
        &[
            "input_tokens",
            "inputTokens",
            "prompt_tokens",
            "promptTokenCount",
        ],
    );
    let cached = count(
        value,
        &[
            "cache_read_input_tokens",
            "cacheReadInputTokens",
            "cached_input_tokens",
            "cached_tokens",
            "cachedContentTokenCount",
        ],
    );
    let creation = count(
        value,
        &[
            "cache_creation_input_tokens",
            "cacheCreationInputTokens",
            "cache_write_input_tokens",
        ],
    );
    let output = count(
        value,
        &[
            "output_tokens",
            "outputTokens",
            "completion_tokens",
            "candidatesTokenCount",
        ],
    );
    (input.is_some() || cached.is_some() || creation.is_some() || output.is_some()).then_some(
        Tokens {
            input_tokens: input.unwrap_or_default(),
            cached_tokens: cached.unwrap_or_default(),
            cache_creation_tokens: creation.unwrap_or_default(),
            output_tokens: output.unwrap_or_default(),
        },
    )
}

fn combine(target: &mut Option<Tokens>, usage: Tokens) {
    target.get_or_insert_with(Tokens::default).add(usage);
}

impl Parser {
    fn add(&mut self, provider: Provider, root: &Value) {
        let event = root["type"].as_str().unwrap_or_default();
        if let Some(model) = model(root) {
            self.stream.model = Some(model);
        }
        match provider {
            Provider::Claude if event == "result" || root.get("num_turns").is_some() => {
                let by_model: BTreeMap<_, _> = root["modelUsage"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(name, usage)| tokens(usage).map(|tokens| (name.clone(), tokens)))
                    .collect();
                let name = model(root)
                    .or_else(|| {
                        (by_model.len() == 1)
                            .then(|| by_model.keys().next().cloned())
                            .flatten()
                    })
                    .or_else(|| self.stream.model.clone());
                // In Claude Code print-mode results, `modelUsage` carries the cumulative
                // session totals across all turns and subagents (matching `total_cost_usd`),
                // while `usage` can cover only the final result turn (for example after a
                // background `task-notification` follow-up with `result_index > 0`).
                let mut total = None;
                for usage in by_model.values() {
                    combine(&mut total, *usage);
                }
                if total.is_none() {
                    total = tokens(&root["usage"]);
                }
                self.result = Some(Usage {
                    tokens: total,
                    turns: root["num_turns"].as_u64().unwrap_or(self.stream.turns),
                    model: name,
                    by_model,
                    reported_cost_usd: root["total_cost_usd"].as_f64(),
                    duration_ms: root["duration_ms"].as_u64(),
                });
            }
            Provider::Claude if event == "assistant" => {
                let message = &root["message"];
                if let Some(name) = model(message) {
                    self.stream.model = Some(name);
                }
                if let Some(usage) = tokens(&message["usage"]) {
                    if let Some(id) = message["id"].as_str() {
                        let (name, current) = self.messages.entry(id.into()).or_default();
                        *name = model(message).or(name.take());
                        current.input_tokens = current.input_tokens.max(usage.input_tokens);
                        current.cached_tokens = current.cached_tokens.max(usage.cached_tokens);
                        current.cache_creation_tokens = current
                            .cache_creation_tokens
                            .max(usage.cache_creation_tokens);
                        current.output_tokens = current.output_tokens.max(usage.output_tokens);
                    } else {
                        self.add_claude(model(message), usage);
                    }
                }
            }
            Provider::Claude if event == "user" && root["isSynthetic"] != true => {
                let content = &root["message"]["content"];
                if content.is_string()
                    || content.as_array().is_some_and(|items| {
                        items.iter().any(|item| item["type"] == "text")
                            && !items.iter().any(|item| item["type"] == "tool_result")
                    })
                {
                    self.stream.turns = self.stream.turns.saturating_add(1);
                }
            }
            Provider::Codex if event == "turn.completed" => {
                self.stream.turns = self.stream.turns.saturating_add(1);
                if let Some(usage) = tokens(&root["usage"]) {
                    combine(&mut self.stream.tokens, usage);
                }
            }
            Provider::Agy => {
                let usage = tokens(&root["usage"])
                    .or_else(|| tokens(&root["usageMetadata"]))
                    .or_else(|| tokens(root));
                if let Some(usage) = usage {
                    self.stream.tokens = Some(usage);
                }
                if let Some(turns) = count(root, &["num_turns", "turns"]) {
                    self.stream.turns = turns;
                }
            }
            _ => {}
        }
    }

    fn add_claude(&mut self, model: Option<String>, usage: Tokens) {
        combine(&mut self.stream.tokens, usage);
        self.stream
            .by_model
            .entry(model.unwrap_or_else(|| "*".into()))
            .or_default()
            .add(usage);
    }

    fn finish(mut self, provider: Provider) -> Usage {
        if provider == Provider::Claude {
            for (_, (model, usage)) in std::mem::take(&mut self.messages) {
                self.add_claude(model, usage);
            }
            if let Some(mut result) = self.result.take() {
                if result.tokens.is_none() {
                    result.tokens = self.stream.tokens;
                }
                if result.by_model.is_empty() && result.tokens == self.stream.tokens {
                    result.by_model = self.stream.by_model;
                }
                return result;
            }
        }
        self.stream
    }
}
