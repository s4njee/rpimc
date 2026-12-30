//! Identify Linux share mounts without touching the mounted filesystems.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, ensure};

use crate::Source;

#[cfg(target_os = "linux")]
const MOUNTINFO: &str = "/proc/self/mountinfo";

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Mount {
    id: u64,
    path: PathBuf,
    fs: String,
}

impl Mount {
    pub fn is_current(&self, root: &Path) -> bool {
        MountTable::read().covering(root) == Some(self)
    }

    /// Keep the mount ID assigned until the scan commits or is discarded.
    /// Opening the directory can block, so the scan worker owns this step.
    pub fn pin(&self, root: &Path) -> Result<File> {
        let file = File::open(root)?;
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
            let id = info
                .lines()
                .find_map(|line| line.strip_prefix("mnt_id:"))
                .and_then(|id| id.trim().parse().ok());
            ensure!(id == Some(self.id), "share mount changed");
        }
        ensure!(self.is_current(root), "share mount changed");
        Ok(file)
    }
}

pub enum Access {
    Local,
    Share {
        expected: PathBuf,
        mount: Option<Mount>,
        automount: bool,
    },
}

#[derive(Default)]
pub struct MountTable(Vec<Mount>);

impl MountTable {
    pub fn read() -> Self {
        #[cfg(target_os = "linux")]
        return Self::parse(&String::from_utf8_lossy(
            &std::fs::read(MOUNTINFO).unwrap_or_default(),
        ));

        #[cfg(not(target_os = "linux"))]
        {
            let contents = std::process::Command::new("/sbin/mount")
                .output()
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
                .unwrap_or_default();
            Self(
                contents
                    .lines()
                    .filter_map(|line| {
                        use std::hash::{DefaultHasher, Hash, Hasher};
                        let (_, target) = line.split_once(" on ")?;
                        let (path, fs) = target.rsplit_once(" (")?;
                        let fs = fs.split([',', ')']).next()?;
                        let mut identity = DefaultHasher::new();
                        line.hash(&mut identity);
                        let path = path.strip_prefix("/private/tmp/").map_or_else(
                            || PathBuf::from(path),
                            |tail| Path::new("/tmp").join(tail),
                        );
                        Some(Mount {
                            id: identity.finish(),
                            path,
                            fs: fs.into(),
                        })
                    })
                    .collect(),
            )
        }
    }

    #[cfg(any(target_os = "linux", test))]
    fn parse(contents: &str) -> Self {
        Self(
            contents
                .lines()
                .filter_map(|line| {
                    let (mount, filesystem) = line.split_once(" - ")?;
                    let mut fields = mount.split_whitespace();
                    Some(Mount {
                        id: fields.next()?.parse().ok()?,
                        path: decode_path(fields.nth(3)?),
                        fs: filesystem.split_whitespace().next()?.into(),
                    })
                })
                .collect(),
        )
    }

    fn covering(&self, root: &Path) -> Option<&Mount> {
        self.0
            .iter()
            .filter(|mount| root.starts_with(&mount.path))
            .max_by_key(|mount| mount.path.as_os_str().len())
    }

    pub fn access(&self, source: &Source, configured: &[PathBuf]) -> Access {
        let root = Path::new(&source.path);
        let covering = self.covering(root);
        let discovered = (source.origin == "zeroconf").then(|| root.to_path_buf());
        let required = source
            .network_mount
            .as_ref()
            .into_iter()
            .chain(discovered.as_ref())
            .chain(configured.iter().filter(|path| root.starts_with(path)))
            .max_by_key(|path| path.as_os_str().len());
        let mount = covering.filter(|mount| {
            required.is_none_or(|path| mount.path.starts_with(path))
                && (share_fs(&mount.fs)
                    || (required == Some(&mount.path) && mount.fs.starts_with("fuse")))
        });
        let expected = mount.map(|mount| &mount.path).or(required);
        let automount = covering.is_some_and(|mount| mount.fs == "autofs");
        match expected {
            Some(path) => Access::Share {
                expected: path.clone(),
                mount: mount.cloned(),
                automount,
            },
            None if automount => Access::Share {
                expected: covering.expect("autofs covers root").path.clone(),
                mount: None,
                automount,
            },
            None => Access::Local,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn is_mount_point(&self, path: &Path) -> bool {
        self.0.iter().any(|mount| mount.path == path)
    }
}

fn share_fs(fs: &str) -> bool {
    matches!(
        fs,
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "fuse.sshfs" | "fuse.xsfs"
    )
}

fn decode_path(path: &str) -> PathBuf {
    path.replace(r"\040", " ")
        .replace(r"\011", "\t")
        .replace(r"\012", "\n")
        .replace(r"\134", "\\")
        .into()
}

/// Also recognize a configured share on the first boot, before it mounts.
pub fn configured_mounts() -> Vec<PathBuf> {
    parse_fstab(&std::fs::read_to_string("/etc/fstab").unwrap_or_default())
}

fn parse_fstab(contents: &str) -> Vec<PathBuf> {
    contents
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default())
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let path = fields.nth(1)?;
            share_fs(fields.next()?).then(|| decode_path(path))
        })
        .collect()
}

/// Ask the filesystem to revalidate the root even if the kernel has a
/// cached directory entry. Run out of process so an unresponsive server
/// cannot tie up an async worker.
pub async fn check_root(root: &Path) -> Result<()> {
    let mut stat = tokio::process::Command::new("stat");
    stat.arg("-L");
    #[cfg(target_os = "linux")]
    stat.args(["--cached=never", "--"]);
    let status = tokio::time::timeout(
        Duration::from_secs(5),
        stat.arg(root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await
    .with_context(|| format!("share timed out: {}", root.display()))??;
    ensure!(status.success(), "share is unreachable: {}", root.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SourceKind;

    fn source(path: &str, origin: &str) -> Source {
        Source {
            id: 1,
            name: "Films".into(),
            path: path.into(),
            kind: SourceKind::Movies,
            origin: origin.into(),
            managed: false,
            health: "checking".into(),
            network_mount: None,
        }
    }

    #[test]
    fn a_share_must_cover_the_expected_mountpoint() {
        let fstab = parse_fstab(
            r"
# //example/old /media/old cifs noauto 0 0
nas:/export /media/my\040films nfs4 noauto 0 0
//nas/movies /media/movies cifs noauto 0 0
",
        );
        let mounts = MountTable::parse(
            r"
10 1 8:2 / / rw - ext4 /dev/sda2 rw
11 10 0:9 / /media rw - nfs4 nas:/media rw
12 11 0:73 / /media/my\040films rw - nfs4 nas:/export rw
13 11 0:74 / /media/movies rw - cifs //nas/movies rw
14 13 0:75 / /media/movies/hidden rw - tmpfs tmpfs rw
",
        );

        let mut films = source("/media/my films/2026", "config");
        let Access::Share {
            expected,
            mount: Some(nfs),
            ..
        } = mounts.access(&films, &fstab)
        else {
            panic!("mounted NFS source was missed");
        };
        assert_eq!(expected, Path::new("/media/my films"));
        films.network_mount = Some(expected);
        let parent_only = MountTable::parse("11 10 0:9 / /media rw - nfs4 nas:/media rw");
        assert!(matches!(
            parent_only.access(&films, &[]),
            Access::Share { mount: None, .. }
        ));

        let smb = source("/media/movies", "config");
        assert!(matches!(
            MountTable::default().access(&smb, &fstab),
            Access::Share { mount: None, .. }
        ));
        assert!(matches!(
            mounts.access(&smb, &fstab),
            Access::Share { mount: Some(_), .. }
        ));
        assert!(matches!(
            mounts.access(&source("/media/movies/hidden", "config"), &fstab),
            Access::Share { mount: None, .. }
        ));
        assert!(matches!(
            mounts.access(&source("/local", "config"), &fstab),
            Access::Local
        ));

        let remounted =
            MountTable::parse(r"15 11 0:75 / /media/my\040films rw - nfs4 nas:/export rw");
        let Access::Share {
            mount: Some(fresh), ..
        } = remounted.access(&films, &[])
        else {
            panic!("replacement NFS mount was missed");
        };
        assert_ne!(nfs, fresh);
    }

    #[test]
    fn missing_discovered_shares_and_automount_placeholders_are_offline() {
        let share = source("/media/rpimc/nas/movies", "zeroconf");
        assert!(matches!(
            MountTable::default().access(&share, &[]),
            Access::Share { mount: None, .. }
        ));
        let mounts = MountTable::parse("20 1 0:8 / /media/rpimc/nas/movies rw - autofs systemd rw");
        assert!(matches!(
            mounts.access(&share, &[]),
            Access::Share {
                mount: None,
                automount: true,
                ..
            }
        ));
    }
}
