//! Round trip against a real repository. Ignored by default: it writes to GitHub.
//!
//! Point it at a throwaway repository and issue you own:
//!
//! ```text
//! MPW_GITHUB_TEST_REPO=owner/repo MPW_GITHUB_TEST_ISSUE=1 GITHUB_TOKEN=... \
//!   cargo test -p mpw-github --test live -- --ignored --nocapture
//! ```
//!
//! It leaves one comment on the issue (the mirror comment) and removes its status label.

mod common;

use common::*;
use mpw_github::{GithubApi, HttpGithub, MirrorConfig, RepoRef, SyncOutcome, Token};

#[test]
#[ignore = "writes to a real repository; needs MPW_GITHUB_TEST_REPO, MPW_GITHUB_TEST_ISSUE, GITHUB_TOKEN"]
fn live_round_trip_on_a_test_repository() {
    let repo = std::env::var("MPW_GITHUB_TEST_REPO").expect("MPW_GITHUB_TEST_REPO");
    let issue: u64 = std::env::var("MPW_GITHUB_TEST_ISSUE")
        .expect("MPW_GITHUB_TEST_ISSUE")
        .parse()
        .expect("issue number");
    let token = Token::from_env().expect("GITHUB_TOKEN or GH_TOKEN");
    let api = HttpGithub::new(RepoRef::parse(&repo).unwrap(), token).unwrap();
    let me = api.authenticated_login().unwrap();

    let mut p = Project::build(MirrorConfig::default(), issue, None);
    let first = p.mirror.sync(&p.index, &p.claims, &api).unwrap();
    assert_eq!(first.outcome, SyncOutcome::Complete, "{first:?}");
    assert!(first.failed.is_empty(), "{:?}", first.failed);
    let labels = api.issue(issue).unwrap().labels;
    assert!(
        labels.contains(&"mpw-status:ready".to_owned()),
        "{labels:?}"
    );
    let comments = api.comments(issue).unwrap();
    assert!(comments
        .iter()
        .any(|c| c.author == me && c.body.starts_with("<!-- mpw-mirror:v1 task=mpw/task/a -->")));

    p.claim("a", "live-test");
    let second = p.mirror.sync(&p.index, &p.claims, &api).unwrap();
    assert_eq!(second.outcome, SyncOutcome::Complete, "{second:?}");
    let labels = api.issue(issue).unwrap().labels;
    assert!(
        labels.contains(&"mpw-status:claimed".to_owned()),
        "{labels:?}"
    );
    assert!(
        !labels.contains(&"mpw-status:ready".to_owned()),
        "{labels:?}"
    );

    let third = p.mirror.sync(&p.index, &p.claims, &api).unwrap();
    assert!(third.written.is_empty(), "{third:?}");

    for label in api.issue(issue).unwrap().labels {
        if label.starts_with("mpw-status:") {
            api.remove_label(issue, &label).unwrap();
        }
    }
}
