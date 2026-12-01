//! Task status machine (`MPW-WP04`, `docs/design/tasks-and-board.md`).
//!
//! `Ready → Claimed → In Progress → Review → Done`, plus `Blocked`. Only the transitions in
//! [`Transition::target`] are legal. `Done` is terminal. `backlog`, `local_gate` and
//! `owner_gate` are planner statuses set in the op log; no transition leaves or enters them.

use crate::lanes::TaskStatus;
use crate::{MpwError, Result};

/// A named change of task status.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transition {
    /// A dispatch takes the lease.
    Claim,
    /// A hook reports the session is working.
    Start,
    /// The worker reports its work done.
    SubmitForReview,
    /// Review asks for changes.
    Rework,
    /// The reviewed work is accepted.
    Complete,
    /// The holder gives the task back.
    Release,
    /// The lease ran out and the task is reclaimed.
    Expire,
    Block,
    Unblock,
}

impl Transition {
    /// Every transition.
    pub const ALL: [Self; 9] = [
        Self::Claim,
        Self::Start,
        Self::SubmitForReview,
        Self::Rework,
        Self::Complete,
        Self::Release,
        Self::Expire,
        Self::Block,
        Self::Unblock,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claim => "claim",
            Self::Start => "start",
            Self::SubmitForReview => "submit_for_review",
            Self::Rework => "rework",
            Self::Complete => "complete",
            Self::Release => "release",
            Self::Expire => "expire",
            Self::Block => "block",
            Self::Unblock => "unblock",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|transition| transition.as_str() == value)
    }

    /// The status this transition leads to from `from`, or `None` when it is illegal.
    pub const fn target(self, from: TaskStatus) -> Option<TaskStatus> {
        use TaskStatus::{Blocked, Claimed, Done, InProgress, Ready, Review};
        match (self, from) {
            (Self::Claim, Ready) => Some(Claimed),
            (Self::Start, Claimed) => Some(InProgress),
            (Self::SubmitForReview, InProgress) => Some(Review),
            (Self::Rework, Review) => Some(InProgress),
            (Self::Complete, Review) => Some(Done),
            (Self::Release | Self::Expire, Claimed | InProgress) => Some(Ready),
            (Self::Block, Ready | Claimed | InProgress | Review) => Some(Blocked),
            (Self::Unblock, Blocked) => Some(Ready),
            _ => None,
        }
    }

    /// Like [`Transition::target`], with a descriptive error for an illegal transition.
    pub fn apply(self, from: TaskStatus) -> Result<TaskStatus> {
        self.target(from).ok_or_else(|| {
            MpwError::IllegalTransition(format!(
                "{} is not allowed from {}",
                self.as_str(),
                from.as_str()
            ))
        })
    }
}

/// Whether a task in this status belongs to a dispatch.
pub const fn holds_dispatch(status: TaskStatus) -> bool {
    matches!(
        status,
        TaskStatus::Claimed | TaskStatus::InProgress | TaskStatus::Review
    )
}

/// Whether a task in this status is kept only while its lease is alive. `Review` holds no
/// lease: a task is never reclaimed merely because review is still running.
pub const fn holds_lease(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Claimed | TaskStatus::InProgress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use TaskStatus::{
        Backlog, Blocked, Claimed, Done, InProgress, LocalGate, OwnerGate, Ready, Review,
    };

    const STATUSES: [TaskStatus; 9] = [
        Backlog, Blocked, Ready, LocalGate, OwnerGate, Claimed, InProgress, Review, Done,
    ];

    #[test]
    fn exactly_the_listed_transitions_are_legal() {
        let legal = [
            (Transition::Claim, Ready, Claimed),
            (Transition::Start, Claimed, InProgress),
            (Transition::SubmitForReview, InProgress, Review),
            (Transition::Rework, Review, InProgress),
            (Transition::Complete, Review, Done),
            (Transition::Release, Claimed, Ready),
            (Transition::Release, InProgress, Ready),
            (Transition::Expire, Claimed, Ready),
            (Transition::Expire, InProgress, Ready),
            (Transition::Block, Ready, Blocked),
            (Transition::Block, Claimed, Blocked),
            (Transition::Block, InProgress, Blocked),
            (Transition::Block, Review, Blocked),
            (Transition::Unblock, Blocked, Ready),
        ];
        for transition in Transition::ALL {
            for from in STATUSES {
                let expected = legal
                    .iter()
                    .find(|(t, f, _)| *t == transition && *f == from)
                    .map(|(_, _, to)| *to);
                assert_eq!(transition.target(from), expected, "{transition:?} {from:?}");
            }
        }
    }

    #[test]
    fn illegal_transition_has_a_stable_code() {
        let err = Transition::Complete.apply(Claimed).unwrap_err();
        assert_eq!(err.code(), "MPW_ILLEGAL_TRANSITION");
        assert!(err.to_string().contains("complete"));
    }

    #[test]
    fn transition_names_round_trip() {
        for transition in Transition::ALL {
            assert_eq!(Transition::parse(transition.as_str()), Some(transition));
        }
        assert_eq!(Transition::parse("close"), None);
    }

    #[test]
    fn review_holds_a_dispatch_but_no_lease() {
        assert!(holds_dispatch(Review) && !holds_lease(Review));
        for status in STATUSES {
            assert!(!holds_lease(status) || holds_dispatch(status));
        }
    }
}
