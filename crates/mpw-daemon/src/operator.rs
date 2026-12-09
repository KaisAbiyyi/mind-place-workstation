use crate::runtime::{valid_dispatch, HookEvent, HookRequest, Runtime};
use mpw_core::claims::{Clock, DispatchId, SystemClock};
use mpw_core::lanes::TaskStatus;
use mpw_core::ledger;
use mpw_core::reviewer::{build_review_prompt, ReviewContext};
use mpw_core::status::Transition;
use mpw_core::{ClaimStore, MpwError, Result, SqliteStore};
use mpw_github::mirror::{Mirror, MirrorConfig};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReportDone {
    task: String,
    dispatch: String,
    summary: String,
}

/// A reviewer's verdict on a task in Review (`MPW-WP12`, part 2).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewVerdict {
    task: String,
    /// The dispatch that was reviewed. A verdict on an older one is refused (fencing).
    dispatch: String,
    reviewer: String,
    #[serde(default)]
    note: Option<String>,
}

impl ReviewVerdict {
    /// Checks the verdict before it reaches the status machine: a valid dispatch id, a named
    /// reviewer, and a reviewer who is not whoever did the work. The engine records the
    /// reviewer but does not check who may review, so the independence rule is enforced here,
    /// where the operator's input arrives.
    fn check(&self, claims: &ClaimStore) -> Result<DispatchId> {
        if !valid_dispatch(&self.dispatch) {
            return Err(MpwError::InvalidInput("invalid dispatch id".into()));
        }
        if self.reviewer.trim().is_empty() {
            return Err(MpwError::InvalidInput("reviewer is required".into()));
        }
        let dispatch = DispatchId::new(&self.dispatch);
        if let Some(record) = claims.dispatch(&dispatch)? {
            if record.task == self.task
                && record
                    .owner
                    .trim()
                    .eq_ignore_ascii_case(self.reviewer.trim())
            {
                return Err(MpwError::ContractViolation(
                    "the reviewer must not be the one who did the work".into(),
                ));
            }
        }
        Ok(dispatch)
    }
}

impl Runtime {
    pub(crate) fn operator_task(&self, task: &str) -> Result<Value> {
        let mut claims = ClaimStore::open_project(&self.project)?;
        claims.expire_leases()?;
        let state = claims.state(task)?;
        let in_review = state
            .as_ref()
            .is_some_and(|state| state.status == TaskStatus::Review);
        let status = state.as_ref().map(|state| state.status.as_str());
        let current = state.and_then(|state| state.dispatch);
        let current_id = current.as_ref().map(DispatchId::as_str);
        let sessions = self.sessions()?;
        let current_session =
            sessions.as_array().into_iter().flatten().find(|session| {
                session["task"] == task && session["dispatch"].as_str() == current_id
            });
        let copy_prompt = match (current_session, current_id) {
            (Some(session), Some(id)) if session["runner"] == "copy-prompt" && !in_review => {
                self.copy_prompt(id)?
            }
            _ => None,
        };
        let events = claims.events(task)?;
        let latest =
            current.or_else(|| events.iter().rev().find_map(|event| event.dispatch.clone()));
        let session = current_session.or_else(|| {
            let latest = latest.as_ref()?.as_str();
            sessions.as_array()?.iter().find(|session| {
                session["dispatch"] == latest
                    && session["task"] == task
                    && session["resumable"] == true
            })
        });
        let dispatch = latest
            .as_ref()
            .map(|id| claims.dispatch(id))
            .transpose()?
            .flatten();
        let ledger = if self
            .project
            .join(".mindplace/runtime/ledger.sqlite3")
            .is_file()
        {
            latest
                .as_ref()
                .map(|id| ledger::Store::open_project(&self.project)?.show(id.as_str()))
                .transpose()?
                .flatten()
        } else {
            None
        };
        let pr = if Mirror::project_mirror_path(&self.project).is_file() {
            Mirror::open_project(&self.project, MirrorConfig::default())?
                .task_card(task)?
                .and_then(|card| card.pr)
        } else {
            None
        };
        let mut review_prompt = None;
        if let (true, Some(pr), Some(dispatch)) = (in_review, &pr, &dispatch) {
            let mut index = SqliteStore::open_in_memory()?;
            index.rebuild(&self.project)?;
            if let Some(node) = index.node(task)? {
                let context = ReviewContext {
                    task_key: task.into(),
                    expected_head_sha: pr.pull.head_sha.clone(),
                    implementor_actor: dispatch.owner.clone(),
                    commit_authors: Vec::new(),
                    ci_checks: Vec::new(),
                    required_gates: Vec::new(),
                    unresolved_conversations: 0,
                    owner_hold: false,
                };
                let done = events
                    .iter()
                    .rev()
                    .find(|event| event.transition == Transition::SubmitForReview)
                    .and_then(|event| event.note.as_deref())
                    .unwrap_or_default();
                let (rules, prompt) = build_review_prompt(
                    &index.effective_ruleset(&node.project, Some(task))?,
                    &index.edges()?,
                    &node,
                    &context,
                    done,
                    &format!(
                        "Read the diff of PR #{} at the stated head SHA.",
                        pr.pull.number
                    ),
                    Some(&dispatch.ruleset_hash),
                )?;
                review_prompt = Some(format!("{rules}\n\n{prompt}"));
            }
        }
        let reworks = events
            .iter()
            .filter(|event| event.transition == Transition::Rework)
            .count();
        let review = (in_review).then(|| {
            latest.as_ref().map(|id| {
                json!({
                    "dispatch": id.as_str(),
                    "implementor": dispatch.as_ref().map(|record| &record.owner),
                })
            })
        });
        Ok(json!({
            "session": session,
            "review": review.flatten(),
            "status": status,
            "copy_prompt": copy_prompt,
            "checkpoint": claims.checkpoints(task)?.last().map(|checkpoint| &checkpoint.note),
            "pinned_ruleset": dispatch.as_ref().map(|dispatch| &dispatch.ruleset_hash),
            "reworks": reworks,
            "ledger": ledger,
            "pr": pr.map(|pr| json!({
                "number": pr.pull.number, "title": pr.pull.title, "state": pr.lifecycle(),
                "head": pr.pull.head_sha, "checks": pr.checks_summary().rollup.as_str(),
            })),
            "review_prompt": review_prompt,
        }))
    }

    pub(crate) fn operator_pace(&self) -> Result<Value> {
        let config = ledger::Config::load(&self.project)?;
        if config.quotas.is_empty() {
            return Ok(json!([]));
        }
        Ok(json!(
            ledger::Store::open_project(&self.project)?.pace(&config, SystemClock.now_ms())?
        ))
    }

    pub(crate) fn operator_done(&self, request: ReportDone) -> Result<Value> {
        if !valid_dispatch(&request.dispatch) {
            return Err(MpwError::InvalidInput("invalid dispatch id".into()));
        }
        let mut claims = ClaimStore::open_project(&self.project)?;
        let dispatch = DispatchId::new(&request.dispatch);
        let copy_prompt = self
            .sessions()?
            .as_array()
            .into_iter()
            .flatten()
            .any(|session| {
                session["dispatch"] == request.dispatch && session["runner"] == "copy-prompt"
            });
        let state = claims.report_done(&request.task, &dispatch, &request.summary)?;
        if copy_prompt {
            let _ = self.hook(
                &request.dispatch,
                HookRequest {
                    dispatch: request.dispatch.clone(),
                    event: HookEvent::ManualStop,
                    provider_session_id: None,
                },
            );
        }
        Ok(json!({"status": state.status.as_str()}))
    }

    /// `review → done`, accepted by an independent reviewer.
    pub(crate) fn operator_complete(&self, request: ReviewVerdict) -> Result<Value> {
        let mut claims = ClaimStore::open_project(&self.project)?;
        let dispatch = request.check(&claims)?;
        let state = claims.complete(&request.task, &dispatch, request.reviewer.trim())?;
        Ok(json!({"status": state.status.as_str()}))
    }

    /// `review → in_progress`: the reviewer asks for changes, with a note.
    pub(crate) fn operator_rework(&self, request: ReviewVerdict) -> Result<Value> {
        let mut claims = ClaimStore::open_project(&self.project)?;
        let dispatch = request.check(&claims)?;
        let note = request
            .note
            .as_deref()
            .map(str::trim)
            .filter(|note| !note.is_empty());
        let state = claims.rework(&request.task, &dispatch, request.reviewer.trim(), note)?;
        Ok(json!({"status": state.status.as_str()}))
    }
}
