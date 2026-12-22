use mpw_core::ledger::{calculate_pace, parse, Config, Entry, Provider, Quota, Store, Tokens};

#[test]
fn claude_transcript_counts_message_usage_once_and_excludes_tool_results_from_turns() {
    let input = br#"
{"type":"user","message":{"content":"First request"}}
{"type":"assistant","message":{"id":"msg_1","model":"claude-sonnet","usage":{"input_tokens":12,"cache_read_input_tokens":50,"cache_creation_input_tokens":7,"output_tokens":2}}}
{"type":"assistant","message":{"id":"msg_1","usage":{"output_tokens":9}}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"tool output"}]}}
{"type":"user","isSynthetic":true,"message":{"content":"internal prompt"}}
{"type":"user","message":{"content":[{"type":"text","text":"Next request"}]}}
{"type":"assistant","message":{"id":"msg_2","model":"claude-haiku","usage":{"input_tokens":5,"cache_read_input_tokens":20,"cache_creation_input_tokens":0,"output_tokens":4}}}
"#;
    let usage = parse(Provider::Claude, &input[..]);
    assert_eq!(usage.turns, 2);
    assert_eq!(
        usage.tokens,
        Some(Tokens {
            input_tokens: 17,
            cached_tokens: 70,
            cache_creation_tokens: 7,
            output_tokens: 13,
        })
    );
    assert_eq!(usage.by_model["claude-sonnet"].output_tokens, 9);
    assert_eq!(usage.by_model["claude-haiku"].cached_tokens, 20);
}

#[test]
fn claude_print_result_keeps_totals_and_rate_metadata() {
    let json = br#"{
  "type": "result",
  "num_turns": 4,
  "duration_ms": 2900,
  "total_cost_usd": 0.0123,
  "usage": {"input_tokens": 42, "cache_read_input_tokens": 58, "cache_creation_input_tokens": 14, "output_tokens": 22},
  "modelUsage": {"claude-sonnet":{"inputTokens":42,"cacheReadInputTokens":58,"cacheCreationInputTokens":14,"outputTokens":22}}
}"#;
    let usage = parse(Provider::Claude, &json[..]);
    assert_eq!(usage.turns, 4);
    assert_eq!(usage.model.as_deref(), Some("claude-sonnet"));
    assert_eq!(usage.duration_ms, Some(2900));
    assert_eq!(usage.reported_cost_usd, Some(0.0123));
    assert_eq!(
        usage.tokens,
        Some(Tokens {
            input_tokens: 42,
            cached_tokens: 58,
            cache_creation_tokens: 14,
            output_tokens: 22,
        })
    );
    assert_eq!(usage.tokens, Some(usage.by_model["claude-sonnet"]));

    let stream = [
        br#"{"type":"assistant","message":{"id":"msg_1","usage":{"input_tokens":42}}}"#.as_slice(),
        b"\n",
        br#"{"type":"result","num_turns":4,"usage":{"input_tokens":42,"output_tokens":22}}"#,
    ]
    .concat();
    assert_eq!(
        parse(Provider::Claude, &stream[..])
            .tokens
            .unwrap()
            .input_tokens,
        42
    );
}

#[test]
fn claude_print_result_prefers_cumulative_model_usage_over_final_turn_usage() {
    // When a background subagent triggers a follow-up result (`result_index: 1`),
    // Claude Code's `usage` holds only that single turn while `modelUsage` holds
    // the cumulative session totals across every model and subagent.
    let json = br#"{
  "type": "result",
  "result_index": 1,
  "num_turns": 1,
  "duration_ms": 2273,
  "total_cost_usd": 1.6878,
  "usage": {"input_tokens": 4, "cache_read_input_tokens": 82371, "cache_creation_input_tokens": 1470, "output_tokens": 261},
  "modelUsage": {
    "claude-haiku-5-5": {"inputTokens": 1987, "cacheReadInputTokens": 18385891, "cacheCreationInputTokens": 495101, "outputTokens": 247020},
    "claude-sonnet-5-5": {"inputTokens": 100, "cacheReadInputTokens": 200, "cacheCreationInputTokens": 50, "outputTokens": 25}
  }
}"#;
    let usage = parse(Provider::Claude, &json[..]);
    assert_eq!(
        usage.tokens,
        Some(Tokens {
            input_tokens: 2087,
            cached_tokens: 18_386_091,
            cache_creation_tokens: 495_151,
            output_tokens: 247_045,
        })
    );
    assert_eq!(usage.by_model.len(), 2);
}

#[test]
fn codex_and_agy_usage_distinguish_missing_counters_from_zero() {
    let codex = br#"
{"type":"thread.started","thread_id":"thread"}
{"type":"turn.started"}
{"type":"turn.completed","usage":{"input_tokens":91,"cached_input_tokens":72,"output_tokens":11}}
{"type":"turn.started"}
{"type":"turn.completed","usage":{"input_tokens":123,"cached_input_tokens":100,"output_tokens":22}}
"#;
    let usage = parse(Provider::Codex, &codex[..]);
    assert_eq!(usage.turns, 2);
    assert_eq!(
        usage.tokens,
        Some(Tokens {
            input_tokens: 214,
            cached_tokens: 172,
            cache_creation_tokens: 0,
            output_tokens: 33,
        })
    );
    let agy = br#"{"model":"gemini","usageMetadata":{"promptTokenCount":8,"cachedContentTokenCount":0,"candidatesTokenCount":5},"turns":1}"#;
    let usage = parse(Provider::Agy, &agy[..]);
    assert_eq!(usage.turns, 1);
    assert_eq!(usage.model.as_deref(), Some("gemini"));
    assert_eq!(
        usage.tokens,
        Some(Tokens {
            input_tokens: 8,
            output_tokens: 5,
            ..Tokens::default()
        })
    );
    let missing = parse(Provider::Agy, b"ordinary unstructured output".as_slice());
    assert_eq!(missing.tokens, None);
    assert_eq!(
        serde_json::to_value(missing).unwrap()["missing_usage"],
        true
    );
    assert_eq!(serde_json::to_value(usage).unwrap()["missing_usage"], false);
}

#[test]
fn uses_fractional_days_and_preserves_overrides_and_manual_corrections() {
    const DAY: i64 = 86_400_000;
    const NOW: i64 = DAY * 5;
    let quota = Quota {
        remaining_weekly_budget: 20.0,
        reset_at_ms: NOW + DAY / 2 + DAY,
        daily_burn: None,
    };
    let safe = 20.0 / 1.5;
    for (burn, expected) in [
        (0.0, "green"),
        (safe * 0.8, "yellow"),
        (safe, "yellow"),
        (14.0, "red"),
    ] {
        let pace = calculate_pace("account", &quota, burn, NOW, None);
        assert_eq!(pace.level, expected);
        assert_eq!(pace.days_until_reset, 1.5);
        assert_eq!(pace.safe_daily_pace, Some(safe));
    }
    let expired = calculate_pace("account", &quota, 2.0, quota.reset_at_ms, None);
    assert_eq!(expired.level, "reset_due");
    assert_eq!(expired.safe_daily_pace, None);

    let temp = tempfile::tempdir().unwrap();
    let db = Store::open_project(temp.path()).unwrap();
    let mut config = Config::default();
    config.quotas.insert("account".into(), quota);
    let mut entry = Entry {
        dispatch_id: "dsp-first".into(),
        task_id: "project/task".into(),
        provider: Provider::Codex,
        source: "account".into(),
        role: "implementor".into(),
        started_at_ms: NOW - 2,
        finished_at_ms: NOW - 1,
        duration_ms: 1,
        context_hash: None,
        usage: Default::default(),
        estimated_cost_usd: Some(14.0),
        review: Default::default(),
        mode: None,
        place: None,
        profile: None,
    };
    db.ingest(&entry, false).unwrap();
    let pace = db.pace(&config, NOW).unwrap().pop().unwrap();
    assert_eq!(pace.daily_burn, 14.0);
    assert_eq!(pace.level, "red");
    let id = db
        .record_override(&pace, "owner", "scheduled verification", NOW)
        .unwrap();
    entry.review.first_pass_ci = Some(true);
    db.ingest(&entry, true).unwrap();
    entry.review.first_pass_ci = None;
    db.ingest(&entry, false).unwrap();
    drop(db);

    let reopened = Store::open_project(temp.path()).unwrap();
    let pace = reopened.pace(&config, NOW).unwrap().pop().unwrap();
    assert_eq!(pace.last_override_at_ms, Some(NOW));
    assert_eq!(
        reopened
            .show(&entry.dispatch_id)
            .unwrap()
            .unwrap()
            .review
            .first_pass_ci,
        Some(true)
    );
    assert_eq!(reopened.stats(Some("account")).unwrap().dispatches, 1);
    let raw =
        rusqlite::Connection::open(temp.path().join(".mindplace/runtime/ledger.sqlite3")).unwrap();
    let audit: (String, String, String) = raw
        .query_row(
            "SELECT actor, reason, snapshot FROM pace_overrides WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(audit.0, "owner");
    assert_eq!(audit.1, "scheduled verification");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&audit.2).unwrap()["level"],
        "red"
    );
}

#[test]
fn prices_uncached_input_according_to_each_providers_counters() {
    let rate = r#"{"*":{"input_per_million":2,"cache_read_per_million":1,"cache_creation_per_million":3,"output_per_million":4}}"#;
    let config: Config = serde_json::from_str(&format!(
        r#"{{"rates":{{"codex":{rate},"claude":{rate}}}}}"#
    ))
    .unwrap();
    let usage = mpw_core::ledger::Usage {
        tokens: Some(Tokens {
            input_tokens: 20,
            cached_tokens: 10,
            cache_creation_tokens: 4,
            output_tokens: 6,
        }),
        ..Default::default()
    };
    assert_eq!(
        config.cost(Provider::Codex, &usage),
        Some(66.0 / 1_000_000.0)
    );
    assert_eq!(
        config.cost(Provider::Claude, &usage),
        Some(86.0 / 1_000_000.0)
    );
}
