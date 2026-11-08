//! Where the library reads sources from. rpimc reads the local filesystem
//! (shares are kernel mounts); mpimc, on a phone, reads SMB and NFS itself
//! and supplies its own `Vfs`. A source's path is whatever the `Vfs`
//! understands: `/mnt/movies` here, `nfs://freya/mnt/raid6/movies` there.
//!
//! A scan asks for one recursive walk and answers every other question
//! (local artwork, whether a folder holds one film) from that listing, so a
//! remote `Vfs` costs one walk, not a stat per candidate file.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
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
        std::fs::read_dir(root).with_context(|| format!("reading {}", root.display()))?;
        let mut out = Vec::new();
        let mut visited = 0u32;
        for entry in WalkDir::new(root).follow_links(true).into_iter().flatten() {
            visited += 1;
            if visited.is_multiple_of(250) {
                progress(visited);
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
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
}
