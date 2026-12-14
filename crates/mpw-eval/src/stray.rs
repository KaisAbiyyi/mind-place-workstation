//! Processes an agent left running from its own checkout. A test binary or daemon that is
//! still alive locks its executable on Windows, so the oracle cannot rebuild it (`LNK1104`)
//! and the checkout cannot be removed. Only processes whose executable lies inside the given
//! directory are stopped; nothing outside the trial checkout is touched.

use std::path::Path;

/// Stops every process whose executable lies inside `dir`. Returns their process ids, for the
/// raw data. Best effort: a process that cannot be listed or stopped is left alone.
pub fn stop_under(dir: &Path) -> Vec<u32> {
    let Ok(dir) = dir.canonicalize() else {
        return Vec::new();
    };
    imp::stop_under(&dir)
}

#[cfg(windows)]
mod imp {
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// Lists processes through CIM and stops the ones under `dir`. The directory goes in an
    /// environment variable, never into the script text.
    const SCRIPT: &str = "$prefix = $env:MPW_EVAL_STRAY_DIR; \
        Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and \
        $_.ExecutablePath.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase) } | \
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue; \
        $_.ProcessId }";

    pub fn stop_under(dir: &Path) -> Vec<u32> {
        let mut prefix = dir.to_string_lossy().into_owned();
        if let Some(plain) = prefix.strip_prefix(r"\\?\") {
            prefix = plain.to_owned();
        }
        if !prefix.ends_with('\\') {
            prefix.push('\\');
        }
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .env("MPW_EVAL_STRAY_DIR", &prefix)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let Ok(output) = output else {
            return Vec::new();
        };
        let stopped: Vec<u32> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect();
        if !stopped.is_empty() {
            // Stop-Process returns before the handles are closed.
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        stopped
    }
}

#[cfg(unix)]
mod imp {
    use std::path::Path;

    pub fn stop_under(dir: &Path) -> Vec<u32> {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        let mut stopped = Vec::new();
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            let Ok(exe) = std::fs::read_link(entry.path().join("exe")) else {
                continue;
            };
            if exe.starts_with(dir)
                && std::process::Command::new("kill")
                    .args(["-9", &pid.to_string()])
                    .status()
                    .is_ok_and(|status| status.success())
            {
                stopped.push(pid);
            }
        }
        stopped
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    pub fn stop_under(_dir: &std::path::Path) -> Vec<u32> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// A copy of a long-running system program inside `dir`, so its executable lies there.
    fn spawn_copy(dir: &Path) -> std::process::Child {
        #[cfg(windows)]
        let (source, name, args) = (
            std::path::PathBuf::from(std::env::var("SystemRoot").unwrap())
                .join(r"System32\PING.EXE"),
            "ping-copy.exe",
            vec!["-n", "60", "127.0.0.1"],
        );
        #[cfg(not(windows))]
        let (source, name, args) = (
            std::path::PathBuf::from("/bin/sleep"),
            "sleep-copy",
            vec!["60"],
        );
        let copy = dir.join(name);
        std::fs::copy(&source, &copy).unwrap();
        // Another test thread that forks while the copy is still open for writing holds that
        // handle until it execs, so `exec` of the copy can fail with `ETXTBSY` on Linux. The
        // window is short: try again.
        for _ in 0..50 {
            match Command::new(&copy)
                .args(&args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => return child,
                Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) => panic!("start {}: {err}", copy.display()),
            }
        }
        panic!("{} stayed busy", copy.display())
    }

    #[test]
    fn stops_only_processes_started_from_inside_the_directory() {
        let inside = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut stray = spawn_copy(inside.path());
        let mut other = spawn_copy(outside.path());

        let stopped = stop_under(inside.path());
        assert_eq!(stopped, vec![stray.id()]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while stray.try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "the stray process is still running"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(
            other.try_wait().unwrap().is_none(),
            "a process outside was stopped"
        );
        let _ = other.kill();
        let _ = other.wait();
    }

    #[test]
    fn a_missing_directory_stops_nothing() {
        let gone = tempfile::tempdir().unwrap().path().join("never");
        assert!(stop_under(&gone).is_empty());
    }
}
