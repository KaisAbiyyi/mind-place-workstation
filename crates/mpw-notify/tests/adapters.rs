//! The ntfy and Telegram adapters against a local recording server.

mod common;

use common::{start, Reply};
use mpw_core::notify::{Detail, EventKind, Notification};
use mpw_core::{MpwError, Notifier};
use mpw_notify::{Ntfy, Secret, Telegram};

const TOPIC: &str = "mpw-private-topic-9f3a";
const TOKEN: &str = "ntfy-token-abcdef";
const BOT: &str = "123456789:AAEhBP0av28Z-7mLQ_k3XyZtUvWq0123456";

fn note(kind: EventKind, detail: Detail) -> Notification {
    Notification::new(kind, detail, "demo/task/wp11").unwrap()
}

fn ntfy(url: &str) -> Ntfy {
    Ntfy::new(url, TOPIC, Some(Secret::new(TOKEN))).unwrap()
}

fn telegram(url: &str) -> Telegram {
    Telegram::new(url, Secret::new(BOT), "-1001234567890").unwrap()
}

#[test]
fn ntfy_sends_the_title_the_task_and_one_phrase_and_nothing_else() {
    let server = start(Reply::ok("{}"));
    ntfy(&server.url())
        .notify(&note(EventKind::ReviewFailed, Detail::ChangesRequested))
        .unwrap();

    let seen = server.requests();
    assert_eq!(seen.len(), 1);
    let request = &seen[0];
    assert_eq!(
        (request.method.as_str(), request.path.as_str()),
        ("POST", &*format!("/{TOPIC}"))
    );
    assert_eq!(request.body, "demo/task/wp11 needs changes");
    assert_eq!(request.header("title"), Some("Review failed"));
    assert_eq!(request.header("priority"), Some("4"));
    assert_eq!(request.header("tags"), Some("x"));
    assert_eq!(
        request.header("authorization"),
        Some(&*format!("Bearer {TOKEN}"))
    );
    assert!(request
        .header("content-type")
        .unwrap()
        .starts_with("text/plain"));
}

#[test]
fn ntfy_without_a_token_sends_no_authorization() {
    let server = start(Reply::ok("{}"));
    Ntfy::new(&server.url(), TOPIC, None)
        .unwrap()
        .notify(&note(EventKind::Done, Detail::Done))
        .unwrap();
    assert_eq!(server.requests()[0].header("authorization"), None);
}

#[test]
fn telegram_posts_json_to_the_bot_api_and_keeps_the_token_in_the_path_only() {
    let server = start(Reply::ok(r#"{"ok":true,"result":{}}"#));
    telegram(&server.url())
        .notify(&note(EventKind::NeedsYou, Detail::Question))
        .unwrap();

    let request = &server.requests()[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, format!("/bot{BOT}/sendMessage"));
    let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body["chat_id"], "-1001234567890");
    assert_eq!(body["text"], "Needs you\ndemo/task/wp11 has a question");
    assert_eq!(body["disable_web_page_preview"], true);
    assert_eq!(body["disable_notification"], false, "a question rings");
    assert!(!request.body.contains(BOT));
    assert!(request
        .header("content-type")
        .unwrap()
        .starts_with("application/json"));

    // A completed task is quiet.
    telegram(&server.url())
        .notify(&note(EventKind::Done, Detail::Done))
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&server.requests()[1].body).unwrap();
    assert_eq!(body["disable_notification"], true);
}

#[test]
fn every_event_kind_has_its_own_title_priority_and_tag() {
    let server = start(Reply::ok("{}"));
    let adapter = ntfy(&server.url());
    for kind in EventKind::ALL {
        adapter.notify(&note(kind, Detail::Done)).unwrap();
    }
    let seen = server.requests();
    let titles: std::collections::BTreeSet<_> = seen
        .iter()
        .map(|r| r.header("title").unwrap().to_owned())
        .collect();
    assert_eq!(titles.len(), EventKind::ALL.len());
    assert!(seen
        .iter()
        .all(|r| r.header("tags").is_some() && r.header("priority").is_some()));
}

#[test]
fn a_rate_limit_or_server_error_can_be_retried_and_other_errors_cannot() {
    let server = start(Reply::status(503, "down"));
    let adapter = ntfy(&server.url());
    let message = note(EventKind::Done, Detail::Done);
    assert!(matches!(
        adapter.notify(&message),
        Err(MpwError::Unavailable(_))
    ));
    server.script(vec![Reply::status(429, "slow down")]);
    assert!(matches!(
        adapter.notify(&message),
        Err(MpwError::Unavailable(_))
    ));
    for status in [400, 401, 403, 404] {
        server.script(vec![Reply::status(status, "no")]);
        assert!(
            matches!(
                adapter.notify(&message),
                Err(MpwError::ContractViolation(_))
            ),
            "{status}"
        );
    }
}

#[test]
fn telegram_refusals_are_read_from_its_answer_and_scrubbed() {
    let server = start(Reply::status(
        401,
        &format!(r#"{{"ok":false,"error_code":401,"description":"Unauthorized {BOT}"}}"#),
    ));
    let error = telegram(&server.url())
        .notify(&note(EventKind::Done, Detail::Done))
        .unwrap_err();
    assert!(matches!(error, MpwError::ContractViolation(_)));
    let text = error.to_string();
    assert!(
        text.contains("Unauthorized") && !text.contains(BOT),
        "{text}"
    );

    // A 200 that is not `ok: true` is still a failure.
    server.script(vec![Reply::ok(
        r#"{"ok":false,"description":"chat not found"}"#,
    )]);
    assert!(telegram(&server.url())
        .notify(&note(EventKind::Done, Detail::Done))
        .is_err());
}

#[test]
fn a_redirect_is_not_followed_so_secrets_never_move_to_another_host() {
    let elsewhere = start(Reply::ok("{}"));
    let server = start(Reply {
        status: 302,
        body: String::new(),
        headers: vec![("Location".into(), format!("{}/stolen", elsewhere.url()))],
    });
    let error = ntfy(&server.url())
        .notify(&note(EventKind::Done, Detail::Done))
        .unwrap_err();
    assert!(error.to_string().contains("302"), "{error}");
    assert!(
        elsewhere.requests().is_empty(),
        "the redirect target was never contacted"
    );
}

#[test]
fn network_errors_never_show_the_topic_or_a_token() {
    // A port nobody listens on.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let url = format!("http://127.0.0.1:{closed}");
    for error in [
        ntfy(&url)
            .notify(&note(EventKind::Done, Detail::Done))
            .unwrap_err(),
        telegram(&url)
            .notify(&note(EventKind::Done, Detail::Done))
            .unwrap_err(),
    ] {
        assert!(matches!(error, MpwError::Unavailable(_)), "{error:?}");
        let text = format!("{error} {error:?}");
        for secret in [TOPIC, TOKEN, BOT] {
            assert!(!text.contains(secret), "{text}");
        }
    }
}

#[test]
fn settings_are_validated_and_secrets_do_not_print() {
    for server in [
        "http://ntfy.example.com",
        "ftp://x",
        "https://user:pw@ntfy.sh",
    ] {
        assert!(Ntfy::new(server, TOPIC, None).is_err(), "{server}");
    }
    assert!(Ntfy::new("https://ntfy.sh", "not a topic", None).is_err());
    assert!(Ntfy::new("https://ntfy.sh", "a/b", None).is_err());
    assert!(Telegram::new("https://api.telegram.org", Secret::new("nope"), "1").is_err());
    assert!(Telegram::new("https://api.telegram.org", Secret::new(BOT), "not a chat").is_err());
    let adapter = ntfy("http://127.0.0.1:1");
    let text = format!("{adapter:?} {:?}", Secret::new(TOKEN));
    assert!(!text.contains(TOPIC) && !text.contains(TOKEN), "{text}");
}
