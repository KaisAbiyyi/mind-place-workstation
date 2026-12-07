use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

/// The start stamp prevents a recycled PID from retaining a worktree.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(crate) struct Identity {
    pid: u32,
    started: u64,
}

impl Identity {
    pub(crate) fn observe(pid: u32) -> Option<Self> {
        let mut system = System::new();
        let key = Pid::from_u32(pid);
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[key]),
            true,
            ProcessRefreshKind::nothing(),
        );
        let process = system.process(key)?;
        (!matches!(
            process.status(),
            ProcessStatus::Zombie | ProcessStatus::Dead
        ))
        .then_some(Self {
            pid,
            started: process.start_time(),
        })
    }

    pub(crate) fn is_alive(self) -> bool {
        Self::observe(self.pid).is_some_and(|current| current.started == self.started)
    }
}
