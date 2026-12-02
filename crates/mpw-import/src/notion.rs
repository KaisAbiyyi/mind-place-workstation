//! Reading a Notion task database export: which column is which, and what the values mean.
//!
//! Column names follow the *Mind Place · Execution Tasks* board (`Task ID`, `Status`,
//! `Prerequisites`, `Environment`, `Resource Locks`) with a few common aliases. Any column can
//! be chosen by hand. Values that cannot be understood are reported, never guessed.

use crate::csv::Record;
use mpw_core::lanes::TaskStatus;
use mpw_core::{MpwError, Result};
use std::collections::{BTreeMap, BTreeSet};

/// The fields the importer knows, with the header names it looks for (compared without case).
pub const FIELDS: &[(&str, &[&str])] = &[
    ("title", &["name", "title", "task", "task name"]),
    ("id", &["task id", "id", "code", "key"]),
    ("status", &["status", "state"]),
    (
        "prerequisites",
        &[
            "prerequisites",
            "prerequisite",
            "depends on",
            "dependencies",
            "blocked by",
        ],
    ),
    ("importance", &["importance", "priority"]),
    ("summary", &["summary", "description", "goal"]),
    ("created", &["created", "created time", "created at"]),
    (
        "completed",
        &["completed", "completed at", "completed time", "done date"],
    ),
    ("environment", &["environment", "env"]),
    ("locks", &["resource locks", "resource lock", "locks"]),
];

/// Which CSV column holds each field.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Columns {
    pub index: BTreeMap<&'static str, usize>,
    pub header: BTreeMap<&'static str, String>,
    /// Header names that no field uses.
    pub ignored: Vec<String>,
}

fn invalid(message: impl Into<String>) -> MpwError {
    MpwError::InvalidInput(message.into())
}

/// Finds the columns. `overrides` maps a field name to the exact header to use.
pub fn detect(header: &Record, overrides: &BTreeMap<String, String>) -> Result<Columns> {
    let names: Vec<String> = header
        .fields
        .iter()
        .map(|f| f.trim().to_lowercase())
        .collect();
    let mut columns = Columns::default();
    for key in overrides.keys() {
        if !FIELDS.iter().any(|(field, _)| field == key) {
            let known: Vec<&str> = FIELDS.iter().map(|(field, _)| *field).collect();
            return Err(invalid(format!(
                "unknown field '{key}' in --columns; fields: {}",
                known.join(", ")
            )));
        }
    }
    for (field, aliases) in FIELDS {
        let found = match overrides.get(*field) {
            Some(wanted) => {
                let wanted = wanted.trim().to_lowercase();
                let position = names.iter().position(|name| *name == wanted);
                Some(position.ok_or_else(|| {
                    invalid(format!(
                        "--columns {field}={wanted}: no such column in the CSV"
                    ))
                })?)
            }
            None => aliases
                .iter()
                .find_map(|alias| names.iter().position(|name| name == alias)),
        };
        if let Some(position) = found {
            if let Some((other, _)) = columns.index.iter().find(|(_, taken)| **taken == position) {
                return Err(invalid(format!(
                    "column {:?} is chosen for both '{other}' and '{field}'",
                    header.fields[position]
                )));
            }
            columns.index.insert(field, position);
            columns
                .header
                .insert(field, header.fields[position].trim().to_owned());
        }
    }
    if !columns.index.contains_key("title") {
        return Err(invalid(
            "no title column: expected one of Name, Title, Task, or choose it with --columns title=<header>",
        ));
    }
    let used: BTreeSet<usize> = columns.index.values().copied().collect();
    columns.ignored = header
        .fields
        .iter()
        .enumerate()
        .filter(|(position, _)| !used.contains(position))
        .map(|(_, name)| name.trim().to_owned())
        .collect();
    Ok(columns)
}

/// What one CSV row says about a task, before it is checked.
#[derive(Clone, Debug)]
pub struct SourceTask {
    /// Position among the CSV records; the header is 0.
    pub record: usize,
    pub raw: String,
    pub id: Option<String>,
    pub title: String,
    pub status: Option<String>,
    pub prerequisites: String,
    pub importance: Option<String>,
    pub summary: Option<String>,
    pub created: Option<String>,
    pub completed: Option<String>,
    pub environment: Option<String>,
    pub locks: Option<String>,
}

/// Text without control characters, trimmed; `None` when nothing is left.
pub fn clean(value: &str) -> Option<String> {
    let text: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

pub fn read_tasks(records: &[Record], columns: &Columns) -> Vec<SourceTask> {
    let cell = |record: &Record, field: &str| -> Option<String> {
        columns
            .index
            .get(field)
            .and_then(|position| record.fields.get(*position))
            .and_then(|value| clean(value))
    };
    records
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(number, record)| {
            // A row without a title is an empty row, not a task.
            let title = cell(record, "title")?;
            Some(SourceTask {
                record: number,
                raw: record.raw.clone(),
                id: cell(record, "id"),
                title,
                status: cell(record, "status"),
                prerequisites: columns
                    .index
                    .get("prerequisites")
                    .and_then(|position| record.fields.get(*position))
                    .cloned()
                    .unwrap_or_default(),
                importance: cell(record, "importance"),
                summary: cell(record, "summary"),
                created: cell(record, "created"),
                completed: cell(record, "completed"),
                environment: cell(record, "environment"),
                locks: cell(record, "locks"),
            })
        })
        .collect()
}

/// Statuses spelled differently in Notion that mean one thing here, besides the
/// [`TaskStatus`] names. Anything else needs `--status-map`.
fn default_status(value: &str) -> Option<TaskStatus> {
    match value {
        "in review" => Some(TaskStatus::Review),
        "complete" | "completed" => Some(TaskStatus::Done),
        _ => None,
    }
}

pub fn parse_status(value: &str, map: &BTreeMap<String, TaskStatus>) -> Option<TaskStatus> {
    let lowered = value.trim().to_lowercase();
    map.get(&lowered)
        .copied()
        .or_else(|| TaskStatus::parse(value))
        .or_else(|| default_status(&lowered))
}

/// `P0`..`P3` and `High`/`Medium`/`Low` become 4..1; a number stays as it is.
pub fn parse_importance(value: &str) -> Option<f64> {
    let lowered = value.trim().to_lowercase();
    if let Ok(number) = lowered.parse::<f64>() {
        return number.is_finite().then_some(number);
    }
    match lowered.as_str() {
        "p0" | "critical" | "urgent" => Some(4.0),
        "p1" | "high" => Some(3.0),
        "p2" | "medium" => Some(2.0),
        "p3" | "low" => Some(1.0),
        _ => None,
    }
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// `2026-12-01`, `2026-12-01T10:00:00Z` or `December 1, 2026 4:30 PM`, as `YYYY-MM-DD`.
pub fn parse_date(value: &str) -> Option<String> {
    let text = value.trim();
    let iso = text.get(..10).filter(|head| {
        let bytes = head.as_bytes();
        bytes[4] == b'-'
            && bytes[7] == b'-'
            && head.replace('-', "").bytes().all(|b| b.is_ascii_digit())
    });
    let (year, month, day) = match iso {
        Some(head) => (
            head[..4].parse().ok()?,
            head[5..7].parse().ok()?,
            head[8..10].parse().ok()?,
        ),
        None => {
            let mut words = text.split([' ', ',']).filter(|word| !word.is_empty());
            let name = words.next()?.to_lowercase();
            let month = MONTHS
                .iter()
                .position(|full| *full == name || full[..3] == name)?
                as u32
                + 1;
            let day: u32 = words.next()?.parse().ok()?;
            let year: u32 = words.next()?.parse().ok()?;
            (year, month, day)
        }
    };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let longest = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    (year >= 1970 && (1..=longest).contains(&day)).then(|| format!("{year:04}-{month:02}-{day:02}"))
}

/// Removes Notion's `(https://www.notion.so/...)` link groups from a relation cell.
pub fn strip_links(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut rest = cell;
    while let Some(start) = rest.find("(http") {
        out.push_str(&rest[..start]);
        match rest[start..].find(')') {
            Some(end) => rest = &rest[start + end + 1..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether `token` looks like a task code: starts with a capital letter, has a hyphen and a
/// digit, and uses only letters, digits and hyphens (`MPW-WP03`, `MP-R1-WP04`).
fn looks_like_id(token: &str) -> bool {
    token.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && token.contains('-')
        && token.chars().any(|c| c.is_ascii_digit())
        && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !token.ends_with('-')
}

/// The task codes named in `text`, in order, without repeats.
pub fn id_tokens(text: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|token| looks_like_id(token))
        .filter(|token| seen.insert((*token).to_owned()))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(names: &[&str]) -> Record {
        Record {
            fields: names.iter().map(|n| (*n).to_owned()).collect(),
            raw: names.join(","),
        }
    }

    #[test]
    fn finds_columns_by_alias_and_reports_the_rest() {
        let columns = detect(
            &header(&[
                "Name",
                "Task ID",
                "Status",
                "Prerequisites",
                "Claim Owner",
                "Environment",
            ]),
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(columns.index["title"], 0);
        assert_eq!(columns.index["prerequisites"], 3);
        assert_eq!(columns.ignored, ["Claim Owner"]);
        assert_eq!(columns.header["id"], "Task ID");
    }

    #[test]
    fn columns_can_be_chosen_and_mistakes_are_refused() {
        let overrides: BTreeMap<String, String> = [("status".to_owned(), "Lane".to_owned())]
            .into_iter()
            .collect();
        let columns = detect(&header(&["Title", "Lane", "Status"]), &overrides).unwrap();
        assert_eq!(columns.index["status"], 1);
        let missing: BTreeMap<String, String> = [("status".to_owned(), "Nope".to_owned())]
            .into_iter()
            .collect();
        assert!(detect(&header(&["Title"]), &missing).is_err());
        let unknown: BTreeMap<String, String> = [("colour".to_owned(), "x".to_owned())]
            .into_iter()
            .collect();
        assert!(detect(&header(&["Title"]), &unknown).is_err());
        assert!(
            detect(&header(&["Status"]), &BTreeMap::new()).is_err(),
            "no title column"
        );
        let twice: BTreeMap<String, String> =
            [("id".to_owned(), "Name".to_owned())].into_iter().collect();
        assert!(
            detect(&header(&["Name"]), &twice).is_err(),
            "one column, two fields"
        );
    }

    #[test]
    fn statuses_importance_and_dates_have_one_meaning_or_none() {
        let map: BTreeMap<String, TaskStatus> = [("not started".to_owned(), TaskStatus::Backlog)]
            .into_iter()
            .collect();
        assert_eq!(
            parse_status("In Progress", &map),
            Some(TaskStatus::InProgress)
        );
        assert_eq!(parse_status("In review", &map), Some(TaskStatus::Review));
        assert_eq!(parse_status("Not started", &map), Some(TaskStatus::Backlog));
        assert_eq!(parse_status("Someday", &map), None);

        assert_eq!(parse_importance("3"), Some(3.0));
        assert_eq!(parse_importance("P1"), Some(3.0));
        assert_eq!(parse_importance("Low"), Some(1.0));
        assert_eq!(parse_importance("whenever"), None);
        assert_eq!(parse_importance("NaN"), None);

        assert_eq!(parse_date("2026-12-01"), Some("2026-12-01".into()));
        assert_eq!(
            parse_date("2026-12-01T10:00:00Z"),
            Some("2026-12-01".into())
        );
        assert_eq!(
            parse_date("December 1, 2026 4:30 PM"),
            Some("2026-12-01".into())
        );
        assert_eq!(parse_date("Dec 31, 2026"), Some("2026-12-31".into()));
        assert_eq!(parse_date("February 30, 2026"), None);
        assert_eq!(parse_date("2026-13-01"), None);
        assert_eq!(parse_date("tomorrow"), None);
    }

    #[test]
    fn relation_cells_lose_their_links_and_keep_their_codes() {
        let cell = "MPW-WP03 · Store, projection (https://www.notion.so/MPW-WP03-abc), \
                    MP-R1-WP04 · Curated (repo Mind Place) (https://www.notion.so/x-1), MPW-WP03";
        let text = strip_links(cell);
        assert!(!text.contains("notion.so"));
        assert_eq!(id_tokens(&text), ["MPW-WP03", "MP-R1-WP04"]);
        assert!(id_tokens("v1 and CNF-dialect and HTTP/2").is_empty());
        assert_eq!(strip_links("a (https://x"), "a ");
    }
}
