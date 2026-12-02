//! A small CSV reader for Notion exports (RFC 4180: quoted fields, doubled quotes, line
//! breaks inside quotes). Every record keeps its raw text, which becomes the evidence of
//! the nodes made from it.

use mpw_core::{MpwError, Result};

/// Largest file the importer reads.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_RECORDS: usize = 20_000;

/// One CSV record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pub fields: Vec<String>,
    /// The record exactly as it appears in the file, without its line end.
    pub raw: String,
}

fn invalid(message: impl Into<String>) -> MpwError {
    MpwError::InvalidInput(message.into())
}

/// Ends a record: `span` is its text in `text`. A blank line is not a record.
fn finish(
    text: &str,
    span: std::ops::Range<usize>,
    fields: &mut Vec<String>,
    records: &mut Vec<Record>,
) -> Result<()> {
    let raw = text[span].trim_end_matches(['\r', '\n']).to_owned();
    if raw.is_empty() && fields.len() == 1 && fields[0].is_empty() {
        fields.clear();
        return Ok(());
    }
    if records.len() >= MAX_RECORDS {
        return Err(invalid(format!("more than {MAX_RECORDS} CSV records")));
    }
    records.push(Record {
        fields: std::mem::take(fields),
        raw,
    });
    Ok(())
}

/// Parses `text`. The first record is the header. Blank lines are skipped, and every record
/// must have as many fields as the header.
pub fn parse(text: &str) -> Result<Vec<Record>> {
    if text.len() > MAX_BYTES {
        return Err(invalid(format!("the CSV is larger than {MAX_BYTES} bytes")));
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut records: Vec<Record> = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut quoted_field = false;
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, character)) = chars.next() {
        if in_quotes {
            match character {
                '"' if chars.peek().is_some_and(|(_, next)| *next == '"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => in_quotes = false,
                other => field.push(other),
            }
            continue;
        }
        match character {
            '"' if field.is_empty() && !quoted_field => {
                in_quotes = true;
                quoted_field = true;
            }
            ',' => {
                fields.push(std::mem::take(&mut field));
                quoted_field = false;
            }
            '\r' | '\n' => {
                if character == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
                    chars.next();
                }
                fields.push(std::mem::take(&mut field));
                quoted_field = false;
                finish(text, start..index, &mut fields, &mut records)?;
                start = chars.peek().map_or(text.len(), |(next, _)| *next);
            }
            other => field.push(other),
        }
    }
    if in_quotes {
        return Err(invalid("the CSV ends inside a quoted field"));
    }
    if start < text.len() || !field.is_empty() || !fields.is_empty() {
        fields.push(field);
        finish(text, start..text.len(), &mut fields, &mut records)?;
    }
    let Some(header) = records.first() else {
        return Err(invalid("the CSV is empty"));
    };
    let width = header.fields.len();
    for (number, record) in records.iter().enumerate() {
        if record.fields.len() != width {
            return Err(invalid(format!(
                "CSV record {number} has {} fields, the header has {width}",
                record.fields.len()
            )));
        }
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Vec<Vec<String>> {
        parse(text).unwrap().into_iter().map(|r| r.fields).collect()
    }

    #[test]
    fn reads_quotes_commas_and_line_breaks_inside_fields() {
        let parsed = rows("a,b\r\n\"x, y\",\"he said \"\"hi\"\"\"\n\"two\nlines\",z\n");
        assert_eq!(
            parsed,
            [
                vec!["a", "b"],
                vec!["x, y", "he said \"hi\""],
                vec!["two\nlines", "z"],
            ]
        );
    }

    #[test]
    fn keeps_the_raw_text_of_each_record() {
        let records = parse("a,b\n\"x, y\",\"q\nr\"\nlast,row").unwrap();
        assert_eq!(records[1].raw, "\"x, y\",\"q\nr\"");
        assert_eq!(records[2].raw, "last,row");
    }

    #[test]
    fn skips_blank_lines_and_a_byte_order_mark() {
        assert_eq!(
            rows("\u{feff}a,b\n\n1,2\n\n"),
            [vec!["a", "b"], vec!["1", "2"]]
        );
        assert_eq!(rows("a,b\n,\n"), [vec!["a", "b"], vec!["", ""]]);
    }

    #[test]
    fn rejects_a_ragged_or_unterminated_file() {
        assert!(parse("a,b\n1\n").is_err());
        assert!(parse("a,b\n1,\"2\n").is_err());
        assert!(parse("").is_err());
        assert!(parse(&"x".repeat(MAX_BYTES + 1)).is_err());
    }
}
