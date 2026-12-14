//! Running commands: argv templates, a wall-clock limit, output captured to files.

use mpw_core::{MpwError, Result};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(25);

/// Values for `{name}` placeholders in argv templates.
pub type Vars = BTreeMap<&'static str, String>;

/// Replaces every `{name}` in each element. A placeholder with no value is an error so a typo
/// in the experiment file stops the run instead of reaching the agent as literal text.
pub fn expand(template: &[String], vars: &Vars) -> Result<Vec<String>> {
    template.iter().map(|item| expand_one(item, vars)).collect()
}

pub fn expand_one(item: &str, vars: &Vars) -> Result<String> {
    let mut out = String::with_capacity(item.len());
    let mut rest = item;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return Ok(out);
        };
        let name = &after[..close];
        if !is_name(name) {
            // Not a placeholder (JSON, a shell brace): keep the brace and look further on.
            out.push('{');
            rest = after;
            continue;
        }
        match vars.get(name) {
            Some(value) => out.push_str(value),
            None => {
                return Err(MpwError::InvalidInput(format!(
                    "unknown or unset placeholder '{{{name}}}' in '{item}'"
                )))
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
}

/// Names of the placeholders `template` uses.
pub fn placeholders(template: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for item in template {
        let mut rest = item.as_str();
        while let Some(open) = rest.find('{') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('}') else { break };
            let name = &after[..close];
            if is_name(name) && !found.iter().any(|seen| seen == name) {
                found.push(name.to_owned());
            }
            rest = &after[close + 1..];
        }
    }
    found
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    /// Killed by a signal, or no code available.
    Signal,
    TimedOut,
}

impl Exit {
    pub fn success(&self) -> bool {
        matches!(self, Self::Code(0))
    }

    pub fn code(&self) -> Option<i32> {
        match self {
            Self::Code(code) => Some(*code),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct Outcome {
    pub exit: Exit,
    pub elapsed: Duration,
    pub stdout: PathBuf,
    pub stderr: PathBuf,
}

/// Environment applied to every command the harness starts.
#[derive(Clone, Debug, Default)]
pub struct Env {
    pub set: BTreeMap<String, String>,
    pub remove: Vec<String>,
}

fn io_error(context: &str, err: &std::io::Error) -> MpwError {
    MpwError::Unavailable(format!("{context}: {err}"))
}

/// What to run, where, and for how long.
pub struct Job<'a> {
    pub argv: &'a [String],
    pub cwd: &'a Path,
    pub env: &'a Env,
    pub limit: Duration,
    /// Standard output and error go to `<log>.out` and `<log>.err`.
    pub log: &'a Path,
    /// File fed to the command's standard input (none: closed).
    pub stdin: Option<&'a Path>,
}

/// Runs the job, killing it when the limit passes.
pub fn run(job: &Job) -> Result<Outcome> {
    let Job {
        argv,
        cwd,
        env,
        limit,
        log,
        stdin,
    } = *job;
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| MpwError::InvalidInput("empty command".into()))?;
    let stdout = log.with_extension("out");
    let stderr = log.with_extension("err");
    if let Some(parent) = stdout.parent() {
        std::fs::create_dir_all(parent).map_err(|err| io_error("create log directory", &err))?;
    }
    let out = File::create(&stdout).map_err(|err| io_error("create stdout log", &err))?;
    let err = File::create(&stderr).map_err(|err| io_error("create stderr log", &err))?;
    let input = match stdin {
        Some(path) => {
            Stdio::from(File::open(path).map_err(|err| io_error("open stdin file", &err))?)
        }
        None => Stdio::null(),
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(input)
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    for name in &env.remove {
        command.env_remove(name);
    }
    command.envs(&env.set);
    // Its own process group, so a timeout can stop everything it started.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let started = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|err| io_error(&format!("start '{program}'"), &err))?;
    let exit = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                break status.code().map_or(Exit::Signal, Exit::Code);
            }
            Ok(None) if started.elapsed() >= limit => {
                kill_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                break Exit::TimedOut;
            }
            Ok(None) => std::thread::sleep(POLL),
            Err(err) => return Err(io_error("wait for command", &err)),
        }
    };
    Ok(Outcome {
        exit,
        elapsed: started.elapsed(),
        stdout,
        stderr,
    })
}

/// Stops a process and everything it started. Killing only the direct child leaves the real
/// work running when the command is a wrapper (`npm.cmd` starts `cmd.exe`, which starts
/// `node`): the orphans keep running, hold files open and never write their logs.
fn kill_tree(pid: u32) {
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-9", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    #[cfg(not(any(windows, unix)))]
    let _ = pid;
}

/// Runs `git` in `cwd` and returns its standard output.
pub fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| io_error("start git", &err))?;
    if !output.status.success() {
        return Err(MpwError::Unavailable(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Runs `git` and reports only whether it succeeded.
pub fn git_ok(cwd: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&'static str, &str)]) -> Vars {
        pairs.iter().map(|(k, v)| (*k, (*v).to_owned())).collect()
    }

    #[test]
    fn expands_known_placeholders_and_rejects_unknown() {
        let values = vars(&[("worktree", "/w"), ("task_id", "pr-3")]);
        let template = vec!["--dir={worktree}".to_owned(), "{task_id}".to_owned()];
        assert_eq!(expand(&template, &values).unwrap(), ["--dir=/w", "pr-3"]);
        let err = expand(&["{missing}".to_owned()], &values).unwrap_err();
        assert!(err.to_string().contains("missing"));
        // A brace that is not a placeholder (JSON, for example) passes through.
        assert_eq!(expand_one("{ not closed", &values).unwrap(), "{ not closed");
    }

    #[test]
    fn lists_placeholders_once() {
        let found = placeholders(&[
            "{a}-{b}".to_owned(),
            "{a}".to_owned(),
            "{\"k\":1}".to_owned(),
        ]);
        assert_eq!(found, ["a", "b"]);
    }

    #[test]
    fn a_timeout_stops_what_the_command_started_too() {
        let dir = tempfile::tempdir().unwrap();
        // A wrapper that starts a long-running program and waits for it, like npm.cmd.
        #[cfg(windows)]
        let argv = {
            let source = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap())
                .join(r"System32\PING.EXE");
            let copy = dir.path().join("grandchild.exe");
            std::fs::copy(source, &copy).unwrap();
            vec![
                "cmd.exe".to_owned(),
                "/c".to_owned(),
                format!("{} -n 60 127.0.0.1 & echo done", copy.display()),
            ]
        };
        #[cfg(not(windows))]
        let argv = {
            let copy = dir.path().join("grandchild");
            std::fs::copy("/bin/sleep", &copy).unwrap();
            vec![
                "sh".to_owned(),
                "-c".to_owned(),
                format!("{} 60; echo done", copy.display()),
            ]
        };
        let outcome = run(&Job {
            argv: &argv,
            cwd: dir.path(),
            env: &Env::default(),
            limit: Duration::from_secs(2),
            log: &dir.path().join("job"),
            stdin: None,
        })
        .unwrap();
        assert_eq!(outcome.exit, Exit::TimedOut);
        std::thread::sleep(Duration::from_millis(500));
        let left = crate::stray::stop_under(dir.path());
        assert!(left.is_empty(), "still running after the timeout: {left:?}");
    }
}
