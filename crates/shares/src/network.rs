//! The shares discovery has found, mounted when first needed. Shared by the
//! discovery task (which fills it) and the Files screen (which browses it).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Notify, oneshot};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::{Protocol, Share, check, distinct, xs};

/// How long a mount may take before the server counts as unreachable.
const MOUNT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a folder goes by its other protocols after xs failed for it.
const XS_REST: Duration = Duration::from_secs(5 * 60);

/// A session that ends sooner than this counts as failed. xs itself redials a
/// dropped connection, so one that ends later is simply started again.
const XS_SETTLED: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Found {
    /// Each folder once, by its best protocol.
    shares: Vec<Share>,
    /// The same folders by their other protocols, for when the best fails.
    others: Vec<Share>,
    /// Discovery has finished at least one round.
    searched: bool,
}

/// An `xs mount --serve-only` process behind a mount.
struct Session {
    alive: Arc<AtomicBool>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

/// What has to be right for a share to be mounted.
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
    /// Mount points where xs failed, and when.
    xs_failed: Arc<std::sync::Mutex<HashMap<PathBuf, Instant>>>,
    search: Arc<Notify>,
}

/// A file or folder in a share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// Where it is on this machine.
    pub path: PathBuf,
    /// The same file through every xs or NFS share that holds it, the deepest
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
            search: Arc::new(Notify::new()),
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
                .filter(|s| mounted.contains_key(&self.mount_point(s)) && !shares.contains(s))
                .cloned(),
        );
        let kept = distinct(&all);
        for hidden in shares
            .iter()
            .filter(|s| s.protocol.has_paths() && !kept.iter().any(|k| same_folder(k, s)))
        {
            info!(host = %hidden.host, share = %hidden.remote, "another export has this name: not shown");
        }
        let changed = !found.searched || found.shares != kept;
        // Only NFS can stand in for xs: both name the folder by its path, while
        // an SMB share of the same name could be another folder.
        let others = shares
            .iter()
            .filter(|s| {
                s.protocol == Protocol::Nfs
                    && kept
                        .iter()
                        .any(|k| k.protocol == Protocol::Xs && same_folder(k, s))
            })
            .cloned()
            .collect();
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

    /// Mount points in use and their sources, from the kernel's table: asking
    /// the filesystem would block on a server that has gone away.
    fn mounted(&self) -> HashMap<PathBuf, String> {
        parse_mounts(
            &std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(),
            &self.root,
        )
    }

    pub fn is_mounted(&self, share: &Share) -> bool {
        self.helpers.is_none() || self.works(&self.mounted(), &self.mount_point(share))
    }

    /// Mounted, and if through xs, its session still runs.
    fn works(&self, mounted: &HashMap<PathBuf, String>, at: &Path) -> bool {
        mounted
            .get(at)
            .is_some_and(|source| !xs::is_loopback(source) || self.session_alive(at))
    }

    fn session_alive(&self, at: &Path) -> bool {
        lock(&self.sessions)
            .get(at)
            .is_some_and(|s| s.alive.load(Ordering::Relaxed))
    }

    /// Unmounts shares whose xs session has ended, also those a crashed rpimc
    /// left behind: every access to them would wait and then fail.
    pub async fn drop_dead(&self) {
        let _one = self.mounting.lock().await;
        // `[[shares.xsync]]` mounts under the same root are xsync_task's.
        let manual = self.root.join("xsync");
        for (at, source) in self.mounted() {
            if xs::is_loopback(&source)
                && !at.starts_with(&manual)
                && !self.session_alive(&at)
                && let Err(error) = self.end(&at).await
            {
                warn!(target = %at.display(), %error, "unmounting a dead xs session failed");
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

    /// Unmounts, then stops the session: the other way round, the unmount
    /// would wait for a server that is gone.
    async fn end(&self, at: &Path) -> Result<(), String> {
        let done = self.helper(&["unmount", &at.to_string_lossy()]).await;
        let session = lock(&self.sessions).remove(at);
        if let Some(session) = session {
            let _ = session.stop.send(());
            let _ = session.task.await;
        }
        done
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

    /// Mounts a share unless it already is, and returns where. When xs fails
    /// and the same folder is an NFS export too, that is mounted instead, at
    /// the same place: the library sees no difference. A folder that is on NFS
    /// when xs first turns up moves to xs, once its session is ready.
    pub async fn mount(&self, share: &Share) -> Result<PathBuf, String> {
        let target = self.mount_point(share);
        let _one = self.mounting.lock().await;
        let Some(helpers) = &self.helpers else {
            return Ok(target);
        };
        let mounted = self.mounted();
        let works = self.works(&mounted, &target);
        let over_xs = mounted.get(&target).is_some_and(|s| xs::is_loopback(s));
        if works
            && (share.protocol != Protocol::Xs
                || over_xs
                || lock(&self.xs_failed).contains_key(&target))
        {
            return Ok(target);
        }
        if !works && mounted.contains_key(&target) {
            self.end(&target).await?;
        }
        if share.protocol != Protocol::Xs {
            let protocol = share.protocol.as_str();
            self.helper(&["mount", protocol, &share.host, &share.remote])
                .await?;
            return Ok(target);
        }

        let other = self.other(share);
        let resting = lock(&self.xs_failed)
            .get(&target)
            .is_some_and(|at| at.elapsed() < XS_REST);
        let failed = if resting && other.is_some() {
            "xs failed a moment ago".to_owned()
        } else {
            match self.start(&helpers.xs, share, &target).await {
                Ok(()) => {
                    info!(share = %share.remote, host = %share.host, "mounted over xs");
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
            warn!(share = %share.remote, host = %share.host, error = %failed, "xs unavailable: staying on NFS");
            return Ok(target);
        }
        let Some(other) = other else {
            return Err(failed);
        };
        warn!(share = %share.remote, host = %share.host, error = %failed, "xs unavailable: using NFS");
        self.helper(&["mount", other.protocol.as_str(), &other.host, &other.remote])
            .await
            .map_err(|e| format!("{failed}; over NFS: {e}"))?;
        Ok(target)
    }

    /// The same folder over another protocol.
    fn other(&self, share: &Share) -> Option<Share> {
        let found = self.found.read().unwrap_or_else(|e| e.into_inner());
        found.others.iter().find(|o| same_folder(o, share)).cloned()
    }

    async fn start(&self, tools: &xs::Tools, share: &Share, target: &Path) -> Result<(), String> {
        let ssh_port = share.login.as_ref().map_or(22, |l| l.port);
        let (child, port) = tools.serve(&share.xs_target(), ssh_port).await?;
        if self.mounted().contains_key(target)
            && let Err(error) = self.end(target).await
        {
            xs::stop(child).await;
            return Err(error);
        }
        let mounted = self
            .helper(&["mount", "xs", &share.host, &share.remote, &port.to_string()])
            .await;
        if let Err(error) = mounted {
            xs::stop(child).await;
            return Err(error);
        }
        let session = self.watch(child, target.to_owned());
        lock(&self.sessions).insert(target.to_owned(), session);
        Ok(())
    }

    /// Notices when a session ends, and asks for a discovery round, which
    /// mounts the share again.
    fn watch(&self, mut child: Child, target: PathBuf) -> Session {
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
                    warn!(target = %target.display(), ?status, "xs session ended");
                    search.notify_one();
                }
            }
        });
        Session { alive, stop, task }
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
        if !share.protocol.has_paths() {
            return Vec::new();
        }
        let on_server = Path::new(&share.remote).join(relative);
        let mut holding: Vec<(usize, PathBuf)> = self
            .shares()
            .iter()
            .filter(|s| s.protocol.has_paths() && s.host == share.host)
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

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The same path on the same server.
fn same_folder(a: &Share, b: &Share) -> bool {
    a.protocol.has_paths()
        && b.protocol.has_paths()
        && a.host == b.host
        && a.remote.trim_end_matches('/') == b.remote.trim_end_matches('/')
}

/// Mount points under `root` and their sources, from mountinfo.
fn parse_mounts(mountinfo: &str, root: &Path) -> HashMap<PathBuf, String> {
    mountinfo
        .lines()
        .filter_map(|l| {
            let (mount, filesystem) = l.split_once(" - ")?;
            let at = PathBuf::from(mount.split(' ').nth(4)?);
            let source = filesystem.split(' ').nth(1)?.to_owned();
            at.starts_with(root).then_some((at, source))
        })
        .collect()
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
    fn a_round_replaces_what_is_not_mounted() {
        let net = Network::new(
            "/nonexistent".into(),
            xs::Tools {
                xs: "/nonexistent".into(),
                ssh: None,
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
