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
    "learning_project",
    "trial_dir",
    "replicate",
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
    /// Remove the repository's static rule files (`CLAUDE.md`, `AGENTS.md`, `.claude/rules/`)
    /// from the trial checkout before `prepare`, so compiled context replaces them instead of
    /// stacking on top. Off when absent, so older experiment files keep their behaviour.
    #[serde(default)]
    pub strip_static_rules: bool,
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
        let compile_from = |project: &str, extra: &[&str]| {
            let mut command = argv(&[
                "{mpw}",
                "context",
                "compile",
                "--project",
                project,
                "--task",
                "{mpw_task}",
                "--role",
                "implementor",
            ]);
            command.extend(argv(extra));
            command.extend(argv(&["--out", "{worktree}"]));
            command
        };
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
                    strip_static_rules: true,
                    prepare: vec![compile_from("{project}", &[])],
                    ..Condition::default()
                },
            ),
            (
                "C".to_owned(),
                Condition {
                    description: "Compiler plus lessons distilled from train tasks.".into(),
                    strip_static_rules: true,
                    // C compiles from its own copy of the project: lessons written there never
                    // reach the other conditions or the owner's project.
                    prepare: vec![compile_from("{learning_project}", &[])],
                    reset: vec![argv(&[
                        "{mpw}",
                        "eval",
                        "reset",
                        "--baseline",
                        "{project}",
                        "--project",
                        "{learning_project}",
                    ])],
                    learn: vec![argv(&[
                        "{mpw}",
                        "eval",
                        "learn",
                        "--project",
                        "{learning_project}",
                        "--trial",
                        "{trial_dir}",
                        "--task",
                        "{mpw_task}",
                        "--model",
                        "claude-haiku-5-5",
                    ])],
                    // `learn` calls a model, and without `--promoter-tier planner` it only
                    // records candidates, so C would compile the same rules as B. Both are
                    // the owner's decision: C stays blocked until `requires` is removed.
                    requires: Some(
                        "the owner's choice of distiller model, and `--promoter-tier planner` \
                         on the learn command (without it C learns nothing)"
                            .into(),
                    ),
                },
            ),
            (
                "D".to_owned(),
                Condition {
                    description: "Ablation: the whole rule chain pasted into the prompt, no \
                                  compiler budget."
                        .into(),
                    strip_static_rules: true,
                    prepare: vec![compile_from("{project}", &["--budget", "1000000"])],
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
                // Isolation: none of the user's settings, memory, MCP servers or skills, and
                // no way to publish, so the machine's setup is not a variable.
                "--setting-sources",
                "project,local",
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--disallowedTools",
                "Bash(gh:*)",
                "Bash(git push:*)",
                "PowerShell(gh:*)",
                "PowerShell(git push:*)",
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
            env: BTreeMap::from([("CLAUDE_CODE_DISABLE_AUTO_MEMORY".to_owned(), "1".to_owned())]),
            env_remove: Vec::new(),
            conditions,
        }
    }

    /// The experiment in `dir`, ready to run.
    pub fn load(dir: &Path) -> Result<Self> {
        let experiment = Self::read(dir)?;
        experiment.validate()?;
        Ok(experiment)
    }

    /// As [`load`](Self::load), but the model and effort may still be empty: a file `mpw eval
    /// init` or the operator wrote and has not finished.
    pub fn load_draft(dir: &Path) -> Result<Self> {
        let experiment = Self::read(dir)?;
        experiment.validate_draft()?;
        Ok(experiment)
    }

    fn read(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        let text = std::fs::read_to_string(&path).map_err(|err| {
            MpwError::InvalidInput(format!("cannot read {}: {err}", path.display()))
        })?;
        // Windows editors often save a byte-order mark, which JSON parsers reject.
        serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|err| MpwError::InvalidInput(format!("{}: {err}", path.display())))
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
        self.validate_draft()?;
        if self.model.trim().is_empty() || self.effort.trim().is_empty() {
            return Err(MpwError::InvalidInput(
                "model and effort must be set: they are locked for the whole run".into(),
            ));
        }
        Ok(())
    }

    /// Everything [`validate`](Self::validate) checks except that the model and effort are
    /// chosen: what a file must satisfy to be saved and worked on.
    pub fn validate_draft(&self) -> Result<()> {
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
        let mut locked = serde_json::json!({
            "model": self.model,
            "effort": self.effort,
            "provider": self.provider,
            "agent": self.agent,
            "replicates": self.replicates,
            "seed": self.seed,
            "held_out_percent": self.held_out_percent,
        });
        // Added only when in use, so runs started before this option keep their hash.
        let stripped: Vec<&String> = self
            .conditions
            .iter()
            .filter(|(_, condition)| condition.strip_static_rules)
            .map(|(name, _)| name)
            .collect();
        if !stripped.is_empty() {
            locked["strip_static_rules"] = serde_json::json!(stripped);
        }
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
    fn template_leaves_c_blocked_until_the_owner_configures_learning() {
        let template = ready();
        for open in ["A", "B", "D"] {
            assert_eq!(template.conditions[open].requires, None, "{open}");
        }
        let c = &template.conditions["C"];
        assert!(c.requires.is_some());
        assert!(!c.learn.is_empty() && !c.reset.is_empty());
    }

    #[test]
    fn template_replaces_static_rules_everywhere_but_the_baseline() {
        let template = ready();
        assert!(!template.conditions["A"].strip_static_rules);
        for name in ["B", "C", "D"] {
            assert!(template.conditions[name].strip_static_rules, "{name}");
        }
        // C learns in its own copy; nothing it runs writes to the owner's project.
        let c = &template.conditions["C"];
        assert!(c.prepare[0].contains(&"{learning_project}".to_owned()));
        assert!(!c.learn[0].contains(&"{project}".to_owned()));
    }

    #[test]
    fn template_isolates_the_agent_from_the_machine() {
        let template = ready();
        for flag in [
            "--setting-sources",
            "project,local",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--disallowedTools",
            "Bash(gh:*)",
            "Bash(git push:*)",
        ] {
            assert!(template.agent.contains(&flag.to_owned()), "{flag}");
        }
        assert_eq!(template.env["CLAUDE_CODE_DISABLE_AUTO_MEMORY"], "1");
    }

    #[test]
    fn an_older_experiment_file_keeps_its_meaning_and_its_lock() {
        let mut old = ready();
        for condition in old.conditions.values_mut() {
            condition.strip_static_rules = false;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut value = serde_json::to_value(&old).unwrap();
        for condition in value["conditions"].as_object_mut().unwrap().values_mut() {
            condition
                .as_object_mut()
                .unwrap()
                .remove("strip_static_rules");
        }
        std::fs::write(dir.path().join(FILE), value.to_string()).unwrap();
        assert_eq!(Experiment::load(dir.path()).unwrap(), old);
        // Turning the option on changes what is locked.
        assert_ne!(old.lock_hash(), ready().lock_hash());
    }
}
