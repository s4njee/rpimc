//! Runs `rpimc-xsfs` (crates/xsfs), which mounts one export of an xsfs server.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::Share;

/// Longer than one attempt to connect to each address of a server.
const START_TIMEOUT: Duration = Duration::from_secs(25);
/// How long a session gets to leave by itself once its stdin closes.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug)]
pub struct Tools {
    /// The `rpimc-xsfs` program.
    pub program: PathBuf,
    /// The folder with this machine's ca.pem, client.pem and client.key.
    pub certificates: PathBuf,
}

impl Tools {
    /// Whether this machine has been admitted to a server. Without a
    /// certificate xsfs shares are left alone.
    pub fn ready(&self) -> bool {
        self.program.is_file() && self.certificates.join("client.key").is_file()
    }

    fn command(&self, share: &Share) -> Command {
        let mut command = Command::new(&self.program);
        command.arg("--certificates").arg(&self.certificates).args([
            "--name",
            &share.host,
            "--export",
            &share.remote,
        ]);
        for address in &share.addresses {
            command.arg("--address").arg(address.to_string());
        }
        command.kill_on_drop(true);
        command
    }

    /// Whether the server lets us in and has the export; mounts nothing.
    pub async fn check(&self, share: &Share) -> Result<(), String> {
        let out = self
            .command(share)
            .arg("--check")
            .stdin(Stdio::null())
            .output();
        let out = tokio::time::timeout(START_TIMEOUT, out)
            .await
            .map_err(|_| "no answer in time".to_owned())?
            .map_err(|e| self.not_started(&e))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    /// Mounts the share at `target`, a folder this user owns. The mount lasts
    /// as long as the child, which leaves when its stdin closes.
    pub async fn mount(&self, share: &Share, target: &Path) -> Result<Child, String> {
        let mut child = self
            .command(share)
            .arg(target)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| self.not_started(&e))?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut lines = BufReader::new(stdout).lines();
        match tokio::time::timeout(START_TIMEOUT, lines.next_line()).await {
            Ok(Ok(Some(line))) if line == "ready" => Ok(child),
            Ok(_) => Err("rpimc-xsfs stopped before the folder was mounted".into()),
            Err(_) => Err("the folder was not mounted in time".into()),
        }
    }

    fn not_started(&self, e: &std::io::Error) -> String {
        format!("starting {}: {e}", self.program.display())
    }
}

/// Ends a session: closing stdin is the signal, killing it the fallback.
pub async fn stop(mut child: Child) {
    drop(child.stdin.take());
    if tokio::time::timeout(STOP_TIMEOUT, child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
}

/// The filesystem type of these mounts.
pub const FS_TYPE: &str = "fuse.xsfs";
