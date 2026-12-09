//! Push notifications (`MPW-WP16`): the adapters of the `Notifier` port, the outbox that makes
//! delivery safe to repeat, and the collector that notices what a person should hear about.
//!
//! * [`adapters`]: ntfy and Telegram. They send a title, a task id and one phrase, nothing else.
//! * [`outbox`]: at-least-once delivery with retries; one row per event and adapter.
//! * [`collect`]: which transitions, questions and red checks become notifications.
//! * [`service`]: one pass of noticing, queueing and sending, and the settings from the
//!   environment.
//!
//! See `docs/design/notifications-and-mobile.md`.

pub mod adapters;
pub mod collect;
pub mod http;
pub mod outbox;
pub mod service;

pub use adapters::{Ntfy, Telegram};
pub use http::Secret;
pub use outbox::{Counts, Outbox};
pub use service::{send_tests, PassReport, Service, Settings, Summary};
