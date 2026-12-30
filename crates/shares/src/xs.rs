//! Runs `xs mount --serve-only`: xs reads the server over SSH and offers the
//! files on a loopback NFSv3 port, which `rpimc-mount` then mounts.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// SSH login and the server's scan-free start; a sleeping server fails here.
const START_TIMEOUT: Duration = Duration::from_secs(25);
/// How long xs gets to leave by itself once its stdin closes.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

/// The programs a session needs.
#[derive(Clone, Debug)]
pub struct Tools {
    /// xsync's `xs`.
    pub xs: PathBuf,
    /// Run in place of `ssh` (packaging/pi/xs-ssh). None: xs's own default.
    pub ssh: Option<PathBuf>,
}

impl Tools {
    /// Starts a read-only session for `target` ("user@host:/path") and returns
    /// it with its loopback port. The session ends when its stdin closes, so
    /// the caller keeps the child for as long as the mount is wanted.
    /// `ssh_port` reaches the ssh wrapper as RPIMC_SSH_PORT.
    pub async fn serve(&self, target: &str, ssh_port: u16) -> Result<(Child, u16), String> {
        if target.trim().is_empty() || target.starts_with('-') {
            return Err("invalid xs target".into());
        }
        let mut command = Command::new(&self.xs);
        command.args(["mount", "--read-only", "--serve-only"]);
        if let Some(ssh) = &self.ssh {
            command.arg("--rsh").arg(ssh);
        }
        let mut child = command
            .arg(target)
            .env("RPIMC_SSH_PORT", ssh_port.to_string())
            // systemd supplies /dev/null by default, which would end the
            // session at once.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("starting {}: {e}", self.xs.display()))?;
        let stdout = child.stdout.take().ok_or("xs has no stdout")?;
        let mut lines = BufReader::new(stdout).lines();
        let port = tokio::time::timeout(START_TIMEOUT, async {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(port) = serve_port(&line) {
                    return Ok(port);
                }
            }
            Err("xs stopped before it was ready".to_owned())
        })
        .await
        .map_err(|_| "xs did not get ready in time".to_owned())??;
        // Read later output, so the session never blocks on a full pipe.
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        Ok((child, port))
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

/// The port in xs's `{"port":N,"writable":bool}` line.
fn serve_port(line: &str) -> Option<u16> {
    let rest = line.trim().strip_prefix('{')?.split_once("\"port\":")?.1;
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok().filter(|&port| port >= 1024)
}

/// Whether a mount's source is a loopback export made by a session.
pub fn is_loopback(source: &str) -> bool {
    source == "127.0.0.1:/"
}

/// `~/.local/bin/xs`, where `xs deploy` installs it: a systemd service's PATH
/// does not have it.
pub fn installed(home: &Path) -> Option<PathBuf> {
    Some(home.join(".local/bin/xs")).filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports() {
        assert_eq!(
            serve_port(r#"{"port":40123,"writable":false}"#),
            Some(40123)
        );
        for none in [
            "frontend: loopback NFSv3 on 127.0.0.1:40123",
            r#"{"port":80,"writable":false}"#,
            r#"{"port":99999}"#,
            "",
        ] {
            assert_eq!(serve_port(none), None, "{none}");
        }
    }
}
