//! Where the library reads sources from. rpimc reads the local filesystem
//! (shares are kernel mounts); mpimc, on a phone, reads SMB and NFS itself
//! and supplies its own `Vfs`. A source's path is whatever the `Vfs`
//! understands: `/mnt/movies` here, `nfs://freya/mnt/raid6/movies` there.
//!
//! A scan asks for one recursive walk and answers every other question
//! (local artwork, whether a folder holds one film) from that listing, so a
//! remote `Vfs` costs one walk, not a stat per candidate file.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, ensure};
use walkdir::WalkDir;

/// One file below a walked root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VfsEntry {
    pub path: PathBuf,
    pub size: u64,
    /// Seconds since the epoch; 0 if unknown.
    pub mtime: i64,
}

pub trait Vfs: Send + Sync {
    /// Every regular file below `root`, at any depth. Unreadable entries
    /// are skipped; an unreadable `root` fails, so a dead share never
    /// marks the library missing. `progress` gets the running count of
    /// entries visited.
    fn walk(&self, root: &Path, progress: &mut dyn FnMut(u32)) -> Result<Vec<VfsEntry>>;

    fn walk_while(
        &self,
        root: &Path,
        progress: &mut dyn FnMut(u32),
        _strict: bool,
        active: &dyn Fn() -> bool,
    ) -> Result<Vec<VfsEntry>> {
        ensure!(active(), "scan cancelled");
        self.walk(root, progress)
    }

    /// Size and mtime of one file.
    fn stat(&self, path: &Path) -> Result<VfsEntry>;

    /// A small file whole: artwork, NFOs.
    fn read(&self, path: &Path) -> Result<Vec<u8>>;
}

/// The local filesystem, links followed.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalFs;

fn mtime(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

impl Vfs for LocalFs {
    fn walk(&self, root: &Path, progress: &mut dyn FnMut(u32)) -> Result<Vec<VfsEntry>> {
        self.walk_while(root, progress, false, &|| true)
    }

    fn walk_while(
        &self,
        root: &Path,
        progress: &mut dyn FnMut(u32),
        strict: bool,
        active: &dyn Fn() -> bool,
    ) -> Result<Vec<VfsEntry>> {
        ensure!(active(), "scan cancelled");
        std::fs::read_dir(root).with_context(|| format!("reading {}", root.display()))?;
        let mut out = Vec::new();
        let mut visited = 0u32;
        let mut walk = WalkDir::new(root).follow_links(true).into_iter();
        loop {
            ensure!(active(), "scan cancelled");
            let Some(entry) = walk.next() else { break };
            let entry = match entry {
                Ok(entry) => entry,
                Err(error)
                    if error.loop_ancestor().is_some()
                        || (error.depth() != 0
                            && (!strict || error.path().is_some_and(|p| p.is_symlink()))
                            && error
                                .io_error()
                                .is_some_and(|err| err.kind() == std::io::ErrorKind::NotFound)) =>
                {
                    continue;
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("walking {}", root.display()));
                }
            };
            visited += 1;
            if visited.is_multiple_of(250) {
                progress(visited);
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(error)
                    if !strict
                        && error
                            .io_error()
                            .is_some_and(|err| err.kind() == std::io::ErrorKind::NotFound) =>
                {
                    continue;
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("reading {}", entry.path().display()));
                }
            };
            out.push(VfsEntry {
                path: entry.path().to_path_buf(),
                size: meta.len(),
                mtime: mtime(&meta),
            });
        }
        progress(visited);
        Ok(out)
    }

    fn stat(&self, path: &Path) -> Result<VfsEntry> {
        let meta =
            std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(VfsEntry {
            path: path.to_path_buf(),
            size: meta.len(),
            mtime: mtime(&meta),
        })
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        std::fs::read(path).with_context(|| format!("reading {}", path.display()))
    }
}

/// A walk's result, indexed for the questions a scan asks of it.
pub(crate) struct Listing {
    pub files: Vec<VfsEntry>,
    all: HashSet<PathBuf>,
    by_dir: HashMap<PathBuf, Vec<usize>>,
}

pub(crate) fn stable_id_stamp(ids: &HashMap<String, String>) -> String {
    let mut entries: Vec<_> = ids.iter().collect();
    entries.sort_unstable();
    let mut hash = DefaultHasher::new();
    entries.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

impl Listing {
    pub fn new(files: Vec<VfsEntry>) -> Self {
        let all = files.iter().map(|f| f.path.clone()).collect();
        let mut by_dir: HashMap<PathBuf, Vec<usize>> = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            if let Some(dir) = f.path.parent() {
                by_dir.entry(dir.to_path_buf()).or_default().push(i);
            }
        }
        Self { files, all, by_dir }
    }

    pub fn is_file(&self, path: &Path) -> bool {
        self.all.contains(path)
    }

    /// Files directly inside `dir`.
    pub fn files_in<'a>(&'a self, dir: &Path) -> impl Iterator<Item = &'a Path> {
        self.by_dir
            .get(dir)
            .into_iter()
            .flatten()
            .map(|&i| self.files[i].path.as_path())
    }

    pub fn sidecar_stamp(&self) -> String {
        let mut sidecars: Vec<_> = self
            .files
            .iter()
            .filter(|file| {
                file.path.extension().is_some_and(|ext| ext == "nfo")
                    || file
                        .path
                        .file_name()
                        .is_some_and(|name| name == "series.json")
            })
            .collect();
        sidecars.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let mut hash = DefaultHasher::new();
        for file in sidecars {
            (&file.path, file.size, file.mtime).hash(&mut hash);
        }
        format!("{:016x}", hash.finish())
    }

    pub fn stable_series_ids(
        &self,
        vfs: &dyn Vfs,
        root: &Path,
        strict: bool,
        active: &dyn Fn() -> bool,
    ) -> Result<HashMap<String, String>> {
        let mut ids = HashMap::new();
        for file in &self.files {
            let Ok(relative) = file.path.strip_prefix(root) else {
                continue;
            };
            if relative
                .file_name()
                .is_none_or(|name| name != "series.json")
                || relative.components().count() != 2
            {
                continue;
            }
            let Some(folder) = relative.parent().and_then(Path::to_str) else {
                continue;
            };
            ensure!(active(), "scan cancelled");
            let bytes = match vfs.read(&file.path) {
                Ok(bytes) => bytes,
                Err(error) if strict => return Err(error),
                Err(_) => continue,
            };
            let Ok(json) = serde_json::from_slice::<serde_json::Value>(
                bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
            ) else {
                continue;
            };
            if let Some(id) = json["id"]
                .as_str()
                .map(str::trim)
                .filter(|id| !id.is_empty() && id.len() <= 256)
            {
                ids.insert(folder.to_owned(), id.to_owned());
            }
        }
        Ok(ids)
    }
}
