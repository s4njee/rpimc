//! The shares discovery has found, mounted when first needed. Shared by the
//! discovery task (which fills it) and the Files screen (which browses it).

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Notify, oneshot};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::{Protocol, Share, address, check, distinct, xs};

/// How long a mount may take before the server counts as unreachable.
const MOUNT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a folder goes by NFS after xsfs failed for it.
const XS_REST: Duration = Duration::from_secs(5 * 60);

/// A session that ends sooner than this counts as failed. It reconnects by
/// itself, so one that ends later is simply started again.
const XS_SETTLED: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Found {
    /// Each folder once, by its best protocol.
    shares: Vec<Share>,
    /// The NFS exports of the folders that go by xsfs, for when that fails.
    others: Vec<Share>,
    /// Discovery has finished at least one round.
    searched: bool,
}

/// The `rpimc-xsfs` process behind a mount.
struct Session {
    alive: Arc<AtomicBool>,
    /// Where it was connected at first.
    server: Option<(Ipv4Addr, u16)>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

/// The programs that mount shares.
struct Helpers {
    /// The root mount helper, run through `sudo -n`.
    mount: PathBuf,
    xs: xs::Tools,
}

pub struct Network {
    /// None: folders under `root` are used as they are (tests).
    helpers: Option<Helpers>,
    root: PathBuf,
    found: RwLock<Found>,
    /// One mount at a time: two at once could stack on one mount point.
    mounting: Mutex<()>,
    /// By mount point.
    sessions: std::sync::Mutex<HashMap<PathBuf, Session>>,
    /// Mount points where xsfs failed, and when.
    xs_failed: Arc<std::sync::Mutex<HashMap<PathBuf, Instant>>>,
    unmounts: AtomicU64,
    search: Arc<Notify>,
}

/// A file or folder in a share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// Where it is on this machine.
    pub path: PathBuf,
    /// The same file through every share that holds it, the deepest
    /// export first: `/mnt/raid6` and `/mnt/raid6/movies` both reach a film,
    /// and the library knows it by the second. Always has `path`.
    pub aliases: Vec<PathBuf>,
}

impl Network {
    pub fn new(mount: PathBuf, xs: xs::Tools) -> Self {
        Self::build(
            Some(Helpers { mount, xs }),
            PathBuf::from(check::MOUNT_ROOT),
        )
    }

    /// Shares whose mount points are plain folders under `root`.
    pub fn unmounted(root: PathBuf, shares: &[Share]) -> Self {
        let network = Self::build(None, root);
        network.set_found(shares);
        network
    }

    fn build(helpers: Option<Helpers>, root: PathBuf) -> Self {
        Self {
            helpers,
            root,
            found: RwLock::default(),
            mounting: Mutex::new(()),
            sessions: std::sync::Mutex::default(),
            xs_failed: Arc::default(),
            unmounts: AtomicU64::new(0),
            search: Arc::new(Notify::new()),
        }
    }

    /// Replaces the shares with a discovery round's. A share that is still
    /// mounted stays although its server did not answer this time: mDNS
    /// drops packets. Returns whether anything changed.
    pub fn set_found(&self, shares: &[Share]) -> bool {
        let mounted = self.mounted();
        let xs = self.helpers.as_ref().is_none_or(|h| h.xs.ready());
        let shares: Vec<Share> = shares
            .iter()
            .filter(|s| xs || s.protocol != Protocol::Xs)
            .cloned()
            .collect();
        let mut found = self.found.write().unwrap_or_else(|e| e.into_inner());
        let mut all = shares.clone();
        all.extend(
            found
                .shares
                .iter()
                .filter(|s| mounted.contains_key(&self.mount_point(s)) && !shares.contains(s))
                .cloned(),
        );
        let kept = distinct(&all);
        for hidden in shares
            .iter()
            .filter(|s| s.protocol == Protocol::Nfs && !kept.contains(s))
            .filter(|s| {
                !kept
                    .iter()
                    .any(|k| k.protocol == Protocol::Xs && same_place(k, s))
            })
        {
            info!(host = %hidden.host, share = %hidden.remote, "another export has this name: not shown");
        }
        // xsfs names a folder but not its path, so an NFS export of the same
        // name is taken for the same folder, unless there are two of them. SMB
        // never stands in: its names are the owner's own.
        let others = kept
            .iter()
            .filter(|k| k.protocol == Protocol::Xs)
            .filter_map(|k| {
                let here = |s: &&Share| s.protocol == Protocol::Nfs && same_place(k, s);
                let mut exports = shares.iter().filter(here);
                match (exports.next(), exports.next()) {
                    (Some(one), None) => Some(one),
                    (Some(_), Some(_)) => None,
                    // mDNS drops packets: keep what an earlier round found.
                    (None, _) => found.others.iter().find(here),
                }
            })
            .cloned()
            .collect();
        let changed = !found.searched || found.shares != kept;
        *found = Found {
            shares: kept,
            others,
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

    /// Mount points in use and their filesystem types, from the kernel's table:
    /// asking the filesystem would block on a server that has gone away.
    fn mounted(&self) -> HashMap<PathBuf, String> {
        parse_mounts(
            &std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(),
            &self.root,
        )
    }

    pub fn is_mounted(&self, share: &Share) -> bool {
        self.helpers.is_none() || self.works(&self.mounted(), &self.mount_point(share))
    }

    /// Mounted, and if through xsfs, its session still runs.
    fn works(&self, mounted: &HashMap<PathBuf, String>, at: &Path) -> bool {
        mounted
            .get(at)
            .is_some_and(|kind| kind != xs::FS_TYPE || self.session_alive(at))
    }

    fn session_alive(&self, at: &Path) -> bool {
        lock(&self.sessions)
            .get(at)
            .is_some_and(|s| s.alive.load(Ordering::Relaxed))
    }

    /// Unmounts shares whose xsfs session has ended, also those a crashed rpimc
    /// left behind: every access to them would wait and then fail.
    pub async fn drop_dead(&self) {
        let _one = self.mounting.lock().await;
        for (at, kind) in self.mounted() {
            if kind == xs::FS_TYPE
                && !self.session_alive(&at)
                && let Err(error) = self.end(&at).await
            {
                warn!(target = %at.display(), %error, "unmounting a dead xsfs session failed");
            }
        }
    }

    /// Unmounts everything that depends on a session of this process.
    pub async fn shutdown(&self) {
        let _one = self.mounting.lock().await;
        let all: Vec<PathBuf> = lock(&self.sessions).keys().cloned().collect();
        for at in all {
            if let Err(error) = self.end(&at).await {
                warn!(target = %at.display(), %error, "unmounting failed");
            }
        }
    }

    /// Stops the session, unmounts and removes the mount point. In this order:
    /// with its server gone, a session holds up an unmount until it gives up.
    async fn end(&self, at: &Path) -> Result<(), String> {
        let session = lock(&self.sessions).remove(at);
        if let Some(session) = session {
            let _ = session.stop.send(());
            let _ = session.task.await;
        }
        self.unmounts.fetch_add(1, Ordering::Relaxed);
        self.helper(&["unmount", &at.to_string_lossy()]).await
    }

    async fn helper(&self, args: &[&str]) -> Result<(), String> {
        let Some(helpers) = &self.helpers else {
            return Ok(());
        };
        let out = Command::new("sudo")
            .arg("-n")
            .arg(&helpers.mount)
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

    /// Names the mount a share has now; a new mount in the same place has
    /// another. None while it isn't mounted. The kernel gives a freed number
    /// out again, hence the count of unmounts.
    pub fn mount_id(&self, share: &Share) -> Option<(u64, u64)> {
        let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let id = mount_id(&info, &self.mount_point(share))?;
        Some((id, self.unmounts.load(Ordering::Relaxed)))
    }

    /// Mounts a share unless it already is, and returns where. When xsfs fails
    /// and the same folder is an NFS export too, that is mounted instead, at
    /// the same place: the library sees no difference. A folder that is on NFS
    /// when xsfs first turns up moves over, once the server has let us in.
    pub async fn mount(&self, share: &Share) -> Result<PathBuf, String> {
        let target = self.mount_point(share);
        let _one = self.mounting.lock().await;
        let Some(helpers) = &self.helpers else {
            return Ok(target);
        };
        let mounted = self.mounted();
        let works = self.works(&mounted, &target);
        // A failure is not held against the server for good: a retry only asks it
        // first, and a player keeps its open file on NFS through the change.
        let resting = lock(&self.xs_failed)
            .get(&target)
            .is_some_and(|at| at.elapsed() < XS_REST);
        let over_xs = mounted.get(&target).is_some_and(|kind| kind == xs::FS_TYPE);
        let settled = share.protocol != Protocol::Xs || over_xs || resting;
        let moved = works
            && if over_xs {
                self.session_moved(share, &target).await
            } else {
                moved(self.other(share).as_ref().unwrap_or(share), &target).await
            };
        if works && settled && !moved {
            return Ok(target);
        }
        if moved {
            info!(host = %share.host, share = %share.remote, address = ?share.address, "the server moved: mounting again");
        }
        if (!works || moved) && mounted.contains_key(&target) {
            self.end(&target).await?;
        }
        if share.protocol != Protocol::Xs {
            return self.mount_kernel(share).await.map(|()| target);
        }

        let other = self.other(share);
        let failed = if resting && other.is_some() {
            "xsfs failed a moment ago".to_owned()
        } else {
            match self.start(&helpers.xs, share, &target).await {
                Ok(()) => {
                    info!(share = %share.remote, host = %share.host, "mounted over xsfs");
                    return Ok(target);
                }
                Err(error) => {
                    lock(&self.xs_failed).insert(target.clone(), Instant::now());
                    error
                }
            }
        };
        // `start` may have failed after it took the old mount away.
        if self.is_mounted(share) {
            warn!(share = %share.remote, host = %share.host, error = %failed, "xsfs unavailable: staying on NFS");
            return Ok(target);
        }
        let Some(other) = other else {
            return Err(failed);
        };
        warn!(share = %share.remote, host = %share.host, error = %failed, "xsfs unavailable: using NFS");
        self.mount_kernel(&other)
            .await
            .map_err(|e| format!("{failed}; over NFS: {e}"))?;
        Ok(target)
    }

    /// Mounts an NFS or SMB share, by the address that answered if known.
    async fn mount_kernel(&self, share: &Share) -> Result<(), String> {
        let mount = ["mount", share.protocol.as_str(), &share.host, &share.remote];
        let Some(address) = share.address.map(|a| a.to_string()) else {
            return self.helper(&mount).await;
        };
        match self.helper(&[&mount[..], &[&address]].concat()).await {
            // A helper from before addresses; install.sh replaces it.
            Err(e) if e.contains("usage:") => self.helper(&mount).await,
            result => result,
        }
    }

    /// Whether the session's address stopped answering while another does.
    async fn session_moved(&self, share: &Share, target: &Path) -> bool {
        let Some((old, port)) = lock(&self.sessions).get(target).and_then(|s| s.server) else {
            return false;
        };
        share.address.is_some_and(|new| new != old)
            && address::reachable(&[old], &[port]).await.is_none()
    }

    /// The NFS export behind an xsfs one.
    fn other(&self, share: &Share) -> Option<Share> {
        let found = self.found.read().unwrap_or_else(|e| e.into_inner());
        found.others.iter().find(|o| same_place(o, share)).cloned()
    }

    async fn start(&self, tools: &xs::Tools, share: &Share, target: &Path) -> Result<(), String> {
        // Nothing that works is taken away before the server has let us in.
        tools.check(share).await?;
        if self.mounted().contains_key(target) {
            self.end(target).await?;
        }
        self.helper(&["prepare", &share.host, &share.name]).await?;
        match tools.mount(share, target).await {
            Ok(child) => {
                let server = share.address.map(|a| (a, share.port));
                let session = self.watch(child, target.to_owned(), server);
                lock(&self.sessions).insert(target.to_owned(), session);
                Ok(())
            }
            Err(error) => {
                // Removes the mount point too.
                let _ = self.end(target).await;
                Err(error)
            }
        }
    }

    /// Notices when a session ends, and asks for a discovery round, which
    /// mounts the share again.
    fn watch(&self, mut child: Child, target: PathBuf, server: Option<(Ipv4Addr, u16)>) -> Session {
        let alive = Arc::new(AtomicBool::new(true));
        let (stop, stopped) = oneshot::channel();
        let (flag, failed, search) = (alive.clone(), self.xs_failed.clone(), self.search.clone());
        let started = Instant::now();
        // `Child::wait` closes stdin, which would end the session.
        let stdin = child.stdin.take();
        let task = tokio::spawn(async move {
            tokio::select! {
                _ = stopped => {
                    drop(stdin);
                    xs::stop(child).await;
                }
                status = child.wait() => {
                    flag.store(false, Ordering::Relaxed);
                    if started.elapsed() < XS_SETTLED {
                        lock(&failed).insert(target.clone(), Instant::now());
                    }
                    warn!(target = %target.display(), ?status, "xsfs session ended");
                    search.notify_one();
                }
            }
        });
        Session {
            alive,
            server,
            stop,
            task,
        }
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

    /// Where a share is on its server, as far as that is known.
    fn server_path(&self, share: &Share) -> Option<String> {
        match share.protocol {
            Protocol::Nfs => Some(share.remote.clone()),
            Protocol::Xs => self.other(share).map(|o| o.remote),
            Protocol::Smb => None,
        }
    }

    fn aliases(&self, share: &Share, relative: &Path) -> Vec<PathBuf> {
        let Some(root) = self.server_path(share) else {
            return Vec::new();
        };
        let on_server = Path::new(&root).join(relative);
        let mut holding: Vec<(usize, PathBuf)> = self
            .shares()
            .iter()
            .filter(|s| s.host == share.host)
            .filter_map(|s| {
                let root = self.server_path(s)?;
                let rest = on_server.strip_prefix(&root).ok()?;
                let depth = Path::new(&root).components().count();
                Some((depth, self.mount_point(s).join(rest)))
            })
            .collect();
        holding.sort_by_key(|(depth, _)| std::cmp::Reverse(*depth));
        holding.into_iter().map(|(_, path)| path).collect()
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether two shares have one mount point.
fn same_place(a: &Share, b: &Share) -> bool {
    a.id() == b.id()
}

/// Mount points under `root` and their filesystem types, from mountinfo.
fn parse_mounts(mountinfo: &str, root: &Path) -> HashMap<PathBuf, String> {
    mountinfo
        .lines()
        .filter_map(|l| {
            let (mount, filesystem) = l.split_once(" - ")?;
            let at = PathBuf::from(mount.split(' ').nth(4)?);
            let kind = filesystem.split(' ').next()?.to_owned();
            at.starts_with(root).then_some((at, kind))
        })
        .collect()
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
    fn xsfs_takes_the_place_of_nfs() {
        let root = dir("xsfs");
        let anime = Share::new("freya.local", Protocol::Xs, "anime");
        let net = Network::unmounted(
            root.0.clone(),
            &[nfs("/mnt/raid6"), nfs("/mnt/raid6/anime"), anime.clone()],
        );
        assert_eq!(net.shares(), [anime.clone(), nfs("/mnt/raid6")]);
        assert_eq!(net.other(&anime), Some(nfs("/mnt/raid6/anime")));
        // The library knows an episode by the same path over either.
        let raid = root.0.join("freya-local/raid6");
        std::fs::create_dir_all(raid.join("anime")).unwrap();
        std::fs::write(raid.join("anime/1.mkv"), b"h").unwrap();
        let found = net.resolve(&nfs("/mnt/raid6"), "anime/1.mkv").unwrap();
        assert_eq!(found.aliases[0], root.0.join("freya-local/anime/1.mkv"));
        // The NFS advert is missed once, then two exports have the name.
        net.set_found(std::slice::from_ref(&anime));
        assert!(net.other(&anime).is_some());
        net.set_found(&[
            nfs("/mnt/raid6/anime"),
            nfs("/mnt/old/anime"),
            anime.clone(),
        ]);
        assert_eq!(net.other(&anime), None, "either could be the folder");
    }

    #[test]
    fn xsfs_needs_a_certificate() {
        let net = Network::new(
            "/nonexistent".into(),
            xs::Tools {
                program: "/nonexistent".into(),
                certificates: "/nonexistent".into(),
            },
        );
        net.set_found(&[
            Share::new("freya.local", Protocol::Xs, "anime"),
            nfs("/mnt/raid6/anime"),
        ]);
        assert_eq!(net.shares(), [nfs("/mnt/raid6/anime")]);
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
        let net = Network::new(
            "/nonexistent".into(),
            xs::Tools {
                program: "/nonexistent".into(),
                certificates: "/nonexistent".into(),
            },
        );
        assert!(!net.searched());
        assert!(net.set_found(&[nfs("/mnt/raid6")]));
        assert!(net.searched());
        assert!(!net.set_found(&[nfs("/mnt/raid6")]), "nothing new");
        assert!(net.set_found(&[]));
        assert!(net.shares().is_empty());
    }
}
