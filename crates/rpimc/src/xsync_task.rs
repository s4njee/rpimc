//! Manage user-owned xs servers and their read-only NFS mounts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rpimc_library::{Library, is_mount_point};
use rpimc_shares::check;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::config::XsyncSource;

pub struct Task {
    pub sources: Vec<XsyncSource>,
    pub xs: PathBuf,
    pub helper: PathBuf,
    pub library: Arc<Library>,
    pub rescan: mpsc::Sender<()>,
}

const START_TIMEOUT: Duration = Duration::from_secs(25);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);

impl Task {
    pub async fn run(self, mut stop: oneshot::Receiver<()>) {
        let mut servers = BTreeMap::new();
        loop {
            tokio::select! {
                _ = &mut stop => break,
                () = self.round(&mut servers) => {}
            }
            tokio::select! {
                _ = &mut stop => break,
                () = tokio::time::sleep(Duration::from_secs(10)) => {}
            }
        }
        for (name, mut child) in servers {
            let _ = self.unmount(&mountpoint(&name)).await;
            if tokio::time::timeout(STOP_TIMEOUT, child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
            }
        }
    }

    async fn round(&self, servers: &mut BTreeMap<String, Child>) {
        for source in &self.sources {
            let slug = check::slug(&source.name);
            let mount = mountpoint(&slug);
            if let Some(child) = servers.get_mut(&slug)
                && matches!(child.try_wait(), Ok(None))
            {
                continue;
            }
            servers.remove(&slug);
            let lib = self.library.clone();
            let kind = source.kind;
            let name = source.name.clone();
            let path = mount.clone();
            let id = match tokio::task::spawn_blocking(move || {
                lib.add_discovered_source(&name, &path, kind)
            })
            .await
            {
                Ok(Ok(source)) => source.id,
                _ => continue,
            };
            match self.start(source, &slug, &mount).await {
                Ok(child) => {
                    servers.insert(slug, child);
                    let _ = self.rescan.try_send(());
                    info!(source = %source.name, path = %mount.display(), "xsync mounted");
                }
                Err(error) => {
                    warn!(source = %source.name, %error, "xsync unavailable");
                    let lib = self.library.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        lib.set_source_health(id, "unreachable")
                    })
                    .await;
                }
            }
        }
    }

    async fn start(&self, source: &XsyncSource, slug: &str, path: &Path) -> Result<Child> {
        ensure!(
            !source.target.starts_with('-') && !source.target.trim().is_empty(),
            "invalid xs target"
        );
        if mount_is_ready(path).await {
            self.unmount(path).await?;
        }

        let mut command = Command::new(&self.xs);
        command.args(["mount", "--read-only"]).kill_on_drop(true);
        if cfg!(target_os = "linux") {
            command
                .args(["--serve-only", &source.target])
                // xs ends serve-only mode on stdin EOF. systemd supplies
                // /dev/null by default, so hold the child's stdin open.
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            let mut child = command.spawn().context("starting xs mount")?;
            let stdout = child.stdout.take().context("xs mount stdout unavailable")?;
            let mut lines = BufReader::new(stdout).lines();
            let port = tokio::time::timeout(START_TIMEOUT, async {
                while let Some(line) = lines.next_line().await? {
                    if let Some(port) = serve_port(&line) {
                        return Ok(port);
                    }
                }
                anyhow::bail!("xs mount stopped before reporting its loopback port")
            })
            .await??;
            let port = port.to_string();
            self.run_helper(&["mount", "xsync", slug, &port], START_TIMEOUT)
                .await?;
            // Drain later logs so the long-lived child never blocks on stdout.
            tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
            Ok(child)
        } else if cfg!(target_os = "macos") {
            tokio::fs::create_dir_all(path).await?;
            let mut child = command
                .arg(&source.target)
                .arg(path)
                .spawn()
                .context("starting xs mount")?;
            tokio::time::timeout(START_TIMEOUT, async {
                while child.try_wait()?.is_none() {
                    if mount_is_ready(path).await {
                        return Ok(child);
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                anyhow::bail!("xs mount stopped before mounting the share")
            })
            .await?
        } else {
            anyhow::bail!("xsync mounts are available on Linux and macOS")
        }
    }

    async fn unmount(&self, path: &Path) -> Result<()> {
        let path = path.to_str().context("non-UTF-8 mount point")?;
        if cfg!(target_os = "linux") {
            self.run_helper(&["unmount", path], STOP_TIMEOUT).await
        } else {
            let status = tokio::time::timeout(
                STOP_TIMEOUT,
                Command::new(&self.xs)
                    .args(["unmount", path])
                    .kill_on_drop(true)
                    .status(),
            )
            .await??;
            ensure!(status.success(), "xs unmount failed");
            Ok(())
        }
    }

    async fn run_helper(&self, args: &[&str], timeout: Duration) -> Result<()> {
        let output = tokio::time::timeout(
            timeout,
            Command::new("sudo")
                .arg("-n")
                .arg(&self.helper)
                .args(args)
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        ensure!(
            output.status.success(),
            "mount helper: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(())
    }
}

fn mountpoint(slug: &str) -> PathBuf {
    if cfg!(target_os = "linux") {
        Path::new(check::MOUNT_ROOT).join("xsync").join(slug)
    } else {
        std::env::temp_dir().join("rpimc-xsync").join(slug)
    }
}

async fn mount_is_ready(path: &Path) -> bool {
    let path = path.to_owned();
    matches!(
        tokio::time::timeout(
            Duration::from_secs(2),
            tokio::task::spawn_blocking(move || is_mount_point(&path))
        )
        .await,
        Ok(Ok(true))
    )
}

fn serve_port(line: &str) -> Option<u16> {
    let (_, json) = line.split_at(line.find('{')?);
    serde_json::from_str::<serde_json::Value>(json).ok()?["port"]
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .filter(|&port| port >= 1024)
}
