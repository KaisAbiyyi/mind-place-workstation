//! Notification payloads (`MPW-WP16`, `docs/design/notifications-and-mobile.md`).
//!
//! A [`Notification`] is deliberately small: the kind of event, the id of the task and one
//! word about its state. It can only be built from those parts, so a notification cannot carry
//! code, a task title, a question or any other free text, whatever the caller passes. The rest
//! stays in the board, one tap away.

use crate::{MpwError, Result};

/// The events the owner asked to be told about.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum EventKind {
    /// Something waits for a person: a question, a review, a blocked task.
    NeedsYou,
    /// A task is done.
    Done,
    /// Review asked for changes.
    ReviewFailed,
    /// The checks of a task's pull request are red.
    CiRed,
    /// A task lost its lease and went back to ready.
    LeaseExpired,
}

impl EventKind {
    pub const ALL: [Self; 5] = [
        Self::NeedsYou,
        Self::Done,
        Self::ReviewFailed,
        Self::CiRed,
        Self::LeaseExpired,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs_you",
            Self::Done => "done",
            Self::ReviewFailed => "review_failed",
            Self::CiRed => "ci_red",
            Self::LeaseExpired => "lease_expired",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// A short title, ASCII so it is safe in a header.
    pub const fn title(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Done => "Task done",
            Self::ReviewFailed => "Review failed",
            Self::CiRed => "CI failing",
            Self::LeaseExpired => "Lease ended",
        }
    }

    /// 1 (lowest) to 5 (urgent), as ntfy counts.
    pub const fn priority(self) -> u8 {
        match self {
            Self::NeedsYou | Self::ReviewFailed => 4,
            Self::CiRed | Self::LeaseExpired => 3,
            Self::Done => 2,
        }
    }

    /// ntfy tag names (shown as emoji in the app).
    pub const fn tag(self) -> &'static str {
        match self {
            Self::NeedsYou => "raising_hand",
            Self::Done => "white_check_mark",
            Self::ReviewFailed => "x",
            Self::CiRed => "rotating_light",
            Self::LeaseExpired => "hourglass",
        }
    }
}

/// The one word of state a notification carries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Detail {
    Question,
    Review,
    Blocked,
    Done,
    ChangesRequested,
    LeaseEnded,
    CiFailing,
}

impl Detail {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Question => "question",
            Self::Review => "review",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::ChangesRequested => "changes_requested",
            Self::LeaseEnded => "lease_ended",
            Self::CiFailing => "ci_failing",
        }
    }

    pub const ALL: [Self; 7] = [
        Self::Question,
        Self::Review,
        Self::Blocked,
        Self::Done,
        Self::ChangesRequested,
        Self::LeaseEnded,
        Self::CiFailing,
    ];

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|detail| detail.as_str() == value)
    }

    const fn phrase(self) -> &'static str {
        match self {
            Self::Question => "has a question",
            Self::Review => "waits for review",
            Self::Blocked => "is blocked",
            Self::Done => "is done",
            Self::ChangesRequested => "needs changes",
            Self::LeaseEnded => "lost its lease",
            Self::CiFailing => "has failing checks",
        }
    }
}

const MAX_TASK_BYTES: usize = 160;

/// A task id as the log writes it: `project/kind/slug`, lowercase letters, digits and hyphens.
fn valid_task(task: &str) -> bool {
    let parts: Vec<&str> = task.split('/').collect();
    task.len() <= MAX_TASK_BYTES
        && parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// What is sent: event, task id and one word. Nothing else.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Notification {
    event: EventKind,
    detail: Detail,
    task: String,
}

impl Notification {
    /// Fails when `task` is not a plain task id, so no free text can enter.
    pub fn new(event: EventKind, detail: Detail, task: &str) -> Result<Self> {
        if !valid_task(task) {
            return Err(MpwError::InvalidInput(format!(
                "{task:?} is not a task id (project/kind/slug)"
            )));
        }
        Ok(Self {
            event,
            detail,
            task: task.to_owned(),
        })
    }

    pub const fn event(&self) -> EventKind {
        self.event
    }

    pub const fn detail(&self) -> Detail {
        self.detail
    }

    pub fn task(&self) -> &str {
        &self.task
    }

    /// The whole message: `mpw/task/wp11 waits for review`.
    pub fn text(&self) -> String {
        format!("{} {}", self.task, self.detail.phrase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_is_a_task_id_and_a_phrase() {
        let notification =
            Notification::new(EventKind::NeedsYou, Detail::Review, "mpw/task/wp11").unwrap();
        assert_eq!(notification.text(), "mpw/task/wp11 waits for review");
        assert_eq!(notification.event().title(), "Needs you");
        assert!(notification.text().is_ascii());
    }

    #[test]
    fn free_text_cannot_become_a_task_id() {
        for bad in [
            "",
            "wp11",
            "mpw/task",
            "mpw/task/wp11/extra",
            "MPW/task/wp11",
            "mpw/task/wp 11",
            "mpw/task/fix\nthe bug",
            "mpw/task/<script>",
            "mpw/task/é",
            &format!("mpw/task/{}", "a".repeat(200)),
        ] {
            assert!(
                Notification::new(EventKind::Done, Detail::Done, bad).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn every_event_has_a_distinct_name_title_and_valid_priority() {
        let mut names: Vec<&str> = EventKind::ALL.iter().map(|k| k.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), EventKind::ALL.len());
        for kind in EventKind::ALL {
            assert_eq!(EventKind::parse(kind.as_str()), Some(kind));
            assert!((1..=5).contains(&kind.priority()));
            assert!(kind.title().is_ascii() && kind.tag().is_ascii());
        }
    }
}
