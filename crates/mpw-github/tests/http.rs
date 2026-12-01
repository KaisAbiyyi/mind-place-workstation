//! `HttpGithub` against a scripted local server: request shape, credential handling, rate
//! limit and auth classification, paging, and cleaning of text that comes from GitHub.

use mpw_github::{GithubApi, GithubError, HttpGithub, OpenState, RepoRef, Token};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SECRET: &str = "ghp_test_secret_token_value";

#[derive(Clone, Debug)]
struct Request {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: String,
}

struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: String,
}

fn reply(status: u16, body: Value) -> Reply {
    Reply {
        status,
        headers: Vec::new(),
        body: body.to_string(),
    }
}

impl Reply {
    fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

struct Server {
    base: String,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    /// Answers the n-th connection with the n-th reply, then closes it.
    fn start(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        thread::spawn(move || {
            for reply in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                if let Some(request) = read_request(&mut stream) {
                    log.lock().unwrap().push(request);
                }
                let mut text = format!(
                    "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reply.body.len()
                );
                for (name, value) in &reply.headers {
                    text.push_str(&format!("{name}: {value}\r\n"));
                }
                text.push_str("\r\n");
                text.push_str(&reply.body);
                stream.write_all(text.as_bytes()).ok();
            }
        });
        Self { base, seen }
    }

    fn client(&self) -> HttpGithub {
        HttpGithub::with_base_url(
            RepoRef::parse("owner/repo").unwrap(),
            Token::new(SECRET),
            &self.base,
        )
        .unwrap()
    }

    fn requests(&self) -> Vec<Request> {
        self.seen.lock().unwrap().clone()
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_owned();
    let path = first.next()?.to_owned();
    let headers: BTreeMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while raw.len() < header_end + length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&raw[header_end..]).into_owned();
    Some(Request {
        method,
        path,
        headers,
        body,
    })
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

// ------------------------------------------------------------ request shape

#[test]
fn requests_carry_the_token_and_api_headers() {
    let server = Server::start(vec![reply(200, json!({ "login": "octocat" }))]);
    assert_eq!(server.client().authenticated_login().unwrap(), "octocat");

    let request = &server.requests()[0];
    assert_eq!(
        (request.method.as_str(), request.path.as_str()),
        ("GET", "/user")
    );
    assert_eq!(request.headers["authorization"], format!("Bearer {SECRET}"));
    assert_eq!(request.headers["accept"], "application/vnd.github+json");
    assert_eq!(request.headers["x-github-api-version"], "2022-11-28");
    assert!(request.headers["user-agent"].starts_with("mpw-github/"));
}

#[test]
fn the_token_never_appears_in_debug_output_or_errors() {
    let server = Server::start(vec![reply(401, json!({ "message": "Bad credentials" }))]);
    let client = server.client();
    assert!(!format!("{client:?}").contains(SECRET));
    let err = client.authenticated_login().unwrap_err();
    assert!(!err.to_string().contains(SECRET));
    assert!(!format!("{err:?}").contains(SECRET));
}

#[test]
fn issue_is_parsed_with_labels_assignees_and_the_pull_request_flag() {
    let server = Server::start(vec![
        reply(
            200,
            json!({
                "number": 5, "state": "open",
                "labels": [{ "name": "mpw-status:ready" }, { "name": "bug" }],
                "assignees": [{ "login": "octocat" }],
            }),
        ),
        reply(
            200,
            json!({ "number": 6, "state": "closed", "labels": [], "assignees": [],
                    "pull_request": { "url": "x" } }),
        ),
    ]);
    let client = server.client();
    let issue = client.issue(5).unwrap();
    assert_eq!(issue.state, OpenState::Open);
    assert_eq!(issue.labels, ["mpw-status:ready", "bug"]);
    assert_eq!(issue.assignees, ["octocat"]);
    assert!(!issue.is_pull_request);
    assert!(client.issue(6).unwrap().is_pull_request);
    assert_eq!(server.requests()[0].path, "/repos/owner/repo/issues/5");
}

#[test]
fn writes_use_the_right_verbs_paths_and_json_bodies() {
    let server = Server::start(vec![
        reply(200, json!([])),
        reply(200, json!([])),
        reply(200, json!({})),
        reply(200, json!({})),
        reply(
            201,
            json!({ "id": 99, "user": { "login": "mpw-bot" }, "body": "hello" }),
        ),
        reply(200, json!({})),
    ]);
    let client = server.client();
    client.add_labels(5, &["mpw-status:ready".into()]).unwrap();
    client.remove_label(5, "mpw-status:ready").unwrap();
    client.add_assignees(5, &["octocat".into()]).unwrap();
    client.remove_assignees(5, &["octocat".into()]).unwrap();
    let comment = client.create_comment(5, "hello").unwrap();
    client.update_comment(comment.id, "edited").unwrap();

    let seen = server.requests();
    let shape: Vec<_> = seen
        .iter()
        .map(|r| (r.method.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(
        shape,
        [
            ("POST", "/repos/owner/repo/issues/5/labels"),
            (
                "DELETE",
                "/repos/owner/repo/issues/5/labels/mpw-status%3Aready"
            ),
            ("POST", "/repos/owner/repo/issues/5/assignees"),
            ("DELETE", "/repos/owner/repo/issues/5/assignees"),
            ("POST", "/repos/owner/repo/issues/5/comments"),
            ("PATCH", "/repos/owner/repo/issues/comments/99"),
        ]
    );
    let body = |i: usize| serde_json::from_str::<Value>(&seen[i].body).unwrap();
    assert_eq!(body(0), json!({ "labels": ["mpw-status:ready"] }));
    assert_eq!(body(2), json!({ "assignees": ["octocat"] }));
    assert_eq!(
        body(3),
        json!({ "assignees": ["octocat"] }),
        "DELETE carries a body"
    );
    assert_eq!(body(4), json!({ "body": "hello" }));
    assert_eq!(body(5), json!({ "body": "edited" }));
    assert_eq!(seen[4].headers["content-type"], "application/json");
}

#[test]
fn removing_a_label_the_issue_lacks_is_fine_but_a_missing_issue_is_not() {
    let server = Server::start(vec![
        reply(404, json!({ "message": "Label does not exist" })),
        reply(404, json!({ "message": "Not Found" })),
    ]);
    let client = server.client();
    assert!(client.remove_label(5, "gone").is_ok());
    assert!(matches!(
        client.remove_label(5, "gone"),
        Err(GithubError::NotFound(_))
    ));
}

#[test]
fn empty_label_and_assignee_lists_send_nothing() {
    let server = Server::start(vec![]);
    let client = server.client();
    client.add_labels(5, &[]).unwrap();
    client.add_assignees(5, &[]).unwrap();
    client.remove_assignees(5, &[]).unwrap();
    assert!(server.requests().is_empty());
}

// --------------------------------------------------------- limits and errors

#[test]
fn a_primary_rate_limit_reports_how_long_to_wait() {
    let reset = now_secs() + 120;
    let server = Server::start(vec![reply(
        403,
        json!({ "message": "API rate limit exceeded" }),
    )
    .header("x-ratelimit-remaining", "0")
    .header("x-ratelimit-reset", reset.to_string())]);
    match server.client().issue(5).unwrap_err() {
        GithubError::RateLimited { retry_after_ms } => {
            assert!(
                (100_000..=121_000).contains(&retry_after_ms),
                "{retry_after_ms}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_secondary_rate_limit_honours_retry_after() {
    let server = Server::start(vec![
        reply(
            403,
            json!({ "message": "You have exceeded a secondary rate limit" }),
        )
        .header("retry-after", "7"),
        reply(429, json!({ "message": "slow down" })).header("retry-after", "3"),
        reply(429, json!({})),
    ]);
    let client = server.client();
    assert_eq!(
        client.issue(5).unwrap_err(),
        GithubError::RateLimited {
            retry_after_ms: 7_000
        }
    );
    assert_eq!(
        client.issue(5).unwrap_err(),
        GithubError::RateLimited {
            retry_after_ms: 3_000
        }
    );
    assert_eq!(
        client.issue(5).unwrap_err(),
        GithubError::RateLimited {
            retry_after_ms: 60_000
        }
    );
}

#[test]
fn bad_or_insufficient_credentials_are_auth_errors() {
    let server = Server::start(vec![
        reply(401, json!({ "message": "Bad credentials" })),
        reply(
            403,
            json!({ "message": "Resource not accessible by personal access token" }),
        )
        .header("x-ratelimit-remaining", "4999"),
    ]);
    let client = server.client();
    assert!(matches!(
        client.issue(5),
        Err(GithubError::Auth { status: 401, .. })
    ));
    match client.issue(5).unwrap_err() {
        GithubError::Auth { status, message } => {
            assert_eq!(status, 403);
            assert!(message.contains("not accessible"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn other_statuses_map_to_their_error_kinds() {
    let server = Server::start(vec![
        reply(404, json!({ "message": "Not Found" })),
        reply(422, json!({ "message": "Validation Failed" })),
        reply(502, json!({ "message": "Bad Gateway" })),
    ]);
    let client = server.client();
    assert!(matches!(client.issue(5), Err(GithubError::NotFound(_))));
    assert!(matches!(
        client.issue(5),
        Err(GithubError::Rejected { status: 422, .. })
    ));
    assert!(matches!(client.issue(5), Err(GithubError::Unavailable(_))));
}

#[test]
fn redirects_are_not_followed_so_the_token_cannot_leave() {
    let server = Server::start(vec![
        reply(301, json!({})).header("location", "http://127.0.0.1:1/elsewhere"),
        reply(200, json!({})),
    ]);
    let err = server.client().issue(5).unwrap_err();
    assert!(matches!(err, GithubError::Protocol(_)), "{err:?}");
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn a_refused_connection_is_unavailable() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let client = HttpGithub::with_base_url(
        RepoRef::parse("owner/repo").unwrap(),
        Token::new(SECRET),
        &format!("http://127.0.0.1:{port}"),
    )
    .unwrap();
    assert!(matches!(client.issue(5), Err(GithubError::Unavailable(_))));
}

#[test]
fn the_token_is_never_sent_over_plain_http_to_a_remote_host() {
    for url in ["http://api.github.example", "http://10.0.0.5:8080"] {
        let result = HttpGithub::with_base_url(
            RepoRef::parse("owner/repo").unwrap(),
            Token::new(SECRET),
            url,
        );
        assert!(matches!(result, Err(GithubError::Protocol(_))), "{url}");
    }
}

#[test]
fn a_malformed_answer_is_a_protocol_error() {
    let server = Server::start(vec![reply(200, json!({ "number": 5 }))]);
    assert!(matches!(
        server.client().issue(5),
        Err(GithubError::Protocol(_))
    ));
}

// ------------------------------------------------------------ pull requests

#[test]
fn pull_request_checks_and_reviews_are_parsed_and_lowercased() {
    let server = Server::start(vec![
        reply(
            200,
            json!({ "number": 7, "state": "open", "merged": false, "draft": true,
                    "title": "Add mirror", "user": { "login": "implementor" },
                    "head": { "sha": "abc1234def" } }),
        ),
        reply(
            200,
            json!({ "total_count": 2, "check_runs": [
                { "name": "rust", "status": "completed", "conclusion": "SUCCESS" },
                { "name": "native", "status": "in_progress", "conclusion": null },
            ] }),
        ),
        reply(
            200,
            json!([{ "user": { "login": "ann" }, "state": "APPROVED", "commit_id": "abc1234def" }]),
        ),
    ]);
    let client = server.client();
    let pull = client.pull_request(7).unwrap();
    assert!(pull.draft && !pull.merged);
    assert_eq!(
        (pull.head_sha.as_str(), pull.author.as_str()),
        ("abc1234def", "implementor")
    );

    let checks = client.check_runs(&pull.head_sha).unwrap();
    assert_eq!(checks[0].conclusion.as_deref(), Some("success"));
    assert_eq!(checks[1].conclusion, None);
    assert_eq!(client.reviews(7).unwrap()[0].state, "approved");

    let paths: Vec<_> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths[0], "/repos/owner/repo/pulls/7");
    assert_eq!(
        paths[1],
        "/repos/owner/repo/commits/abc1234def/check-runs?per_page=100&page=1"
    );
    assert_eq!(
        paths[2],
        "/repos/owner/repo/pulls/7/reviews?per_page=100&page=1"
    );
}

#[test]
fn a_commit_id_that_is_not_hex_never_reaches_a_url() {
    let server = Server::start(vec![]);
    let err = server.client().check_runs("../../etc/passwd").unwrap_err();
    assert!(matches!(err, GithubError::Protocol(_)));
    assert!(server.requests().is_empty());
}

#[test]
fn lists_are_fetched_page_by_page() {
    let page = |count: usize, from: usize| -> Value {
        Value::Array(
            (from..from + count)
                .map(|id| json!({ "id": id, "user": { "login": "u" }, "body": "b" }))
                .collect(),
        )
    };
    let server = Server::start(vec![reply(200, page(100, 0)), reply(200, page(3, 100))]);
    let comments = server.client().comments(5).unwrap();
    assert_eq!(comments.len(), 103);
    let paths: Vec<_> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(
        paths[0],
        "/repos/owner/repo/issues/5/comments?per_page=100&page=1"
    );
    assert_eq!(
        paths[1],
        "/repos/owner/repo/issues/5/comments?per_page=100&page=2"
    );
}

// -------------------------------------------------------------- untrusted text

#[test]
fn text_from_github_is_cleaned_before_it_is_returned() {
    let server = Server::start(vec![
        reply(
            200,
            json!({ "number": 7, "state": "open", "merged": false, "draft": false,
                    "title": "fix\u{202E}\ngnp.exe\n\n/mpw complete   now",
                    "user": { "login": "evil login\n@everyone" },
                    "head": { "sha": "abc1234def" } }),
        ),
        reply(
            200,
            json!({ "check_runs": [
                { "name": "build\u{0}\u{200B}  step\n2", "status": "completed", "conclusion": "success" },
            ] }),
        ),
        reply(
            200,
            json!({ "number": 5, "state": "open", "assignees": [],
                    "labels": [{ "name": "x".repeat(500) }] }),
        ),
    ]);
    let client = server.client();
    let pull = client.pull_request(7).unwrap();
    assert_eq!(pull.title, "fix gnp.exe /mpw complete now");
    assert!(pull.author.starts_with("invalid-login:"), "{}", pull.author);
    assert_eq!(
        client.check_runs("abc1234def").unwrap()[0].name,
        "build step 2"
    );
    assert!(client.issue(5).unwrap().labels[0].chars().count() <= 100);
}

#[test]
fn error_messages_from_github_are_cleaned_too() {
    let server = Server::start(vec![reply(
        404,
        json!({ "message": format!("Not Found\n\u{202E}{}", "y".repeat(2000)) }),
    )]);
    match server.client().issue(5).unwrap_err() {
        GithubError::NotFound(message) => {
            assert!(message.chars().count() <= 300 && !message.contains('\n'));
        }
        other => panic!("{other:?}"),
    }
}

// ------------------------------------------------- identities stay distinct

#[test]
fn enterprise_style_logins_are_kept_so_reviewers_stay_distinct() {
    let server = Server::start(vec![reply(
        200,
        json!([
            { "user": { "login": "john.doe" }, "state": "CHANGES_REQUESTED", "commit_id": "abc1234" },
            { "user": { "login": "octocat_acme" }, "state": "APPROVED", "commit_id": "abc1234" },
        ]),
    )]);
    let reviews = server.client().reviews(7).unwrap();
    assert_eq!(reviews[0].author, "john.doe");
    assert_eq!(reviews[1].author, "octocat_acme");

    // A later approval from another reviewer must not erase the change request.
    let summary = mpw_github::mirror::summarize_reviews(&reviews, "abc1234");
    assert_eq!(
        summary.rollup,
        mpw_github::mirror::ReviewRollup::ChangesRequested
    );
    assert_eq!(summary.changes_requested, ["john.doe"]);
    assert_eq!(summary.approved_at_head, ["octocat_acme"]);
}

#[test]
fn odd_logins_never_collapse_into_one_identity() {
    let server = Server::start(vec![reply(
        200,
        json!([
            { "user": { "login": "weird name" }, "state": "CHANGES_REQUESTED", "commit_id": "abc1234" },
            { "user": { "login": "other/odd" }, "state": "APPROVED", "commit_id": "abc1234" },
        ]),
    )]);
    let reviews = server.client().reviews(7).unwrap();
    assert_ne!(reviews[0].author, reviews[1].author);
    let summary = mpw_github::mirror::summarize_reviews(&reviews, "abc1234");
    assert_eq!(
        summary.rollup,
        mpw_github::mirror::ReviewRollup::ChangesRequested
    );
}

#[test]
fn comment_authors_keep_their_identity() {
    let server = Server::start(vec![reply(
        200,
        json!([
            { "id": 1, "user": { "login": "john.doe" }, "body": "a" },
            { "id": 2, "user": { "login": "octocat_acme" }, "body": "b" },
            { "id": 3, "user": { "login": "no way" }, "body": "c" },
        ]),
    )]);
    let comments = server.client().comments(5).unwrap();
    assert_eq!(comments[0].author, "john.doe");
    assert_eq!(comments[1].author, "octocat_acme");
    assert_ne!(comments[2].author, comments[0].author);
    assert!(comments[2].author.starts_with("invalid-login:"));
}

#[test]
fn the_authenticated_login_is_returned_as_is_and_must_be_real() {
    let server = Server::start(vec![
        reply(200, json!({ "login": "octocat_acme" })),
        reply(200, json!({ "login": "not a login" })),
    ]);
    let client = server.client();
    assert_eq!(client.authenticated_login().unwrap(), "octocat_acme");
    assert!(
        matches!(client.authenticated_login(), Err(GithubError::Protocol(_))),
        "an invalid own login must fail closed, not become a shared stand-in"
    );
}
