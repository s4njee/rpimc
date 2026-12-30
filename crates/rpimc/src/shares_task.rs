//! Finds xsfs, NFS and SMB servers by zeroconf, mounts the shares that look like
//! libraries (movies, tv, anime) through the root helper, and adds them as
//! sources (plan.md L1.2).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rpimc_library::{Library, SourceKind};
use rpimc_server::Event;
use rpimc_shares::{Kind, Network, Share, choose, discover::discover};
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

pub struct SharesTask {
    pub library: Arc<Library>,
    /// Where the found shares are kept, for the Files screen too.
    pub network: Arc<Network>,
    pub events: broadcast::Sender<Event>,
    /// Asks the library task to scan when a share appears.
    pub rescan: mpsc::Sender<()>,
    pub every: Duration,
}

/// The first wait after a round that found nothing or could not mount
/// something; it doubles up to `every`. At power-on the network, or the
/// server, is often a few seconds behind rpimc.
const RETRY: Duration = Duration::from_secs(5);

impl SharesTask {
    pub async fn run(self) {
        let mut retry = RETRY;
        loop {
            let wait = if self.round().await {
                retry = RETRY;
                self.every
            } else {
                let wait = retry.min(self.every);
                retry = (retry * 2).min(self.every);
                wait
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.network.search_requested() => {}
            }
        }
    }

    /// Returns whether shares were found and every library mounted.
    async fn round(&self) -> bool {
        self.network.drop_dead().await;
        let shares = discover().await;
        if self.network.set_found(&shares) {
            let _ = self.events.send(Event::Shares);
        }
        let mut complete = !shares.is_empty();
        let chosen = choose(&self.network.shares());
        info!(
            found = shares.len(),
            libraries = chosen.len(),
            "network shares"
        );
        let mut changed = false;
        for (share, kind) in chosen {
            let target = PathBuf::from(share.mount_point());
            let before = self.network.mount_id(&share);
            if let Err(e) = self.network.mount(&share).await {
                warn!(share = %share.remote, host = %share.host, error = %e, "mount failed");
                complete = false;
                continue;
            }
            // A share mounted again in the same place counts too: a scan of
            // the old mount has failed and left the source unreachable.
            let remounted = before.is_none() || before != self.network.mount_id(&share);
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
                    if remounted || !known {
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
        complete
    }
}

/// "movies on freya".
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
                "freya.local",
                Protocol::Nfs,
                "/mnt/raid6/movies"
            )),
            "movies on freya"
        );
        assert_eq!(
            source_name(&Share::new("192.168.1.5", Protocol::Smb, "Films")),
            "Films on 192.168.1.5"
        );
    }
}
