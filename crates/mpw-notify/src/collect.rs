//! Noticing what happened: which changes in the claim database, and in the GitHub mirror, a
//! person should hear about.
//!
//! | Source | Event |
//! | --- | --- |
//! | a worker asks a question | `needs_you` / `question` |
//! | a task goes to review | `needs_you` / `review` |
//! | a task is blocked | `needs_you` / `blocked` |
//! | review asks for changes | `review_failed` / `changes_requested` |
//! | a task is done | `done` / `done` |
//! | a lease ends | `lease_expired` / `lease_ended` |
//! | the checks of an open PR are red | `ci_red` / `ci_failing` |
//!
//! Every event has an id that stays the same however often it is noticed, so the outbox queues
//! it once.

use crate::outbox::Noticed;
use mpw_core::claims::{ClaimStore, TaskEvent};
use mpw_core::lanes::TaskStatus;
use mpw_core::notify::{Detail, EventKind, Notification};
use mpw_core::status::Transition;
use mpw_core::Result;
use mpw_github::mirror::{ChecksRollup, Mirror, MirrorConfig};
use std::path::Path;

/// The cursor names stored in the outbox.
pub const EVENT_CURSOR: &str = "events";
pub const QUESTION_CURSOR: &str = "questions";

/// What a transition means for a person, if anything.
pub fn meaning_of(transition: Transition) -> Option<(EventKind, Detail)> {
    match transition {
        Transition::SubmitForReview => Some((EventKind::NeedsYou, Detail::Review)),
        Transition::Block => Some((EventKind::NeedsYou, Detail::Blocked)),
        Transition::Rework => Some((EventKind::ReviewFailed, Detail::ChangesRequested)),
        Transition::Complete => Some((EventKind::Done, Detail::Done)),
        Transition::Expire => Some((EventKind::LeaseExpired, Detail::LeaseEnded)),
        Transition::Claim | Transition::Start | Transition::Release | Transition::Unblock => None,
    }
}

fn from_event(event: &TaskEvent) -> Option<Noticed> {
    let (kind, detail) = meaning_of(event.transition)?;
    Some(Noticed {
        id: format!("evt:{}", event.seq),
        notification: Notification::new(kind, detail, &event.task).ok()?,
    })
}

/// What was noticed since the cursors, and where the cursors are now.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Changes {
    pub noticed: Vec<Noticed>,
    pub event_cursor: u64,
    pub question_cursor: u64,
}

/// Transitions and questions after the cursors, at most `limit` of each. The cursors advance
/// past everything read, so a transition that means nothing is not read again.
pub fn collect_changes(
    claims: &ClaimStore,
    after_event: u64,
    after_question: u64,
    limit: usize,
) -> Result<Changes> {
    let mut changes = Changes {
        event_cursor: after_event,
        question_cursor: after_question,
        ..Changes::default()
    };
    for event in claims.events_after(after_event, limit)? {
        changes.event_cursor = event.seq;
        changes.noticed.extend(from_event(&event));
    }
    for question in claims.questions_after(after_question, limit)? {
        changes.question_cursor = question.id;
        if let Ok(notification) =
            Notification::new(EventKind::NeedsYou, Detail::Question, &question.task)
        {
            changes.noticed.push(Noticed {
                id: format!("qst:{}", question.id),
                notification,
            });
        }
    }
    Ok(changes)
}

/// A task whose open pull request has red checks, and the commit they are red on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RedCi {
    pub task: String,
    pub head_sha: String,
}

/// Open pull requests of tasks in progress whose checks are red, as last pulled by the GitHub
/// mirror. Nothing when there is no mirror.
pub fn red_ci(root: &Path, claims: &ClaimStore) -> Result<Vec<RedCi>> {
    let path = Mirror::project_mirror_path(root);
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let mirror = Mirror::open_project(root, MirrorConfig::default())?;
    let mut red = Vec::new();
    for state in claims.states()? {
        if !matches!(
            state.status,
            TaskStatus::Claimed | TaskStatus::InProgress | TaskStatus::Review
        ) {
            continue;
        }
        let Some(pr) = mirror.task_card(&state.task)?.and_then(|card| card.pr) else {
            continue;
        };
        let sha = &pr.pull.head_sha;
        let hex = !sha.is_empty() && sha.len() <= 64 && sha.bytes().all(|b| b.is_ascii_hexdigit());
        if pr.lifecycle() == "open" && hex && pr.checks_summary().rollup == ChecksRollup::Failure {
            red.push(RedCi {
                task: state.task.clone(),
                head_sha: sha.to_ascii_lowercase(),
            });
        }
    }
    Ok(red)
}

/// One event per task and head commit: a new red commit is news, the same one is not.
pub fn collect_ci(root: &Path, claims: &ClaimStore) -> Result<Vec<Noticed>> {
    let mut noticed = Vec::new();
    for red in red_ci(root, claims)? {
        if let Ok(notification) = Notification::new(EventKind::CiRed, Detail::CiFailing, &red.task)
        {
            noticed.push(Noticed {
                id: format!("ci:{}:{}", red.task, red.head_sha),
                notification,
            });
        }
    }
    Ok(noticed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_transitions_a_person_cares_about_mean_something() {
        for transition in Transition::ALL {
            let meant = meaning_of(transition).is_some();
            let expected = matches!(
                transition,
                Transition::SubmitForReview
                    | Transition::Block
                    | Transition::Rework
                    | Transition::Complete
                    | Transition::Expire
            );
            assert_eq!(meant, expected, "{transition:?}");
        }
    }
}
