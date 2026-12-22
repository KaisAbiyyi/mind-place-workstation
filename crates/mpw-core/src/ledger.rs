//! Per-dispatch telemetry and advisory weekly pace.

mod parser;

pub use parser::parse;

use crate::compiler::GeneratedFile;
use crate::{MpwError, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

const DAY_MS: i64 = 86_400_000;
const CONFIG: &str = ".mindplace/ledger.json";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Claude,
    Codex,
    Agy,
}

impl Provider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Tokens {
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub cache_creation_tokens: u64,
    pub output_tokens: u64,
}

impl Tokens {
    fn add(&mut self, other: Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(other.cached_tokens);
        self.cache_creation_tokens = self
            .cache_creation_tokens
            .saturating_add(other.cache_creation_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Usage {
    /// None means the provider did not supply usage. Zero-valued counters remain Some.
    pub tokens: Option<Tokens>,
    pub turns: u64,
    pub model: Option<String>,
    pub by_model: BTreeMap<String, Tokens>,
    pub reported_cost_usd: Option<f64>,
    pub duration_ms: Option<u64>,
}

impl Serialize for Usage {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let mut record = serializer.serialize_struct("Usage", 7)?;
        record.serialize_field("tokens", &self.tokens)?;
        record.serialize_field("missing_usage", &self.tokens.is_none())?;
        record.serialize_field("turns", &self.turns)?;
        record.serialize_field("model", &self.model)?;
        record.serialize_field("by_model", &self.by_model)?;
        record.serialize_field("reported_cost_usd", &self.reported_cost_usd)?;
        record.serialize_field("duration_ms", &self.duration_ms)?;
        record.end()
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReviewMetrics {
    pub rework_count: u32,
    pub review_findings_by_clause: BTreeMap<String, u32>,
    pub first_pass_ci: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Entry {
    pub dispatch_id: String,
    pub task_id: String,
    pub provider: Provider,
    pub source: String,
    pub role: String,
    pub started_at_ms: i64,
    pub finished_at_ms: i64,
    pub duration_ms: u64,
    pub context_hash: Option<String>,
    pub usage: Usage,
    pub estimated_cost_usd: Option<f64>,
    pub review: ReviewMetrics,
    /// What the agent could do without asking (`ask` … `full`), when MPW chose it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// `worktree` or `project`: where the agent worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// Id of the account the agent ran as, without its name (`MPW-WP26`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

pub struct Store(Connection);

#[derive(Debug, Default, Serialize)]
pub struct Stats {
    pub dispatches: usize,
    pub missing_usage: usize,
    pub priced_dispatches: usize,
    pub known_cost_usd: f64,
    pub turns: u64,
    pub tokens: Tokens,
}

impl Store {
    pub fn open_project(root: &Path) -> Result<Self> {
        let path = root.join(".mindplace/runtime/ledger.sqlite3");
        std::fs::create_dir_all(path.parent().expect("ledger has a parent"))
            .map_err(unavailable)?;
        let conn = Connection::open(path).map_err(unavailable)?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(unavailable)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS ledger (
                dispatch_id TEXT PRIMARY KEY, source TEXT NOT NULL, finished_at_ms INTEGER NOT NULL,
                estimated_cost_usd REAL, payload TEXT NOT NULL
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS ledger_source_time ON ledger(source, finished_at_ms);
             CREATE TABLE IF NOT EXISTS pace_overrides (
                id INTEGER PRIMARY KEY, source TEXT NOT NULL, actor TEXT NOT NULL, reason TEXT NOT NULL,
                at_ms INTEGER NOT NULL, snapshot TEXT NOT NULL
             );",
        ).map_err(unavailable)?;
        Ok(Self(conn))
    }

    /// Automatic intake can retry without replacing a manual correction.
    pub fn ingest(&self, entry: &Entry, replace: bool) -> Result<()> {
        if entry.dispatch_id.is_empty()
            || entry.task_id.is_empty()
            || entry.source.is_empty()
            || entry.role.is_empty()
            || entry.finished_at_ms < entry.started_at_ms
            || entry
                .estimated_cost_usd
                .is_some_and(|cost| !valid_amount(cost))
        {
            return Err(MpwError::InvalidInput(
                "invalid ledger identity, timestamps, or cost".into(),
            ));
        }
        let verb = if replace { "REPLACE" } else { "IGNORE" };
        let query = format!("INSERT OR {verb} INTO ledger(dispatch_id, source, finished_at_ms, estimated_cost_usd, payload) VALUES (?1, ?2, ?3, ?4, ?5)");
        self.0
            .execute(
                &query,
                params![
                    entry.dispatch_id,
                    entry.source,
                    entry.finished_at_ms,
                    entry.estimated_cost_usd,
                    serde_json::to_string(entry).map_err(unavailable)?
                ],
            )
            .map_err(unavailable)?;
        Ok(())
    }

    pub fn show(&self, dispatch: &str) -> Result<Option<Entry>> {
        let row: Option<String> = self
            .0
            .query_row(
                "SELECT payload FROM ledger WHERE dispatch_id=?1",
                [dispatch],
                |row| row.get(0),
            )
            .optional()
            .map_err(unavailable)?;
        row.map(|value| serde_json::from_str(&value).map_err(unavailable))
            .transpose()
    }

    pub fn list(&self, limit: usize, source: Option<&str>) -> Result<Vec<Entry>> {
        let mut statement = self
            .0
            .prepare(
                "SELECT payload FROM ledger WHERE (?1 IS NULL OR source=?1)
             ORDER BY finished_at_ms DESC, dispatch_id DESC LIMIT ?2",
            )
            .map_err(unavailable)?;
        let rows = statement
            .query_map(params![source, limit as i64], |row| row.get::<_, String>(0))
            .map_err(unavailable)?;
        rows.map(|row| serde_json::from_str(&row.map_err(unavailable)?).map_err(unavailable))
            .collect()
    }

    pub fn stats(&self, source: Option<&str>) -> Result<Stats> {
        let mut stats = Stats::default();
        let mut statement = self
            .0
            .prepare("SELECT payload FROM ledger WHERE (?1 IS NULL OR source=?1)")
            .map_err(unavailable)?;
        for row in statement
            .query_map([source], |row| row.get::<_, String>(0))
            .map_err(unavailable)?
        {
            let entry: Entry =
                serde_json::from_str(&row.map_err(unavailable)?).map_err(unavailable)?;
            stats.dispatches += 1;
            stats.turns = stats.turns.saturating_add(entry.usage.turns);
            if let Some(tokens) = entry.usage.tokens {
                stats.tokens.add(tokens);
            } else {
                stats.missing_usage += 1;
            }
            if let Some(cost) = entry.estimated_cost_usd {
                stats.known_cost_usd += cost;
                stats.priced_dispatches += 1;
            }
        }
        Ok(stats)
    }

    pub fn pace(&self, config: &Config, now_ms: i64) -> Result<Vec<Pace>> {
        config
            .quotas
            .iter()
            .map(|(source, quota)| {
                let measured: f64 = self
                    .0
                    .query_row(
                        "SELECT COALESCE(SUM(estimated_cost_usd),0) FROM ledger WHERE source=?1
                 AND finished_at_ms>?2 AND finished_at_ms<=?3",
                        params![source, now_ms.saturating_sub(DAY_MS), now_ms],
                        |row| row.get(0),
                    )
                    .map_err(unavailable)?;
                let last_override_at_ms = self
                    .0
                    .query_row(
                        "SELECT MAX(at_ms) FROM pace_overrides WHERE source=?1",
                        [source],
                        |row| row.get(0),
                    )
                    .map_err(unavailable)?;
                Ok(calculate_pace(
                    source,
                    quota,
                    measured,
                    now_ms,
                    last_override_at_ms,
                ))
            })
            .collect()
    }

    pub fn record_override(
        &self,
        pace: &Pace,
        actor: &str,
        reason: &str,
        now_ms: i64,
    ) -> Result<i64> {
        if actor.trim().is_empty()
            || reason.trim().is_empty()
            || actor.len() > 500
            || reason.len() > 2000
        {
            return Err(MpwError::InvalidInput(
                "override needs a nonempty actor and reason within 500/2000 bytes".into(),
            ));
        }
        let snapshot = serde_json::to_string(pace).map_err(unavailable)?;
        self.0.execute(
            "INSERT INTO pace_overrides(source, actor, reason, at_ms, snapshot) VALUES (?1,?2,?3,?4,?5)",
            params![pace.source, actor, reason, now_ms, snapshot],
        ).map_err(unavailable)?;
        Ok(self.0.last_insert_rowid())
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub rates: BTreeMap<Provider, BTreeMap<String, Rate>>,
    pub quotas: BTreeMap<String, Quota>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rate {
    pub input_per_million: f64,
    pub cache_read_per_million: f64,
    pub cache_creation_per_million: f64,
    pub output_per_million: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quota {
    pub remaining_weekly_budget: f64,
    pub reset_at_ms: i64,
    /// Set by an owner tracker for non-USD units or to override measured USD burn.
    pub daily_burn: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Pace {
    pub source: String,
    pub remaining_weekly_budget: f64,
    pub reset_at_ms: i64,
    pub days_until_reset: f64,
    pub safe_daily_pace: Option<f64>,
    pub daily_burn: f64,
    pub level: &'static str,
    pub last_override_at_ms: Option<i64>,
}

pub fn calculate_pace(
    source: &str,
    quota: &Quota,
    measured: f64,
    now_ms: i64,
    last_override_at_ms: Option<i64>,
) -> Pace {
    let days = quota.reset_at_ms.saturating_sub(now_ms).max(0) as f64 / DAY_MS as f64;
    let safe = (days > 0.0).then(|| quota.remaining_weekly_budget / days);
    let burn = quota.daily_burn.unwrap_or(measured);
    let level = match safe {
        None => "reset_due",
        Some(safe) if burn > safe => "red",
        Some(safe) if burn > 0.0 && burn >= 0.8 * safe => "yellow",
        _ => "green",
    };
    Pace {
        source: source.into(),
        remaining_weekly_budget: quota.remaining_weekly_budget,
        reset_at_ms: quota.reset_at_ms,
        days_until_reset: days,
        safe_daily_pace: safe,
        daily_burn: burn,
        level,
        last_override_at_ms,
    }
}

impl Config {
    pub fn load(root: &Path) -> Result<Self> {
        let config: Self = match std::fs::File::open(root.join(CONFIG)) {
            Ok(file) => serde_json::from_reader(file).map_err(unavailable)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => return Err(unavailable(err)),
        };
        if config.quotas.values().any(|quota| {
            !valid_amount(quota.remaining_weekly_budget)
                || quota.daily_burn.is_some_and(|burn| !valid_amount(burn))
        }) || config
            .rates
            .values()
            .flat_map(BTreeMap::values)
            .any(|rate| {
                ![
                    rate.input_per_million,
                    rate.cache_read_per_million,
                    rate.cache_creation_per_million,
                    rate.output_per_million,
                ]
                .into_iter()
                .all(valid_amount)
            })
        {
            return Err(MpwError::InvalidInput(
                "ledger amounts must be finite and nonnegative".into(),
            ));
        }
        Ok(config)
    }

    pub fn cost(&self, provider: Provider, usage: &Usage) -> Option<f64> {
        if let Some(reported) = usage.reported_cost_usd.filter(|value| valid_amount(*value)) {
            return Some(reported);
        }
        let rates = self.rates.get(&provider)?;
        let price = |name: &str, tokens: Tokens| {
            let rate = rates.get(name).or_else(|| rates.get("*"))?;
            // Claude's input excludes its separate cache counters. Codex input includes cache hits.
            let input = if provider == Provider::Claude {
                tokens.input_tokens
            } else {
                tokens.input_tokens.saturating_sub(tokens.cached_tokens)
            };
            Some(
                (input as f64 * rate.input_per_million
                    + tokens.cached_tokens as f64 * rate.cache_read_per_million
                    + tokens.cache_creation_tokens as f64 * rate.cache_creation_per_million
                    + tokens.output_tokens as f64 * rate.output_per_million)
                    / 1_000_000.0,
            )
        };
        if usage.by_model.is_empty() {
            price(usage.model.as_deref().unwrap_or("*"), usage.tokens?)
        } else {
            usage
                .by_model
                .iter()
                .try_fold(0.0, |total, (name, tokens)| {
                    Some(total + price(name, *tokens)?)
                })
        }
        .filter(|total| valid_amount(*total))
    }
}

pub fn context_hash(files: &[GeneratedFile], prompt: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"mpw-compiled-context-v1");
    let mut files: Vec<_> = files.iter().collect();
    files.sort_by_key(|file| &file.path);
    for part in files
        .into_iter()
        .flat_map(|file| [file.path.as_bytes(), file.content.as_slice()])
        .chain(std::iter::once(prompt))
    {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    format!("{:x}", hash.finalize())
}

fn valid_amount(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

fn unavailable(err: impl std::fmt::Display) -> MpwError {
    MpwError::Unavailable(format!("ledger: {err}"))
}
