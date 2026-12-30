//! The export as a read-only FUSE filesystem.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use fuser::{
    Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation, INodeNo,
    KernelConfig, LockOwner, OpenFlags, ReplyAttr, ReplyData, ReplyDirectory, ReplyEmpty,
    ReplyEntry, ReplyOpen, ReplyStatfs, Request,
};
use tokio::runtime::Handle as Runtime;
use tokio::sync::watch;

use crate::ahead::{CHUNK, Pattern, Speed};
use crate::client::{Failure, Link};
use crate::proto::{
    Attr, BAD_COOKIE, Body, Entry, Handle, Malformed, NAME_MAX, Reader, STALE, Statfs, op,
};

const EIO: i32 = 5;
const ENOENT: i32 = 2;
const ENAMETOOLONG: i32 = 36;
const ESTALE: i32 = 116;
const ROOT: u64 = 1;
/// How long the kernel may go without asking again. Opening a file always asks.
const NAME_TTL: Duration = Duration::from_secs(30);
const ATTR_TTL: Duration = Duration::from_secs(5);
/// Chunks kept, 32 MB: the read-ahead window and a little behind it.
const KEPT: usize = 128;

type Res<T> = Result<T, i32>;
type Chunk = Arc<Vec<u8>>;
type Pending = watch::Receiver<Option<Res<Chunk>>>;

struct Node {
    parent: u64,
    name: Vec<u8>,
    handle: Handle,
    attr: Attr,
    /// How many times the kernel was given this node and has not forgotten it.
    lookups: u64,
    /// `attr.change` when it was last opened: the kernel's cached pages are of it.
    opened: Option<u64>,
}

#[derive(Default)]
struct Nodes {
    by_ino: HashMap<u64, Node>,
    by_name: HashMap<(u64, Vec<u8>), u64>,
    last: u64,
}

struct Open {
    change: u64,
    size: u64,
    pattern: Pattern,
}

/// Which file, which version of it, which chunk.
type Key = (u64, u64, u64);

#[derive(Default)]
struct Chunks {
    map: HashMap<Key, Pending>,
    order: VecDeque<Key>,
}

struct Inner {
    /// For what a program waits for.
    demand: Link,
    /// For what is read ahead of it.
    ahead: Link,
    nodes: Mutex<Nodes>,
    files: Mutex<HashMap<u64, Open>>,
    folders: Mutex<HashMap<u64, Arc<Vec<Entry>>>>,
    next: std::sync::atomic::AtomicU64,
    chunks: Mutex<Chunks>,
    speed: Mutex<(Speed, Option<Instant>)>,
    uid: u32,
    gid: u32,
}

pub struct Fs {
    runtime: Runtime,
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn eio(_: Malformed) -> i32 {
    EIO
}

impl Fs {
    pub fn new(runtime: Runtime, demand: Link, ahead: Link, root: (Handle, Attr)) -> Self {
        let mut nodes = Nodes {
            last: ROOT,
            ..Nodes::default()
        };
        nodes.by_ino.insert(
            ROOT,
            Node {
                parent: ROOT,
                name: Vec::new(),
                handle: root.0,
                attr: root.1,
                lookups: 1,
                opened: None,
            },
        );
        Self {
            runtime,
            inner: Arc::new(Inner {
                demand,
                ahead,
                nodes: Mutex::new(nodes),
                files: Mutex::default(),
                folders: Mutex::default(),
                next: 1.into(),
                chunks: Mutex::default(),
                speed: Mutex::default(),
                uid: rustix::process::getuid().as_raw(),
                gid: rustix::process::getgid().as_raw(),
            }),
        }
    }
}

impl Inner {
    fn handle(&self, ino: u64) -> Res<Handle> {
        lock(&self.nodes)
            .by_ino
            .get(&ino)
            .map(|n| n.handle)
            .ok_or(ESTALE)
    }

    /// A request about a node. A server that was restarted knows none of the
    /// old handles, so the node is found again by its path.
    async fn call(&self, link: &Link, opcode: u16, ino: u64, args: &[u8]) -> Res<Vec<u8>> {
        let body = |h: Handle| Body::default().bytes(&h).bytes(args);
        match link.call(opcode, body(self.handle(ino)?)).await {
            Err(Failure::Status(STALE)) => {
                let handle = self.find_again(ino).await?;
                link.call(opcode, body(handle)).await
            }
            other => other,
        }
        .map_err(Failure::errno)
    }

    async fn find_again(&self, ino: u64) -> Res<Handle> {
        let mut path = Vec::new();
        {
            let nodes = lock(&self.nodes);
            let mut at = ino;
            while at != ROOT {
                let node = nodes.by_ino.get(&at).ok_or(ESTALE)?;
                path.push((at, node.name.clone(), node.attr.ino));
                at = node.parent;
            }
        }
        let (mut handle, attr) = self.demand.root().await.map_err(|_| EIO)?;
        self.update(ROOT, handle, attr);
        for (at, name, was) in path.into_iter().rev() {
            let body = Body::default().bytes(&handle).string(&name);
            let reply = self
                .demand
                .call(op::LOOKUP, body)
                .await
                .map_err(Failure::errno)?;
            let mut r = Reader::new(&reply);
            let attr;
            (handle, attr) = (r.handle().map_err(eio)?, r.attr().map_err(eio)?);
            if attr.ino != was {
                return Err(ESTALE); // another file has this name now
            }
            self.update(at, handle, attr);
        }
        Ok(handle)
    }

    fn update(&self, ino: u64, handle: Handle, attr: Attr) {
        if let Some(node) = lock(&self.nodes).by_ino.get_mut(&ino) {
            node.handle = handle;
            node.attr = attr;
        }
    }

    async fn lookup(&self, parent: u64, name: &[u8]) -> Res<FileAttr> {
        if name.len() > NAME_MAX {
            return Err(ENAMETOOLONG);
        }
        let mut args = (name.len() as u16).to_le_bytes().to_vec();
        args.extend_from_slice(name);
        let reply = self.call(&self.demand, op::LOOKUP, parent, &args).await?;
        let mut r = Reader::new(&reply);
        let (handle, attr) = (r.handle().map_err(eio)?, r.attr().map_err(eio)?);

        let mut nodes = lock(&self.nodes);
        let key = (parent, name.to_vec());
        if let Some(&ino) = nodes.by_name.get(&key)
            && let Some(node) = nodes.by_ino.get_mut(&ino)
            && node.attr.ino == attr.ino
        {
            node.handle = handle;
            node.attr = attr;
            node.lookups += 1;
            return Ok(self.attributes(ino, &attr));
        }
        // New, or another file under the name: that one gets its own number.
        nodes.last += 1;
        let ino = nodes.last;
        nodes.by_name.insert(key.clone(), ino);
        nodes.by_ino.insert(
            ino,
            Node {
                parent,
                name: key.1,
                handle,
                attr,
                lookups: 1,
                opened: None,
            },
        );
        Ok(self.attributes(ino, &attr))
    }

    fn forget(&self, ino: u64, count: u64) {
        let mut nodes = lock(&self.nodes);
        let Some(node) = nodes.by_ino.get_mut(&ino) else {
            return;
        };
        node.lookups = node.lookups.saturating_sub(count);
        if ino == ROOT || node.lookups > 0 {
            return;
        }
        if let Some(node) = nodes.by_ino.remove(&ino) {
            let key = (node.parent, node.name);
            if nodes.by_name.get(&key) == Some(&ino) {
                nodes.by_name.remove(&key);
            }
        }
    }

    async fn getattr(&self, ino: u64) -> Res<Attr> {
        let reply = self.call(&self.demand, op::GETATTR, ino, &[]).await?;
        let attr = Reader::new(&reply).attr().map_err(eio)?;
        if let Some(node) = lock(&self.nodes).by_ino.get_mut(&ino) {
            node.attr = attr;
        }
        Ok(attr)
    }

    /// The server reads as its own user and the mount belongs to one user, so
    /// everything is shown as theirs and readable.
    fn attributes(&self, ino: u64, a: &Attr) -> FileAttr {
        let time = |(sec, nsec): (i64, u32)| {
            let nsec = Duration::from_nanos(nsec.into());
            let secs = Duration::from_secs(sec.unsigned_abs());
            let base = if sec < 0 {
                SystemTime::UNIX_EPOCH.checked_sub(secs)
            } else {
                SystemTime::UNIX_EPOCH.checked_add(secs)
            };
            base.and_then(|t| t.checked_add(nsec))
                .unwrap_or(SystemTime::UNIX_EPOCH)
        };
        let kind = match a.mode & 0o170_000 {
            0o040_000 => FileType::Directory,
            0o120_000 => FileType::Symlink,
            0o020_000 => FileType::CharDevice,
            0o060_000 => FileType::BlockDevice,
            0o010_000 => FileType::NamedPipe,
            0o140_000 => FileType::Socket,
            _ => FileType::RegularFile,
        };
        FileAttr {
            ino: INodeNo(ino),
            size: a.size,
            blocks: a.blocks,
            atime: time(a.atime),
            mtime: time(a.mtime),
            ctime: time(a.ctime),
            crtime: SystemTime::UNIX_EPOCH,
            kind,
            perm: if kind == FileType::Directory {
                0o555
            } else {
                0o444
            },
            nlink: a.nlink,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: a.blksize,
            flags: 0,
        }
    }

    async fn list(&self, ino: u64) -> Res<Vec<Entry>> {
        'again: for _ in 0..3 {
            let mut entries: Vec<Entry> = Vec::new();
            let (mut cookie, mut verifier) = (0u64, 0u64);
            loop {
                let mut args = Vec::new();
                args.extend_from_slice(&cookie.to_le_bytes());
                args.extend_from_slice(&verifier.to_le_bytes());
                args.extend_from_slice(&(1u32 << 20).to_le_bytes());
                args.extend_from_slice(&[0; 4]);
                let body = Body::default().bytes(&self.handle(ino)?).bytes(&args);
                let page = match self.demand.call(op::READDIR, body).await {
                    Ok(reply) => Reader::new(&reply).page().map_err(eio)?,
                    // It changed while it was being read.
                    Err(Failure::Status(BAD_COOKIE)) => continue 'again,
                    Err(Failure::Status(STALE)) => {
                        self.find_again(ino).await?;
                        continue 'again;
                    }
                    Err(e) => return Err(e.errno()),
                };
                verifier = page.verifier;
                if let Some(last) = page.entries.last() {
                    cookie = last.next;
                }
                entries.extend(page.entries);
                if page.eof {
                    return Ok(entries);
                }
            }
        }
        Err(EIO)
    }

    async fn open(&self, ino: u64) -> Res<(u64, FopenFlags)> {
        let attr = self.getattr(ino).await?;
        let same = {
            let mut nodes = lock(&self.nodes);
            let node = nodes.by_ino.get_mut(&ino).ok_or(ESTALE)?;
            node.opened.replace(attr.change) == Some(attr.change)
        };
        let fh = self.number();
        lock(&self.files).insert(
            fh,
            Open {
                change: attr.change,
                size: attr.size,
                pattern: Pattern::default(),
            },
        );
        let flags = if same {
            FopenFlags::FOPEN_KEEP_CACHE
        } else {
            FopenFlags::empty()
        };
        Ok((fh, flags))
    }

    fn number(&self) -> u64 {
        self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    async fn read(self: &Arc<Self>, ino: u64, fh: u64, offset: u64, len: u64) -> Res<Vec<u8>> {
        let (change, size, ahead) = {
            let mut files = lock(&self.files);
            let open = files.get_mut(&fh).ok_or(EIO)?;
            let ahead = open.pattern.read(offset, len, &lock(&self.speed).0);
            (open.change, open.size, ahead)
        };
        let end = offset.saturating_add(len).min(size);
        if offset >= end {
            return Ok(Vec::new());
        }
        let (first, last) = (offset / CHUNK, (end - 1) / CHUNK);
        let wanted: Vec<Pending> = (first..=last)
            .map(|i| self.chunk((ino, change, i), false))
            .collect();
        if ahead > 0 {
            for i in last + 1..=(end + ahead - 1).min(size - 1) / CHUNK {
                self.chunk((ino, change, i), true);
            }
        }
        let mut out = Vec::with_capacity((end - offset) as usize);
        for (i, mut pending) in (first..=last).zip(wanted) {
            let data = pending
                .wait_for(Option::is_some)
                .await
                .map_err(|_| EIO)?
                .clone()
                .ok_or(EIO)??;
            let at = i * CHUNK;
            let from = offset.max(at) - at;
            let to = (end - at).min(data.len() as u64);
            if from < to {
                out.extend_from_slice(&data[from as usize..to as usize]);
            }
            if (data.len() as u64) < CHUNK {
                break; // the end of the file
            }
        }
        Ok(out)
    }

    /// A chunk that is here, on its way, or asked for now.
    fn chunk(self: &Arc<Self>, key: Key, ahead: bool) -> Pending {
        let mut chunks = lock(&self.chunks);
        if let Some(pending) = chunks.map.get(&key) {
            return pending.clone();
        }
        let (tx, rx) = watch::channel(None);
        chunks.map.insert(key, rx.clone());
        chunks.order.push_back(key);
        while chunks.order.len() > KEPT {
            if let Some(old) = chunks.order.pop_front() {
                chunks.map.remove(&old);
            }
        }
        drop(chunks);
        let fs = self.clone();
        tokio::spawn(async move {
            let result = fs.fetch(key, ahead).await.map(Arc::new);
            if result.is_err() {
                // Not kept: the next read tries again.
                let mut chunks = lock(&fs.chunks);
                chunks.map.remove(&key);
                chunks.order.retain(|k| *k != key);
            }
            let _ = tx.send(Some(result));
        });
        rx
    }

    async fn fetch(&self, (ino, _, index): Key, ahead: bool) -> Res<Vec<u8>> {
        let link = if ahead { &self.ahead } else { &self.demand };
        let max = link.limits().await.map_or(CHUNK as u32, |l| l.max_io);
        let asked = Instant::now();
        let mut out = Vec::new();
        while (out.len() as u64) < CHUNK {
            let count = (CHUNK as u32 - out.len() as u32).min(max);
            let mut args = Vec::new();
            args.extend_from_slice(&(index * CHUNK + out.len() as u64).to_le_bytes());
            args.extend_from_slice(&count.to_le_bytes());
            args.extend_from_slice(&[0; 4]);
            let reply = self.call(link, op::READ, ino, &args).await?;
            let data = Reader::new(&reply).data().map_err(eio)?;
            if data.is_empty() {
                break;
            }
            if data.len() > count as usize {
                return Err(EIO);
            }
            if out.is_empty() && data.len() as u64 == CHUNK {
                // The usual case: one reply is the whole chunk.
                out = data.to_vec();
            } else {
                out.extend_from_slice(data);
            }
        }
        if ahead && out.len() as u64 == CHUNK {
            let mut speed = lock(&self.speed);
            let now = Instant::now();
            let since = speed.1.replace(now).map_or(asked, |last| last.max(asked));
            speed.0.note(CHUNK, now - since);
        }
        Ok(out)
    }

    async fn statfs(&self) -> Res<Statfs> {
        let reply = self.call(&self.demand, op::STATFS, ROOT, &[]).await?;
        Reader::new(&reply).statfs().map_err(eio)
    }
}

fn error(code: i32) -> Errno {
    Errno::from_i32(code)
}

impl Filesystem for Fs {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> std::io::Result<()> {
        // As far as the kernel allows; this program reads further ahead itself.
        if let Err(most) = config.set_max_readahead(1 << 20) {
            let _ = config.set_max_readahead(most);
        }
        Ok(())
    }

    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let (fs, name) = (self.inner.clone(), name.as_bytes().to_vec());
        self.runtime.spawn(async move {
            match fs.lookup(parent.0, &name).await {
                Ok(a) => reply.entry_with_ttls(&ATTR_TTL, &NAME_TTL, &a, Generation(0)),
                Err(e) => reply.error(error(e)),
            }
        });
    }

    fn forget(&self, _req: &Request, ino: INodeNo, nlookup: u64) {
        self.inner.forget(ino.0, nlookup);
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        let fs = self.inner.clone();
        self.runtime.spawn(async move {
            match fs.getattr(ino.0).await {
                Ok(a) => reply.attr(&ATTR_TTL, &fs.attributes(ino.0, &a)),
                Err(e) => reply.error(error(e)),
            }
        });
    }

    /// The protocol has no way to ask where a link leads yet, so every link
    /// looks broken, which is a case programs know.
    fn readlink(&self, _req: &Request, _ino: INodeNo, reply: ReplyData) {
        reply.error(error(ENOENT));
    }

    fn open(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, _kill: bool, reply: ReplyOpen) {
        let fs = self.inner.clone();
        self.runtime.spawn(async move {
            match fs.open(ino.0).await {
                Ok((fh, flags)) => reply.opened(FileHandle(fh), flags),
                Err(e) => reply.error(error(e)),
            }
        });
    }

    fn read(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let fs = self.inner.clone();
        self.runtime.spawn(async move {
            match fs.read(ino.0, fh.0, offset, size.into()).await {
                Ok(data) => reply.data(&data),
                Err(e) => reply.error(error(e)),
            }
        });
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        lock(&self.inner.files).remove(&fh.0);
        reply.ok();
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        let fs = self.inner.clone();
        self.runtime.spawn(async move {
            match fs.list(ino.0).await {
                Ok(entries) => {
                    let fh = fs.number();
                    lock(&fs.folders).insert(fh, Arc::new(entries));
                    reply.opened(FileHandle(fh), FopenFlags::empty());
                }
                Err(e) => reply.error(error(e)),
            }
        });
    }

    fn readdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let Some(entries) = lock(&self.inner.folders).get(&fh.0).cloned() else {
            return reply.error(error(EIO));
        };
        let dots = [(ino, "."), (ino, "..")];
        for (i, (ino, name)) in dots.iter().enumerate().skip(offset as usize) {
            if reply.add(*ino, i as u64 + 1, FileType::Directory, name) {
                return reply.ok();
            }
        }
        for (i, e) in entries
            .iter()
            .enumerate()
            .skip((offset as usize).saturating_sub(2))
        {
            let kind = match e.kind {
                2 => FileType::Directory,
                3 => FileType::Symlink,
                4 => FileType::CharDevice,
                5 => FileType::BlockDevice,
                6 => FileType::NamedPipe,
                7 => FileType::Socket,
                _ => FileType::RegularFile,
            };
            let ino = INodeNo(e.ino.max(1));
            if reply.add(ino, i as u64 + 3, kind, OsStr::from_bytes(&e.name)) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        reply: ReplyEmpty,
    ) {
        lock(&self.inner.folders).remove(&fh.0);
        reply.ok();
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        let fs = self.inner.clone();
        self.runtime.spawn(async move {
            match fs.statfs().await {
                Ok(s) => reply.statfs(
                    s.blocks, s.bfree, s.bavail, s.files, s.ffree, s.bsize, s.namemax, s.bsize,
                ),
                Err(e) => reply.error(error(e)),
            }
        });
    }
}
