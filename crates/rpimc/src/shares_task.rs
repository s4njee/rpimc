//! Finds NFS and SMB servers by zeroconf, mounts the shares that look like
//! libraries (movies, tv, anime) through the root helper, and adds them as
//! sources (plan.md L1.2).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rpimc_library::{Library, SourceKind, is_mount_point};
use rpimc_shares::{Kind, Share, choose, discover::discover};
use tokio::process::Command;
use tokio::sync::mpsc;
use tracing::{info, warn};

pub struct SharesTask {
    pub library: Arc<Library>,
    /// Asks the library task to scan when a share appears.
    pub rescan: mpsc::Sender<()>,
    pub every: Duration,
    pub helper: PathBuf,
}

/// How long a mount may take before the server counts as unreachable.
const MOUNT_TIMEOUT: Duration = Duration::from_secs(30);

impl SharesTask {
    pub async fn run(self) {
        loop {
            self.round().await;
            tokio::time::sleep(self.every).await;
        }
    }

    async fn round(&self) {
        let shares = discover().await;
        let chosen = choose(&shares);
        info!(
            found = shares.len(),
            libraries = chosen.len(),
            "network shares"
        );
        let mut changed = false;
        for (share, kind) in chosen {
            let target = PathBuf::from(share.mount_point());
            let was_mounted = is_mount_point(&target);
            if !was_mounted && let Err(e) = self.mount(&share).await {
                warn!(share = %share.remote, host = %share.host, error = %e, "mount failed");
                continue;
            }
            let lib = self.library.clone();
            let name = source_name(&share);
            let kind = source_kind(kind);
            let path = target.clone();
            let known = tokio::task::spawn_blocking(move || {
                let known = lib
                    .sources()
                    .map(|s| s.iter().any(|s| Path::new(&s.path) == path))
                    .unwrap_or(false);
                lib.add_discovered_source(&name, &path, kind).map(|_| known)
            })
            .await;
            match known {
                Ok(Ok(known)) => {
                    if !was_mounted || !known {
                        info!(share = %share.remote, host = %share.host, ?kind, target = %target.display(), "share ready");
                        changed = true;
                    }
                }
                Ok(Err(e)) => warn!(error = %e, "recording a share failed"),
                Err(e) => warn!(error = %e, "recording a share panicked"),
            }
        }
        if changed {
            let _ = self.rescan.try_send(());
        }
    }

    async fn mount(&self, share: &Share) -> Result<(), String> {
        let out = Command::new("sudo")
            .arg("-n")
            .arg(&self.helper)
            .args(["mount", share.protocol.as_str(), &share.host, &share.remote])
            .kill_on_drop(true)
            .output();
        match tokio::time::timeout(MOUNT_TIMEOUT, out).await {
            Ok(Ok(out)) if out.status.success() => Ok(()),
            Ok(Ok(out)) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
            Ok(Err(e)) => Err(format!("running sudo: {e}")),
            Err(_) => Err("timed out".into()),
        }
    }
}

/// "movies on filer".
fn source_name(share: &Share) -> String {
    let host = share.host.strip_suffix(".local").unwrap_or(&share.host);
    format!("{} on {host}", share.name)
}

fn source_kind(kind: Kind) -> SourceKind {
    match kind {
        Kind::Movies => SourceKind::Movies,
        Kind::Shows => SourceKind::Shows,
        Kind::Anime => SourceKind::Anime,
    }
}

#[cfg(test)]
mod tests {
    use rpimc_shares::Protocol;

    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            source_name(&Share::new(
                "filer.local",
                Protocol::Nfs,
                "/mnt/raid6/movies"
            )),
            "movies on filer"
        );
        assert_eq!(
            source_name(&Share::new("192.168.1.5", Protocol::Smb, "Films")),
            "Films on 192.168.1.5"
        );
    }
}
