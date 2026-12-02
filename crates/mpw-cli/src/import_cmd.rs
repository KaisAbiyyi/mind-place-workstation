//! `mpw import notion`: a Notion export becomes records in the project's op log.

use crate::args::{usage, Args};
use crate::render::output;
use mpw_core::lanes::TaskStatus;
use mpw_core::{MpwError, Result};
use mpw_import::{run as import, Options};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const HELP: &str = "\
USAGE: mpw import notion --csv <file> --topic <project-id> [--rules <file.md>]
                         [--title <name>] [--columns <field=Header,...>]
                         [--status-map <Notion status=status,...>] [--rules-heading <text>]
                         [--allow-unresolved] [--write] [--verbose]
                         [--project <dir>] [--json]

  --csv        the CSV export of the project's Notion task database
  --topic      the project id used in keys (lowercase letters, digits, hyphens)
  --rules      the Markdown export of the Projects page; its rules become the first rules
  --columns    which header holds a field: title, id, status, prerequisites, importance,
               summary, created, completed, environment, locks
  --status-map statuses Notion uses that MPW does not know, e.g. \"Not started=ready\"
  --write      write the records; without it nothing is written (a dry run)
  --allow-unresolved
               import even when a prerequisite names no task in the export

Run the dry run first and read its report. Running it again later updates what changed.";

const BOOLEAN_FLAGS: [&str; 3] = ["--write", "--allow-unresolved", "--verbose"];

pub fn run(items: &[String]) -> Result<String> {
    let Some((source, rest)) = items.split_first() else {
        return Ok(HELP.to_owned());
    };
    if matches!(source.as_str(), "help" | "--help" | "-h") {
        return Ok(HELP.to_owned());
    }
    if source != "notion" {
        return Err(usage(format!(
            "unknown import source '{source}'; only `notion` exists. Run `mpw import --help`"
        )));
    }
    // Flags without a value are taken out first, before the value-taking parser sees them.
    let mut flags = Vec::new();
    let mut remaining = Vec::new();
    let mut after_separator = false;
    for item in rest {
        if item == "--" {
            after_separator = true;
        }
        if !after_separator && BOOLEAN_FLAGS.contains(&item.as_str()) {
            flags.push(item.as_str());
        } else {
            remaining.push(item.clone());
        }
    }
    let mut args = Args::parse(&remaining)?;
    if args.help {
        return Ok(HELP.to_owned());
    }
    let write = flags.contains(&"--write");
    let allow_unresolved = flags.contains(&"--allow-unresolved");
    let verbose = flags.contains(&"--verbose");

    let csv = PathBuf::from(args.require("csv")?);
    let topic = args.require("topic")?;
    let rules = args.take("rules").map(PathBuf::from);
    let rules_heading = args.take("rules-heading");
    let topic_title = args.take("title");
    let columns = pairs(args.take("columns"), "--columns")?;
    let status_map = pairs(args.take("status-map"), "--status-map")?
        .into_iter()
        .map(|(source, status)| {
            TaskStatus::parse(&status)
                .map(|status| (source.to_lowercase(), status))
                .ok_or_else(|| usage(format!("--status-map: '{status}' is not a status")))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let root = match args.take("project") {
        Some(dir) => PathBuf::from(dir),
        None => std::env::current_dir()
            .map_err(|err| MpwError::Unavailable(format!("current directory: {err}")))?,
    };
    args.positionals([])?;

    let report = import(&Options {
        root,
        topic,
        topic_title,
        csv,
        rules,
        rules_heading,
        columns,
        status_map,
        allow_unresolved,
        write,
        now_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64),
    })?;
    let lines = report.summary(verbose);
    if write && !report.errors.is_empty() {
        return Err(MpwError::ContractViolation(format!(
            "nothing was imported:\n{}",
            lines.join("\n")
        )));
    }
    output(args.json, lines, report.to_json())
}

/// `a=b,c=d` as pairs. Values may not contain commas.
fn pairs(value: Option<String>, flag: &str) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for part in value.iter().flat_map(|text| text.split(',')) {
        let (name, wanted) = part
            .split_once('=')
            .filter(|(name, wanted)| !name.trim().is_empty() && !wanted.trim().is_empty())
            .ok_or_else(|| {
                usage(format!(
                    "{flag} expects name=value pairs separated by commas"
                ))
            })?;
        if map
            .insert(name.trim().to_owned(), wanted.trim().to_owned())
            .is_some()
        {
            return Err(usage(format!("{flag}: '{}' is given twice", name.trim())));
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_are_read_and_checked() {
        let map = pairs(Some("status=State, id = Code".into()), "--columns").unwrap();
        assert_eq!(map["status"], "State");
        assert_eq!(map["id"], "Code");
        assert!(pairs(None, "--columns").unwrap().is_empty());
        for bad in ["status", "status=", "=x", "a=b,a=c"] {
            assert!(pairs(Some(bad.into()), "--columns").is_err(), "{bad}");
        }
    }
}
