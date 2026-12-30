//! The shares discovery has found, mounted when first needed. Shared by the
//! discovery task (which fills it) and the Files screen (which browses it).

use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;
use std::time::Duration;

use tokio::process::Command;
use tokio::sync::{Mutex, Notify};
use tracing::info;

use crate::{Protocol, Share, address, check, distinct};

/// How long a mount may take before the server counts as unreachable.
const MOUNT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Found {
    shares: Vec<Share>,
    /// Discovery has finished at least one round.
    searched: bool,
}

pub struct Network {
    /// The root mount helper, run through `sudo -n`. None: folders under
    /// `root` are used as they are (tests).
    helper: Option<PathBuf>,
    root: PathBuf,
    found: RwLock<Found>,
    /// One mount at a time: two at once could stack on one mount point.
    mounting: Mutex<()>,
    search: Notify,
}

/// A file or folder in a share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// Where it is on this machine.
    pub path: PathBuf,
    /// The same file through every NFS share that holds it, the deepest
    /// export first: `/mnt/raid6` and `/mnt/raid6/movies` both reach a film,
    /// and the library knows it by the second. Always has `path`.
    pub aliases: Vec<PathBuf>,
}

impl Network {
    pub fn new(helper: PathBuf) -> Self {
        Self::build(Some(helper), PathBuf::from(check::MOUNT_ROOT))
    }

    /// Shares whose mount points are plain folders under `root`.
    pub fn unmounted(root: PathBuf, shares: &[Share]) -> Self {
        let network = Self::build(None, root);
        network.set_found(shares);
        network
    }

    fn build(helper: Option<PathBuf>, root: PathBuf) -> Self {
        Self {
            helper,
            root,
            found: RwLock::default(),
            mounting: Mutex::new(()),
            search: Notify::new(),
        }
    }

    /// Replaces the shares with a discovery round's. A share that is still
    /// mounted stays although its server did not answer this time: mDNS
    /// drops packets. Returns whether anything changed.
    pub fn set_found(&self, shares: &[Share]) -> bool {
        let mounted = self.mounted();
        let mut found = self.found.write().unwrap_or_else(|e| e.into_inner());
        let mut all = shares.to_vec();
        all.extend(
            found
                .shares
                .iter()
                .filter(|s| mounted.contains(&self.mount_point(s)) && !shares.contains(s))
                .cloned(),
        );
        let kept = distinct(&all);
        for hidden in shares
            .iter()
            .filter(|s| s.protocol == Protocol::Nfs && !kept.contains(s))
        {
            info!(host = %hidden.host, share = %hidden.remote, "another export has this name: not shown");
        }
        let changed = !found.searched || found.shares != kept;
        *found = Found {
            shares: kept,
            searched: true,
        };
        changed
    }

    pub fn shares(&self) -> Vec<Share> {
        let found = self.found.read().unwrap_or_else(|e| e.into_inner());
        found.shares.clone()
    }

    pub fn searched(&self) -> bool {
        self.found
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .searched
    }

    /// Asks discovery to look again now.
    pub fn search_now(&self) {
        self.search.notify_one();
    }

    pub async fn search_requested(&self) {
        self.search.notified().await;
    }

    /// The share with this id ("freya-local/raid6").
    pub fn share(&self, id: &str) -> Option<Share> {
        self.shares().into_iter().find(|s| s.id() == id)
    }

    fn mount_point(&self, share: &Share) -> PathBuf {
        self.root.join(share.id())
    }

    /// Mount points in use, from the kernel's table: asking the filesystem
    /// would block on a server that has gone away.
    fn mounted(&self) -> HashSet<PathBuf> {
        std::fs::read_to_string("/proc/self/mountinfo")
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split(' ').nth(4))
            .map(PathBuf::from)
            .filter(|p| p.starts_with(&self.root))
            .collect()
    }

    pub fn is_mounted(&self, share: &Share) -> bool {
        self.helper.is_none() || self.mounted().contains(&self.mount_point(share))
    }

    /// Names the mount a share has now; a new mount in the same place has
    /// another. None while it isn't mounted.
    pub fn mount_id(&self, share: &Share) -> Option<u64> {
        let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        mount_id(&info, &self.mount_point(share))
    }

    /// Mounts a share unless it already is, and returns where.
    pub async fn mount(&self, share: &Share) -> Result<PathBuf, String> {
        let target = self.mount_point(share);
        let _one = self.mounting.lock().await;
        let Some(helper) = &self.helper else {
            return Ok(target);
        };
        if self.is_mounted(share) {
            if !moved(share, &target).await {
                return Ok(target);
            }
            info!(host = %share.host, share = %share.remote, address = ?share.address, "the server moved: mounting again");
            run_helper(helper, &["unmount", &target.to_string_lossy()]).await?;
        }
        let mount = ["mount", share.protocol.as_str(), &share.host, &share.remote];
        let Some(address) = share.address.map(|a| a.to_string()) else {
            return run_helper(helper, &mount).await.map(|()| target);
        };
        match run_helper(helper, &[&mount[..], &[&address]].concat()).await {
            // A helper from before addresses; install.sh replaces it.
            Err(e) if e.contains("usage:") => run_helper(helper, &mount).await,
            result => result,
        }
        .map(|()| target)
    }

    /// `path` inside a mounted share. Only plain relative paths, and only
    /// what really lies in the share: a link on the server resolves on this
    /// machine, so one to `/home` would otherwise open ours. Blocks.
    pub fn resolve(&self, share: &Share, path: &str) -> Result<Remote, String> {
        let relative = Path::new(path);
        if !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(format!("{path:?} is not a path in a share"));
        }
        let root = self.mount_point(share);
        let full = root.join(relative);
        let real = |p: &Path| {
            p.canonicalize()
                .map_err(|e| format!("opening {}: {e}", p.display()))
        };
        if !real(&full)?.starts_with(real(&root)?) {
            return Err(format!("{path:?} leads out of the share"));
        }
        let mut aliases = self.aliases(share, relative);
        if !aliases.contains(&full) {
            aliases.push(full.clone());
        }
        Ok(Remote {
            path: full,
            aliases,
        })
    }

    fn aliases(&self, share: &Share, relative: &Path) -> Vec<PathBuf> {
        if share.protocol != Protocol::Nfs {
            return Vec::new();
        }
        let on_server = Path::new(&share.remote).join(relative);
        let mut holding: Vec<(usize, PathBuf)> = self
            .shares()
            .iter()
            .filter(|s| s.protocol == Protocol::Nfs && s.host == share.host)
            .filter_map(|s| {
                let rest = on_server.strip_prefix(&s.remote).ok()?;
                let depth = Path::new(&s.remote).components().count();
                Some((depth, self.mount_point(s).join(rest)))
            })
            .collect();
        holding.sort_by_key(|(depth, _)| std::cmp::Reverse(*depth));
        holding.into_iter().map(|(_, path)| path).collect()
    }
}

async fn run_helper(helper: &Path, args: &[&str]) -> Result<(), String> {
    let out = Command::new("sudo")
        .arg("-n")
        .arg(helper)
        .args(args)
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(MOUNT_TIMEOUT, out).await {
        Ok(Ok(out)) if out.status.success() => Ok(()),
        Ok(Ok(out)) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
        Ok(Err(e)) => Err(format!("running sudo: {e}")),
        Err(_) => Err("timed out".into()),
    }
}

/// Whether the share at `target` was mounted from an address that no longer
/// answers, while the server answers at another.
async fn moved(share: &Share, target: &Path) -> bool {
    let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let Some(old) = mounted_address(&info, target) else {
        return false;
    };
    share.address.is_some_and(|new| new != old)
        && address::reachable(&[old], &[2049, 111, 445])
            .await
            .is_none()
}

fn mount_id(mountinfo: &str, target: &Path) -> Option<u64> {
    // The last one listed is on top.
    mountinfo.lines().rev().find_map(|line| {
        let mut fields = line.split(' ');
        let id = fields.next()?.parse().ok()?;
        (Path::new(fields.nth(3)?) == target).then_some(id)
    })
}

/// The `addr=` of the NFS or SMB mount at `target`.
fn mounted_address(mountinfo: &str, target: &Path) -> Option<Ipv4Addr> {
    mountinfo.lines().rev().find_map(|line| {
        let (mount, filesystem) = line.split_once(" - ")?;
        (Path::new(mount.split(' ').nth(4)?) == target)
            .then(|| filesystem.split([' ', ',']))?
            .find_map(|option| option.strip_prefix("addr="))?
            .parse()
            .ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nfs(remote: &str) -> Share {
        Share::new("freya.local", Protocol::Nfs, remote)
    }

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("rpimc-network-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Dir(d)
    }

    #[test]
    fn a_film_is_known_by_its_deepest_export() {
        let root = dir("aliases");
        let raid = root.0.join("freya-local/raid6");
        std::fs::create_dir_all(raid.join("movies")).unwrap();
        std::fs::write(raid.join("movies/Heat.mkv"), b"h").unwrap();
        let net = Network::unmounted(
            root.0.clone(),
            &[
                nfs("/mnt/raid6"),
                nfs("/mnt/raid6/movies"),
                nfs("/mnt/raid6/mov"),
            ],
        );
        let share = net.share("freya-local/raid6").unwrap();
        let found = net.resolve(&share, "movies/Heat.mkv").unwrap();
        assert_eq!(found.path, raid.join("movies/Heat.mkv"));
        assert_eq!(
            found.aliases,
            [
                root.0.join("freya-local/movies/Heat.mkv"),
                raid.join("movies/Heat.mkv")
            ]
        );
    }

    #[test]
    fn paths_stay_in_the_share() {
        let root = dir("escape");
        let raid = root.0.join("freya-local/raid6");
        std::fs::create_dir_all(&raid).unwrap();
        std::fs::create_dir_all(root.0.join("private")).unwrap();
        std::os::unix::fs::symlink(root.0.join("private"), raid.join("link")).unwrap();
        let net = Network::unmounted(root.0.clone(), &[nfs("/mnt/raid6")]);
        let share = net.share("freya-local/raid6").unwrap();
        assert_eq!(net.resolve(&share, "").unwrap().path, raid.join(""));
        for bad in ["..", "/etc", "a/../..", "link", "missing"] {
            assert!(net.resolve(&share, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_the_address_a_share_is_mounted_from() {
        let info = "\
36 25 0:32 / / rw - ext4 /dev/sda1 rw
90 36 0:50 / /media/rpimc/freya-local/movies ro,nosuid shared:1 - nfs4 freya.local:/mnt/raid6/movies ro,vers=4.2,soft,clientaddr=192.168.1.50,addr=192.168.1.217
";
        let at = |target| mounted_address(info, Path::new(target));
        assert_eq!(
            at("/media/rpimc/freya-local/movies"),
            Some(Ipv4Addr::new(192, 168, 1, 217))
        );
        assert_eq!(at("/"), None);
        let id = |target| mount_id(info, Path::new(target));
        assert_eq!(id("/media/rpimc/freya-local/movies"), Some(90));
        assert_eq!(id("/media/rpimc/freya-local/tv"), None);
        assert_eq!(at("/media/rpimc/freya-local/tv"), None);
    }

    #[test]
    fn a_round_replaces_what_is_not_mounted() {
        let net = Network::new("/nonexistent".into());
        assert!(!net.searched());
        assert!(net.set_found(&[nfs("/mnt/raid6")]));
        assert!(net.searched());
        assert!(!net.set_found(&[nfs("/mnt/raid6")]), "nothing new");
        assert!(net.set_found(&[]));
        assert!(net.shares().is_empty());
    }
}
