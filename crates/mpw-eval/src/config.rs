//! The experiment definition: everything that must stay fixed across a run is written down
//! here and checked into the data directory, so a report can be traced to the exact setup.

use crate::proc::{placeholders, Env};
use mpw_core::ledger::Provider;
use mpw_core::{MpwError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const SCHEMA: u32 = 1;
pub const FILE: &str = "experiment.json";

/// Placeholders the harness fills in. Anything else in a template is a typo.
pub const KNOWN: &[&str] = &[
    "worktree",
    "task_id",
    "task_file",
    "prompt_file",
    "project",
    "mpw",
    "mpw_task",
    "model",
    "effort",
    "condition",
    "file",
    "result_dir",
];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Experiment {
    pub schema: u32,
    pub name: String,
    /// The repository whose merged PRs are replayed (a full clone, not a shallow one).
    pub repo: PathBuf,
    /// Ref the task set is read from.
    #[serde(default = "default_ref")]
    pub branch: String,
    /// Locked for the whole run: a result recorded under another model or effort is refused.
    pub model: String,
    pub effort: String,
    /// Which parser reads the agent's output for token usage.
    pub provider: Provider,
    /// Agent command, run in the task worktree with the prompt on standard input.
    /// Placeholders: `{prompt_file}`, `{worktree}`, `{model}`, `{effort}`.
    pub agent: Vec<String>,
    /// Commands whose output is recorded as the CLI versions, for example `claude --version`.
    #[serde(default)]
    pub cli_versions: Vec<Vec<String>>,
    #[serde(default = "default_replicates")]
    pub replicates: u32,
    #[serde(default = "default_seed")]
    pub seed: String,
    #[serde(default = "default_held_out")]
    pub held_out_percent: u32,
    /// Wall-clock limit for the agent, in seconds.
    #[serde(default = "default_agent_timeout")]
    pub agent_timeout_secs: u64,
    /// Wall-clock limit for each oracle command, in seconds.
    #[serde(default = "default_oracle_timeout")]
    pub oracle_timeout_secs: u64,
    /// MPW project directory the B, C and D conditions compile from.
    #[serde(default)]
    pub mpw_project: Option<PathBuf>,
    /// MPW task used when a replay task has none of its own (`{mpw_task}`).
    #[serde(default)]
    pub mpw_task: Option<String>,
    /// Extra oracle rules, tried before the built-in ones.
    #[serde(default)]
    pub oracles: Vec<OracleRule>,
    /// Environment for every command (for example a shared `CARGO_TARGET_DIR`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub env_remove: Vec<String>,
    pub conditions: BTreeMap<String, Condition>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OracleRule {
    /// Matches a test file whose repo-relative path starts with this prefix.
    pub prefix: String,
    /// Command that decides the task. `{file}` is the matching test file.
    pub argv: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub description: String,
    /// Run in the task worktree before the agent starts, in order.
    #[serde(default)]
    pub prepare: Vec<Vec<String>>,
    /// Run once at the start of each replicate (clears whatever a learning condition keeps).
    #[serde(default)]
    pub reset: Vec<Vec<String>>,
    /// Run after each train trial, so a learning condition can distil lessons. Never run after
    /// a held-out trial: held-out tasks measure, they do not teach.
    #[serde(default)]
    pub learn: Vec<Vec<String>>,
    /// Work package this condition cannot run without; its trials are recorded as blocked
    /// until the owner lifts it with `"requires": null`.
    #[serde(default)]
    pub requires: Option<String>,
}

fn default_ref() -> String {
    "HEAD".into()
}
fn default_replicates() -> u32 {
    3
}
fn default_seed() -> String {
    "mpw-eval-v1".into()
}
fn default_held_out() -> u32 {
    30
}
fn default_agent_timeout() -> u64 {
    1800
}
fn default_oracle_timeout() -> u64 {
    900
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

impl Experiment {
    /// A starting file for `mpw eval init`. The model and effort are left for the owner to fill
    /// in: the harness refuses to run until they are set.
    pub fn template(name: &str, repo: &Path) -> Self {
        let compile = argv(&[
            "{mpw}",
            "context",
            "compile",
            "--project",
            "{project}",
            "--task",
            "{mpw_task}",
            "--role",
            "implementor",
            "--out",
            "{worktree}",
        ]);
        let conditions = BTreeMap::from([
            (
                "A".to_owned(),
                Condition {
                    description: "Claude Code with the full static rule files the repository \
                                  already carries (today's way of working)."
                        .into(),
                    ..Condition::default()
                },
            ),
            (
                "B".to_owned(),
                Condition {
                    description: "MPW context compiler, no learning: only the rules the owner \
                                  wrote."
                        .into(),
                    prepare: vec![compile.clone()],
                    ..Condition::default()
                },
            ),
            (
                "C".to_owned(),
                Condition {
                    description: "Compiler plus lessons distilled from train tasks.".into(),
                    prepare: vec![compile],
                    reset: vec![argv(&[
                        "{mpw}",
                        "rule",
                        "reset-lessons",
                        "--project",
                        "{project}",
                    ])],
                    learn: vec![argv(&[
                        "{mpw}",
                        "loop",
                        "reflect",
                        "--project",
                        "{project}",
                        "--task",
                        "{mpw_task}",
                    ])],
                    requires: Some("MPW-WP14".into()),
                },
            ),
            (
                "D".to_owned(),
                Condition {
                    description: "Ablation: the whole rule chain pasted into the prompt, no \
                                  compiler budget."
                        .into(),
                    prepare: vec![argv(&[
                        "{mpw}",
                        "context",
                        "compile",
                        "--project",
                        "{project}",
                        "--task",
                        "{mpw_task}",
                        "--role",
                        "implementor",
                        "--budget",
                        "1000000",
                        "--out",
                        "{worktree}",
                    ])],
                    requires: Some("MPW-WP14".into()),
                    ..Condition::default()
                },
            ),
        ]);
        Self {
            schema: SCHEMA,
            name: name.to_owned(),
            repo: repo.to_path_buf(),
            branch: default_ref(),
            model: String::new(),
            effort: String::new(),
            provider: Provider::Claude,
            agent: argv(&[
                "claude",
                "-p",
                "--output-format",
                "json",
                "--model",
                "{model}",
                "--effort",
                "{effort}",
                "--permission-mode",
                "bypassPermissions",
            ]),
            cli_versions: vec![argv(&["claude", "--version"])],
            replicates: default_replicates(),
            seed: default_seed(),
            held_out_percent: default_held_out(),
            agent_timeout_secs: default_agent_timeout(),
            oracle_timeout_secs: default_oracle_timeout(),
            mpw_project: None,
            mpw_task: None,
            oracles: Vec::new(),
            env: BTreeMap::new(),
            env_remove: Vec::new(),
            conditions,
        }
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        let text = std::fs::read_to_string(&path).map_err(|err| {
            MpwError::InvalidInput(format!("cannot read {}: {err}", path.display()))
        })?;
        // Windows editors often save a byte-order mark, which JSON parsers reject.
        let experiment: Self = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|err| MpwError::InvalidInput(format!("{}: {err}", path.display())))?;
        experiment.validate()?;
        Ok(experiment)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)
            .map_err(|err| MpwError::Unavailable(format!("create {}: {err}", dir.display())))?;
        let text = serde_json::to_string_pretty(self)
            .map_err(|err| MpwError::ContractViolation(err.to_string()))?;
        std::fs::write(dir.join(FILE), text + "\n")
            .map_err(|err| MpwError::Unavailable(format!("write {FILE}: {err}")))
    }

    /// Checks that the run is fully specified. Model and effort are required because every
    /// result must have been produced under the same, known setting.
    pub fn validate(&self) -> Result<()> {
        let bad = |message: String| Err(MpwError::InvalidInput(message));
        if self.schema != SCHEMA {
            return bad(format!("experiment schema {} is not {SCHEMA}", self.schema));
        }
        if self.name.is_empty()
            || !self
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return bad("name must be letters, digits, '-' or '_'".into());
        }
        if self.model.trim().is_empty() || self.effort.trim().is_empty() {
            return bad("model and effort must be set: they are locked for the whole run".into());
        }
        if self.agent.is_empty() {
            return bad("agent command is empty".into());
        }
        if self.replicates == 0 || self.replicates > 20 {
            return bad("replicates must be between 1 and 20".into());
        }
        if self.held_out_percent == 0 || self.held_out_percent >= 100 {
            return bad("held_out_percent must be between 1 and 99".into());
        }
        if self.agent_timeout_secs == 0 || self.oracle_timeout_secs == 0 {
            return bad("timeouts must be greater than zero".into());
        }
        if self.conditions.is_empty() {
            return bad("at least one condition is needed".into());
        }
        for name in self.conditions.keys() {
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return bad(format!("condition name '{name}' must be letters or digits"));
            }
        }
        let mut templates: Vec<&Vec<String>> = vec![&self.agent];
        templates.extend(self.cli_versions.iter());
        templates.extend(self.oracles.iter().map(|rule| &rule.argv));
        for condition in self.conditions.values() {
            templates.extend(condition.prepare.iter());
            templates.extend(condition.reset.iter());
            templates.extend(condition.learn.iter());
        }
        for template in templates {
            if template.is_empty() {
                return bad("a command in the experiment file is empty".into());
            }
            for name in placeholders(template) {
                if !KNOWN.contains(&name.as_str()) {
                    return bad(format!("unknown placeholder '{{{name}}}' in {template:?}"));
                }
            }
        }
        Ok(())
    }

    pub fn env(&self) -> Env {
        Env {
            set: self.env.clone(),
            remove: self.env_remove.clone(),
        }
    }

    /// Hash of what has to stay locked between the first and the last trial of a run.
    pub fn lock_hash(&self) -> String {
        let locked = serde_json::json!({
            "model": self.model,
            "effort": self.effort,
            "provider": self.provider,
            "agent": self.agent,
            "replicates": self.replicates,
            "seed": self.seed,
            "held_out_percent": self.held_out_percent,
        });
        format!("{:x}", Sha256::digest(locked.to_string().as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> Experiment {
        let mut experiment = Experiment::template("pilot", Path::new("/repo"));
        experiment.model = "model-x".into();
        experiment.effort = "high".into();
        experiment
    }

    #[test]
    fn template_needs_a_model_and_effort_before_it_runs() {
        let template = Experiment::template("pilot", Path::new("/repo"));
        let err = template.validate().unwrap_err();
        assert!(err.to_string().contains("locked"), "{err}");
        ready().validate().unwrap();
    }

    #[test]
    fn rejects_typos_and_out_of_range_values() {
        let mut experiment = ready();
        experiment.agent.push("{prompt}".into());
        assert!(experiment
            .validate()
            .unwrap_err()
            .to_string()
            .contains("{prompt}"));

        let mut experiment = ready();
        experiment.replicates = 0;
        assert!(experiment.validate().is_err());
        let mut experiment = ready();
        experiment.held_out_percent = 100;
        assert!(experiment.validate().is_err());
        let mut experiment = ready();
        experiment.name = "has space".into();
        assert!(experiment.validate().is_err());
    }

    #[test]
    fn unknown_fields_in_the_file_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut value = serde_json::to_value(ready()).unwrap();
        value["modle"] = "typo".into();
        std::fs::write(dir.path().join(FILE), value.to_string()).unwrap();
        assert!(Experiment::load(dir.path()).is_err());
    }

    #[test]
    fn a_byte_order_mark_from_a_windows_editor_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let text = format!("\u{feff}{}", serde_json::to_string(&ready()).unwrap());
        std::fs::write(dir.path().join(FILE), text).unwrap();
        assert_eq!(Experiment::load(dir.path()).unwrap(), ready());
    }

    #[test]
    fn round_trips_and_hashes_only_the_locked_fields() {
        let dir = tempfile::tempdir().unwrap();
        let experiment = ready();
        experiment.save(dir.path()).unwrap();
        assert_eq!(Experiment::load(dir.path()).unwrap(), experiment);

        let mut changed = experiment.clone();
        changed.agent_timeout_secs += 1;
        assert_eq!(changed.lock_hash(), experiment.lock_hash());
        changed.effort = "low".into();
        assert_ne!(changed.lock_hash(), experiment.lock_hash());
    }

    #[test]
    fn template_marks_c_and_d_as_waiting_for_wp14() {
        let template = ready();
        assert_eq!(template.conditions["A"].requires, None);
        assert_eq!(
            template.conditions["C"].requires.as_deref(),
            Some("MPW-WP14")
        );
        assert_eq!(
            template.conditions["D"].requires.as_deref(),
            Some("MPW-WP14")
        );
    }
}
