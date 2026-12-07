//! A small option parser for the `task` and `rule` commands.

use mpw_core::{MpwError, Result};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub struct Args {
    words: Vec<String>,
    options: BTreeMap<String, String>,
    flags: std::collections::BTreeSet<String>,
    pub json: bool,
    pub help: bool,
    pub print: bool,
}

pub fn usage(message: impl Into<String>) -> MpwError {
    MpwError::InvalidInput(message.into())
}

impl Args {
    /// Accepts `--name value` and `--name=value`. Everything after `--` is positional.
    pub fn parse(items: &[String]) -> Result<Self> {
        Self::parse_with_flags(items, &[])
    }

    /// Like [`Args::parse`], additionally recognizing the named boolean `--flag` options.
    pub fn parse_with_flags(items: &[String], bool_flags: &[&str]) -> Result<Self> {
        let mut args = Self::default();
        let mut items = items.iter();
        while let Some(item) = items.next() {
            match item.as_str() {
                "--" => args.words.extend(items.by_ref().cloned()),
                "--json" => args.json = true,
                "--print" => args.print = true,
                "--help" | "-h" => args.help = true,
                _ => {
                    let Some(option) = item.strip_prefix("--") else {
                        args.words.push(item.clone());
                        continue;
                    };
                    if bool_flags.contains(&option) {
                        args.flags.insert(option.to_owned());
                        continue;
                    }
                    let (name, value) = match option.split_once('=') {
                        Some((name, value)) => (name, value.to_owned()),
                        None => {
                            let value = items
                                .next()
                                .filter(|value| !value.starts_with("--"))
                                .ok_or_else(|| usage(format!("--{option} needs a value")))?;
                            (option, value.clone())
                        }
                    };
                    if args.options.insert(name.to_owned(), value).is_some() {
                        return Err(usage(format!("--{name} was given twice")));
                    }
                }
            }
        }
        Ok(args)
    }

    pub fn take_flag(&mut self, name: &str) -> bool {
        self.flags.remove(name)
    }

    pub fn take(&mut self, name: &str) -> Option<String> {
        self.options.remove(name)
    }

    pub fn require(&mut self, name: &str) -> Result<String> {
        self.take(name)
            .ok_or_else(|| usage(format!("--{name} is required")))
    }

    pub fn take_number(&mut self, name: &str) -> Result<Option<u64>> {
        self.take(name)
            .map(|value| {
                value
                    .parse()
                    .map_err(|_| usage(format!("--{name} must be a whole number")))
            })
            .transpose()
    }

    /// Ends option reading and returns exactly the positional values named by `names`.
    /// Call after every option the command knows has been taken.
    pub fn positionals<const N: usize>(&mut self, names: [&str; N]) -> Result<[String; N]> {
        self.no_more_options()?;
        let words = std::mem::take(&mut self.words);
        words.try_into().map_err(|words: Vec<String>| {
            let expected = if N == 0 {
                "no positional arguments".to_owned()
            } else {
                format!("<{}>", names.join("> <"))
            };
            usage(format!(
                "expected {expected}, got {} (quote text that has spaces)",
                words.len()
            ))
        })
    }

    /// Like [`Args::positionals`] for a command with at most one positional value.
    pub fn optional_positional(&mut self, name: &str) -> Result<Option<String>> {
        self.no_more_options()?;
        let mut words = std::mem::take(&mut self.words);
        if words.len() > 1 {
            return Err(usage(format!("expected at most <{name}>")));
        }
        Ok(words.pop())
    }

    fn no_more_options(&self) -> Result<()> {
        match self.options.keys().next() {
            Some(name) => Err(usage(format!("unknown option --{name}"))),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(items: &[&str]) -> Result<Args> {
        Args::parse(&items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn reads_options_positionals_and_the_separator() {
        let mut args =
            parse(&["a", "--owner", "me", "--reason=--x", "--json", "--", "--b"]).unwrap();
        assert!(args.json);
        assert_eq!(args.require("owner").unwrap(), "me");
        assert_eq!(args.require("reason").unwrap(), "--x");
        assert_eq!(args.positionals(["x", "y"]).unwrap(), ["a", "--b"]);
    }

    #[test]
    fn rejects_missing_values_repeats_and_unknown_options() {
        assert!(parse(&["--owner"]).is_err());
        assert!(parse(&["--owner", "--json"]).is_err());
        assert!(parse(&["--owner", "a", "--owner=b"]).is_err());
        assert!(parse(&["--nope", "1"]).unwrap().positionals([]).is_err());
        assert!(parse(&["a", "b"]).unwrap().positionals(["task"]).is_err());
    }
}
