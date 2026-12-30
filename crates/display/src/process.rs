//! Own a subprocess and the children it starts in its process group.

use std::io;
use std::process::ExitStatus;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process_group};
use tokio::process::{Child, Command};

pub struct ChildGroup {
    pub child: Child,
    group: Pid,
}

impl ChildGroup {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        let child = command.process_group(0).kill_on_drop(true).spawn()?;
        let group = child
            .id()
            .and_then(|id| Pid::from_raw(id as i32))
            .expect("a newly spawned child has a process ID");
        Ok(Self { child, group })
    }

    pub fn terminate(&self) {
        let _ = kill_process_group(self.group, Signal::TERM);
    }

    pub async fn kill(&mut self, timeout: Duration) -> bool {
        let _ = kill_process_group(self.group, Signal::KILL);
        tokio::time::timeout(timeout, self.child.wait())
            .await
            .is_ok_and(|result| result.is_ok())
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait().await
    }
}

impl Drop for ChildGroup {
    fn drop(&mut self) {
        // The leader may already have exited while a child still owns the display.
        let _ = kill_process_group(self.group, Signal::KILL);
    }
}
