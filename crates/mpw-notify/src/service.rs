//! One pass of the notifier, and the settings that say where notifications go.

use crate::adapters::{Ntfy, Telegram, NTFY_DEFAULT_SERVER, TELEGRAM_DEFAULT_SERVER};
use crate::collect::{collect_changes, collect_ci, EVENT_CURSOR, QUESTION_CURSOR};
use crate::http::Secret;
use crate::outbox::Outbox;
use mpw_core::claims::ClaimStore;
use mpw_core::notify::{Detail, EventKind, Notification};
use mpw_core::{MpwError, Notifier, Result};
use std::collections::BTreeMap;

/// Events read from the claim database per pass.
const READ_LIMIT: usize = 100;
/// Notifications sent per pass; the rest wait for the next one.
const SEND_LIMIT: usize = 20;

/// Where notifications go, from the environment. Tokens and topics are read from environment
/// variables and never from a file, so they cannot end up in a repository.
///
/// | Variable | Meaning |
/// | --- | --- |
/// | `MPW_NTFY_TOPIC` | ntfy topic (on the public server this is the secret) |
/// | `MPW_NTFY_SERVER` | ntfy server, default `https://ntfy.sh` |
/// | `MPW_NTFY_TOKEN` | access token of a protected topic, optional |
/// | `MPW_TELEGRAM_TOKEN` | bot token from @BotFather |
/// | `MPW_TELEGRAM_CHAT` | chat id or `@channel` |
/// | `MPW_TELEGRAM_SERVER` | Bot API server, default `https://api.telegram.org` |
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub ntfy: Option<NtfySettings>,
    pub telegram: Option<TelegramSettings>,
}

/// Whether phone notifications are on, as the UI may show it: no secret of any kind.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Summary {
    pub ntfy: bool,
    pub telegram: bool,
    /// A target is half set (for example a Telegram token without a chat).
    pub misconfigured: bool,
}

impl Summary {
    pub const fn active(&self) -> bool {
        self.ntfy || self.telegram
    }
}

#[derive(Clone, Debug)]
pub struct NtfySettings {
    pub server: String,
    pub topic: Secret,
    pub token: Option<Secret>,
}

#[derive(Clone, Debug)]
pub struct TelegramSettings {
    pub server: String,
    pub token: Secret,
    pub chat: String,
}

impl Settings {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let value = |name: &str| {
            get(name)
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty())
        };
        let ntfy = value("MPW_NTFY_TOPIC").map(|topic| NtfySettings {
            server: value("MPW_NTFY_SERVER").unwrap_or_else(|| NTFY_DEFAULT_SERVER.to_owned()),
            topic: Secret::new(topic),
            token: value("MPW_NTFY_TOKEN").map(Secret::new),
        });
        let telegram = match (value("MPW_TELEGRAM_TOKEN"), value("MPW_TELEGRAM_CHAT")) {
            (Some(token), Some(chat)) => Some(TelegramSettings {
                server: value("MPW_TELEGRAM_SERVER")
                    .unwrap_or_else(|| TELEGRAM_DEFAULT_SERVER.to_owned()),
                token: Secret::new(token),
                chat,
            }),
            (None, None) => None,
            _ => {
                return Err(MpwError::InvalidInput(
                    "set both MPW_TELEGRAM_TOKEN and MPW_TELEGRAM_CHAT, or neither".into(),
                ))
            }
        };
        Ok(Self { ntfy, telegram })
    }

    /// Which targets are set, and nothing that could identify or reach them: no topic, token,
    /// chat id or server address. Safe to hand to a UI.
    pub fn summary(&self) -> Summary {
        Summary {
            ntfy: self.ntfy.is_some(),
            telegram: self.telegram.is_some(),
            misconfigured: false,
        }
    }

    /// [`Settings::summary`] of the environment. A half-set target (a Telegram token without a
    /// chat, say) is reported as `misconfigured`, not as an error and not with its text.
    pub fn summary_from_env() -> Summary {
        Self::summary_from_lookup(|name| std::env::var(name).ok())
    }

    pub fn summary_from_lookup(get: impl Fn(&str) -> Option<String>) -> Summary {
        Self::from_lookup(get).map_or(
            Summary {
                ntfy: false,
                telegram: false,
                misconfigured: true,
            },
            |settings| settings.summary(),
        )
    }

    /// The adapters these settings describe. Fails when there are none.
    pub fn adapters(&self) -> Result<Vec<Box<dyn Notifier>>> {
        let mut adapters: Vec<Box<dyn Notifier>> = Vec::new();
        if let Some(ntfy) = &self.ntfy {
            adapters.push(Box::new(Ntfy::new(
                &ntfy.server,
                ntfy.topic.expose(),
                ntfy.token.clone(),
            )?));
        }
        if let Some(telegram) = &self.telegram {
            adapters.push(Box::new(Telegram::new(
                &telegram.server,
                telegram.token.clone(),
                &telegram.chat,
            )?));
        }
        if adapters.is_empty() {
            return Err(MpwError::InvalidInput(
                "no notification target: set MPW_NTFY_TOPIC, or MPW_TELEGRAM_TOKEN and MPW_TELEGRAM_CHAT"
                    .into(),
            ));
        }
        Ok(adapters)
    }
}

/// What one pass did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PassReport {
    /// The first pass only records where the log stands; nothing old is sent.
    pub started: bool,
    pub noticed: usize,
    pub queued: usize,
    pub sent: usize,
    /// Failed now, will be tried again.
    pub retrying: usize,
    /// Failed for good.
    pub dead: usize,
}

pub struct Service {
    adapters: Vec<Box<dyn Notifier>>,
    outbox: Outbox,
    root: std::path::PathBuf,
}

impl Service {
    pub fn new(root: &std::path::Path, adapters: Vec<Box<dyn Notifier>>, outbox: Outbox) -> Self {
        Self {
            adapters,
            outbox,
            root: root.to_path_buf(),
        }
    }

    pub fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// Notices what is new, queues it, and sends what is due.
    ///
    /// On the very first pass the cursors are set to the end of the log and nothing is sent,
    /// unless `backfill` asks for the whole history.
    pub fn pass(&mut self, claims: &ClaimStore, backfill: bool) -> Result<PassReport> {
        let mut report = PassReport::default();
        let names: Vec<&str> = self.adapters.iter().map(|a| a.adapter_name()).collect();
        let first = self.outbox.cursor(EVENT_CURSOR)?.is_none();
        let (after_event, after_question) = if first && !backfill {
            report.started = true;
            let latest = (claims.last_event_seq()?, claims.last_question_id()?);
            self.outbox.enqueue(
                &[],
                &names,
                &[(EVENT_CURSOR, latest.0), (QUESTION_CURSOR, latest.1)],
            )?;
            latest
        } else {
            (
                self.outbox.cursor(EVENT_CURSOR)?.unwrap_or(0),
                self.outbox.cursor(QUESTION_CURSOR)?.unwrap_or(0),
            )
        };

        let ci = collect_ci(&self.root, claims)?;
        if report.started {
            // Checks that were already red when the notifier first ran are not news.
            self.outbox.baseline(&ci, &names)?;
            return Ok(report);
        }
        let mut changes = collect_changes(claims, after_event, after_question, READ_LIMIT)?;
        changes.noticed.extend(ci);
        report.noticed = changes.noticed.len();
        report.queued = self.outbox.enqueue(
            &changes.noticed,
            &names,
            &[
                (EVENT_CURSOR, changes.event_cursor),
                (QUESTION_CURSOR, changes.question_cursor),
            ],
        )?;

        let by_name: BTreeMap<&str, &dyn Notifier> = self
            .adapters
            .iter()
            .map(|adapter| (adapter.adapter_name(), adapter.as_ref()))
            .collect();
        for due in self.outbox.due(SEND_LIMIT)? {
            let outcome = match by_name.get(due.adapter.as_str()) {
                Some(adapter) => adapter.notify(&due.notification),
                None => Err(MpwError::ContractViolation(
                    "the adapter is no longer configured".into(),
                )),
            };
            match outcome {
                Ok(()) => {
                    self.outbox.mark_sent(&due.event_id, &due.adapter)?;
                    report.sent += 1;
                }
                Err(err) => {
                    // Only a network or server trouble is worth retrying.
                    let permanent = !matches!(err, MpwError::Unavailable(_));
                    let dead = self.outbox.mark_failed(
                        &due.event_id,
                        &due.adapter,
                        &err.to_string(),
                        permanent,
                    )?;
                    if dead {
                        report.dead += 1;
                    } else {
                        report.retrying += 1;
                    }
                }
            }
        }
        Ok(report)
    }
}

/// A fixed sample task id for test messages.
pub const TEST_TASK: &str = "notify/task/test";

/// Sends one notification of each of `kinds` to each adapter, straight away and without the
/// outbox. This is what `mpw notify test` runs, to check the phone side by hand.
pub fn send_tests(
    adapters: &[Box<dyn Notifier>],
    kinds: &[EventKind],
) -> Vec<(String, EventKind, Result<()>)> {
    let detail_of = |kind: EventKind| match kind {
        EventKind::NeedsYou => Detail::Question,
        EventKind::Done => Detail::Done,
        EventKind::ReviewFailed => Detail::ChangesRequested,
        EventKind::CiRed => Detail::CiFailing,
        EventKind::LeaseExpired => Detail::LeaseEnded,
    };
    let mut results = Vec::new();
    for adapter in adapters {
        for kind in kinds {
            let result = Notification::new(*kind, detail_of(*kind), TEST_TASK)
                .and_then(|notification| adapter.notify(&notification));
            results.push((adapter.adapter_name().to_owned(), *kind, result));
        }
    }
    results
}
