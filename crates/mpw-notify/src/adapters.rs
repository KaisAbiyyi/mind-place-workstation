//! The two adapters of the `Notifier` port: ntfy and a Telegram bot.
//!
//! Both send exactly what a [`Notification`] holds: a title, the task id and one phrase.

use crate::http::{Http, Secret};
use mpw_core::notify::Notification;
use mpw_core::ports::PortHealth;
use mpw_core::{MpwError, Notifier, PortKind, Result};
use serde_json::{json, Value};

pub const NTFY_DEFAULT_SERVER: &str = "https://ntfy.sh";
pub const TELEGRAM_DEFAULT_SERVER: &str = "https://api.telegram.org";

/// ntfy (self-hostable push). On the public server the topic is the only secret, so it is
/// treated like one.
pub struct Ntfy {
    http: Http,
    topic: Secret,
    token: Option<Secret>,
}

impl std::fmt::Debug for Ntfy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ntfy").finish_non_exhaustive()
    }
}

fn valid_topic(topic: &str) -> bool {
    (1..=64).contains(&topic.len())
        && topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Ntfy {
    /// `server` is `https://...` (or loopback `http://`). `token` is an optional access token
    /// for a protected topic.
    pub fn new(server: &str, topic: &str, token: Option<Secret>) -> Result<Self> {
        if !valid_topic(topic) {
            return Err(MpwError::InvalidInput(
                "ntfy topic must be 1-64 letters, digits, `-` or `_`".into(),
            ));
        }
        let mut secrets = vec![topic];
        if let Some(token) = &token {
            secrets.push(token.expose());
        }
        Ok(Self {
            http: Http::new(server, &secrets)?,
            topic: Secret::new(topic),
            token,
        })
    }
}

impl Notifier for Ntfy {
    fn adapter_name(&self) -> &'static str {
        "ntfy"
    }

    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth::ready(PortKind::Notifier, self.adapter_name()))
    }

    fn notify(&self, notification: &Notification) -> Result<()> {
        let event = notification.event();
        let mut headers = vec![
            ("Title", event.title().to_owned()),
            ("Priority", event.priority().to_string()),
            ("Tags", event.tag().to_owned()),
        ];
        if let Some(token) = &self.token {
            headers.push(("Authorization", format!("Bearer {}", token.expose())));
        }
        let reply = self.http.post(
            &format!("/{}", self.topic.expose()),
            "text/plain; charset=utf-8",
            &headers,
            &notification.text(),
        )?;
        if (200..300).contains(&reply.status) {
            Ok(())
        } else {
            Err(self.http.status_error("ntfy", reply.status, &reply.body))
        }
    }
}

/// A Telegram bot that writes to one chat.
pub struct Telegram {
    http: Http,
    token: Secret,
    chat: String,
}

impl std::fmt::Debug for Telegram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Telegram").finish_non_exhaustive()
    }
}

/// `123456:ABC-def...`: digits, a colon, then letters, digits, `-` and `_`.
fn valid_bot_token(token: &str) -> bool {
    match token.split_once(':') {
        Some((id, secret)) => {
            (3..=15).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_digit())
                && (20..=100).contains(&secret.len())
                && secret
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        }
        None => false,
    }
}

/// A numeric chat id (`-1001234`) or a channel name (`@mychannel`).
fn valid_chat(chat: &str) -> bool {
    let numeric = chat.strip_prefix('-').unwrap_or(chat);
    (!numeric.is_empty() && numeric.len() <= 20 && numeric.bytes().all(|b| b.is_ascii_digit()))
        || chat.strip_prefix('@').is_some_and(|name| {
            (4..=64).contains(&name.len())
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

impl Telegram {
    pub fn new(server: &str, token: Secret, chat: &str) -> Result<Self> {
        if !valid_bot_token(token.expose()) {
            return Err(MpwError::InvalidInput(
                "the Telegram bot token is not in the form 123456:ABC...".into(),
            ));
        }
        if !valid_chat(chat) {
            return Err(MpwError::InvalidInput(
                "the Telegram chat must be a number or @channel".into(),
            ));
        }
        Ok(Self {
            http: Http::new(server, &[token.expose(), chat])?,
            token,
            chat: chat.to_owned(),
        })
    }
}

impl Notifier for Telegram {
    fn adapter_name(&self) -> &'static str {
        "telegram"
    }

    fn health(&self) -> Result<PortHealth> {
        Ok(PortHealth::ready(PortKind::Notifier, self.adapter_name()))
    }

    fn notify(&self, notification: &Notification) -> Result<()> {
        let body = json!({
            "chat_id": self.chat,
            "text": format!("{}\n{}", notification.event().title(), notification.text()),
            "disable_web_page_preview": true,
            "disable_notification": notification.event().priority() < 3,
        })
        .to_string();
        let reply = self.http.post(
            &format!("/bot{}/sendMessage", self.token.expose()),
            "application/json",
            &[],
            &body,
        )?;
        let parsed: Value = serde_json::from_str(&reply.body).unwrap_or(Value::Null);
        if (200..300).contains(&reply.status) && parsed["ok"].as_bool() == Some(true) {
            return Ok(());
        }
        let description = parsed["description"].as_str().unwrap_or_default();
        Err(self
            .http
            .status_error("telegram", reply.status, description))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_tokens_and_chats_are_validated() {
        assert!(valid_topic("mpw-alerts_01") && !valid_topic("a/b") && !valid_topic(""));
        assert!(!valid_topic(&"a".repeat(65)));
        let token = format!("123456789:{}", "A".repeat(35));
        assert!(valid_bot_token(&token));
        for bad in [
            "",
            "abc",
            "123:short",
            "x:AAAAAAAAAAAAAAAAAAAAAAAA",
            "12:AAAAAAAAAAAAAAAAAAAAAAAA",
        ] {
            assert!(!valid_bot_token(bad), "{bad}");
        }
        for good in ["123456", "-1001234567890", "@my_channel"] {
            assert!(valid_chat(good), "{good}");
        }
        for bad in ["", "-", "@ab", "chat", "12 34", "1/2"] {
            assert!(!valid_chat(bad), "{bad}");
        }
    }
}
