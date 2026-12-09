//! `mpw notify`: push notifications to a phone through ntfy or a Telegram bot.

use crate::args::{usage, Args};
use crate::context::Session;
use crate::render::{line, output};
use mpw_core::notify::EventKind;
use mpw_core::{MpwError, Result};
use mpw_notify::{send_tests, Outbox, Service, Settings};
use serde_json::json;
use std::time::Duration;

pub const HELP: &str = "\
USAGE: mpw notify <COMMAND> [--project <dir>] [--json]

  test [--kind needs_you|done|review_failed|ci_red|lease_expired|all]
        Send one test message of each kind (default all) to every target, straight away.
  run [--once] [--backfill] [--interval <seconds>]
        Watch the project and send notifications. The first run starts from now; with
        --backfill it sends the whole history. --once runs a single pass.
  status
        Show the targets, what was sent, and what failed.

Targets come from the environment, never from a file:
  MPW_NTFY_TOPIC [MPW_NTFY_SERVER] [MPW_NTFY_TOKEN]       ntfy (on ntfy.sh the topic is the secret)
  MPW_TELEGRAM_TOKEN and MPW_TELEGRAM_CHAT                 a Telegram bot and its chat

A message holds the event, the task id and one phrase. No code, no titles, no text.";

const BOOLEAN_FLAGS: [&str; 2] = ["--once", "--backfill"];
const DEFAULT_INTERVAL_SECONDS: u64 = 30;
const MIN_INTERVAL_SECONDS: u64 = 5;

pub fn run(items: &[String]) -> Result<String> {
    let Some((command, rest)) = items.split_first() else {
        return Ok(HELP.to_owned());
    };
    if matches!(command.as_str(), "help" | "--help" | "-h") {
        return Ok(HELP.to_owned());
    }
    let mut flags = Vec::new();
    let mut remaining = Vec::new();
    for item in rest {
        if BOOLEAN_FLAGS.contains(&item.as_str()) {
            flags.push(item.as_str());
        } else {
            remaining.push(item.clone());
        }
    }
    let mut args = Args::parse(&remaining)?;
    if args.help {
        return Ok(HELP.to_owned());
    }
    match command.as_str() {
        "test" => test(&mut args),
        "run" => watch(
            &mut args,
            flags.contains(&"--once"),
            flags.contains(&"--backfill"),
        ),
        "status" => status(&mut args),
        other => Err(usage(format!(
            "unknown notify command '{other}'; run `mpw notify --help`"
        ))),
    }
}

fn test(args: &mut Args) -> Result<String> {
    let kinds = match args.take("kind").as_deref() {
        None | Some("all") => EventKind::ALL.to_vec(),
        Some(name) => {
            vec![EventKind::parse(name).ok_or_else(|| usage(format!("unknown kind '{name}'")))?]
        }
    };
    args.positionals([])?;
    let adapters = Settings::from_env()?.adapters()?;
    let results = send_tests(&adapters, &kinds);
    let mut text = Vec::new();
    let mut values = Vec::new();
    let mut failed = 0;
    for (adapter, kind, result) in &results {
        let outcome = match result {
            Ok(()) => "sent".to_owned(),
            Err(err) => {
                failed += 1;
                format!("FAILED: {}", line(&err.to_string()))
            }
        };
        text.push(format!("{adapter}  {}  {outcome}", kind.as_str()));
        values.push(json!({
            "adapter": adapter,
            "kind": kind.as_str(),
            "ok": result.is_ok(),
            "error": result.as_ref().err().map(ToString::to_string),
        }));
    }
    text.push(if failed == 0 {
        "Check your phone: one message per kind and target.".to_owned()
    } else {
        format!("{failed} message(s) failed.")
    });
    let rendered = output(args.json, text, json!({ "results": values }))?;
    if failed > 0 {
        return Err(MpwError::Unavailable(format!(
            "{failed} test message(s) failed:\n{rendered}"
        )));
    }
    Ok(rendered)
}

fn watch(args: &mut Args, once: bool, backfill: bool) -> Result<String> {
    let session = Session::open(args)?;
    let interval = args
        .take_number("interval")?
        .unwrap_or(DEFAULT_INTERVAL_SECONDS)
        .max(MIN_INTERVAL_SECONDS);
    args.positionals([])?;
    let adapters = Settings::from_env()?.adapters()?;
    let names: Vec<&str> = adapters.iter().map(|a| a.adapter_name()).collect();
    let announce = format!("notifying through {}", names.join(" and "));
    let mut service = Service::new(
        &session.root,
        adapters,
        Outbox::open_project(&session.root)?,
    );
    if !once {
        println!("{announce}; every {interval} s. Stop with Ctrl+C.");
    }
    loop {
        match service.pass(&session.claims, backfill) {
            Ok(report) => {
                if once {
                    return output(
                        args.json,
                        vec![
                            announce,
                            if report.started {
                                "started: the log stands where it is now; nothing old is sent"
                                    .to_owned()
                            } else {
                                format!(
                                    "noticed {}, queued {}, sent {}, retrying {}, gave up {}",
                                    report.noticed,
                                    report.queued,
                                    report.sent,
                                    report.retrying,
                                    report.dead
                                )
                            },
                        ],
                        json!({
                            "started": report.started,
                            "noticed": report.noticed,
                            "queued": report.queued,
                            "sent": report.sent,
                            "retrying": report.retrying,
                            "dead": report.dead,
                        }),
                    );
                }
                if report.sent + report.retrying + report.dead > 0 || report.started {
                    println!(
                        "{}sent {}, retrying {}, gave up {}",
                        if report.started { "started; " } else { "" },
                        report.sent,
                        report.retrying,
                        report.dead
                    );
                }
            }
            Err(err) if once => return Err(err),
            Err(err) => eprintln!("pass failed: {}", line(&err.to_string())),
        }
        std::thread::sleep(Duration::from_secs(interval));
    }
}

fn status(args: &mut Args) -> Result<String> {
    let session = Session::open(args)?;
    args.positionals([])?;
    let configured = Settings::from_env()
        .and_then(|settings| settings.adapters())
        .map(|adapters| {
            adapters
                .iter()
                .map(|a| a.adapter_name().to_owned())
                .collect()
        })
        .unwrap_or_else(|_| Vec::<String>::new());
    let outbox = Outbox::open_project(&session.root)?;
    let counts = outbox.counts()?;
    let failures = outbox.failures(10)?;
    let mut text = vec![
        format!(
            "targets: {}",
            if configured.is_empty() {
                "none configured".to_owned()
            } else {
                configured.join(", ")
            }
        ),
        format!(
            "sent {}, waiting {}, gave up {}, skipped at start {}",
            counts.sent, counts.pending, counts.dead, counts.skipped
        ),
    ];
    for failure in &failures {
        text.push(format!(
            "  {} {} {} after {} attempt(s): {}",
            failure.adapter,
            failure.state,
            failure.event_id,
            failure.attempts,
            line(&failure.error)
        ));
    }
    output(
        args.json,
        text,
        json!({
            "targets": configured,
            "sent": counts.sent,
            "pending": counts.pending,
            "dead": counts.dead,
            "skipped": counts.skipped,
            "failures": failures.iter().map(|f| json!({
                "event": f.event_id, "adapter": f.adapter, "state": f.state,
                "attempts": f.attempts, "error": f.error,
            })).collect::<Vec<_>>(),
        }),
    )
}
