//! The xsfs wire format, draft 1: xcaliburv2's `xs/docs/xsfs-protocol.md`. The
//! sample frames in `tests/golden` come from there.

pub const HEADER: usize = 24;
pub const NAME_MAX: usize = 255;
const MAGIC: u32 = 0x3146_5358;
const VERSION: u16 = 1;

pub mod op {
    pub const HELLO: u16 = 1;
    pub const MOUNT: u16 = 2;
    pub const GETATTR: u16 = 3;
    pub const LOOKUP: u16 = 4;
    pub const READDIR: u16 = 5;
    pub const READ: u16 = 6;
    pub const STATFS: u16 = 7;
}

/// Reply statuses this client acts on; the rest only become an errno.
pub const STALE: u32 = 70;
pub const BAD_COOKIE: u32 = 10001;

pub type Handle = [u8; 16];

/// A frame that does not hold what the protocol says it does.
#[derive(Debug, PartialEq, Eq)]
pub struct Malformed;

type Res<T> = Result<T, Malformed>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub length: u32,
    pub opcode: u16,
    pub reply: bool,
    pub id: u64,
    pub status: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attr {
    pub mode: u32,
    pub nlink: u32,
    pub size: u64,
    pub blocks: u64,
    pub ino: u64,
    /// Differs whenever the data or attributes do.
    pub change: u64,
    pub blksize: u32,
    pub atime: (i64, u32),
    pub mtime: (i64, u32),
    pub ctime: (i64, u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub next: u64,
    pub ino: u64,
    pub kind: u8,
    pub name: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub credits: u16,
    pub max_frame: u32,
    pub max_io: u32,
}

#[derive(Debug)]
pub struct Page {
    pub verifier: u64,
    pub eof: bool,
    pub entries: Vec<Entry>,
}

pub struct Statfs {
    pub blocks: u64,
    pub bfree: u64,
    pub bavail: u64,
    pub files: u64,
    pub ffree: u64,
    pub bsize: u32,
    pub namemax: u32,
}

/// A request's body.
#[derive(Default)]
pub struct Body(Vec<u8>);

impl Body {
    pub fn bytes(mut self, b: &[u8]) -> Self {
        self.0.extend_from_slice(b);
        self
    }
    pub fn u16(self, v: u16) -> Self {
        self.bytes(&v.to_le_bytes())
    }
    pub fn u32(self, v: u32) -> Self {
        self.bytes(&v.to_le_bytes())
    }
    pub fn u64(self, v: u64) -> Self {
        self.bytes(&v.to_le_bytes())
    }
    /// Names are checked against [`NAME_MAX`] before they get here.
    pub fn string(self, s: &[u8]) -> Self {
        self.u16(s.len() as u16).bytes(s)
    }

    pub fn hello(max_frame: u32, max_io: u32, credits: u16) -> Self {
        Self::default()
            .u32(MAGIC)
            .u16(VERSION)
            .u16(VERSION)
            .u32(max_frame)
            .u32(max_io)
            .u16(credits)
            .u16(0)
            .u64(0)
    }

    pub fn frame(&self, opcode: u16, id: u64) -> Vec<u8> {
        let mut f = Vec::with_capacity(HEADER + self.0.len());
        f.extend_from_slice(&((HEADER + self.0.len()) as u32).to_le_bytes());
        f.extend_from_slice(&opcode.to_le_bytes());
        f.extend_from_slice(&0u16.to_le_bytes());
        f.extend_from_slice(&id.to_le_bytes());
        f.extend_from_slice(&[0; 8]);
        f.extend_from_slice(&self.0);
        f
    }
}

pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Self(b)
    }
    pub fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n).ok_or(Malformed)?;
        self.0 = rest;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Res<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| Malformed)
    }
    fn u8(&mut self) -> Res<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Res<u16> {
        self.array().map(u16::from_le_bytes)
    }
    fn u32(&mut self) -> Res<u32> {
        self.array().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Res<u64> {
        self.array().map(u64::from_le_bytes)
    }

    pub fn header(&mut self) -> Res<Header> {
        let (length, opcode, flags) = (self.u32()?, self.u16()?, self.u16()?);
        let (id, status) = (self.u64()?, self.u32()?);
        self.take(4)?;
        Ok(Header {
            length,
            opcode,
            reply: flags == 1,
            id,
            status,
        })
    }

    pub fn hello(&mut self) -> Res<Limits> {
        if self.u16()? != VERSION {
            return Err(Malformed);
        }
        let limits = Limits {
            credits: self.u16()?,
            max_frame: self.u32()?,
            max_io: self.u32()?,
        };
        if limits.credits == 0 || limits.max_io == 0 || limits.max_frame < 4096 {
            return Err(Malformed);
        }
        Ok(limits)
    }

    pub fn handle(&mut self) -> Res<Handle> {
        self.array()
    }

    pub fn attr(&mut self) -> Res<Attr> {
        let (mode, nlink) = (self.u32()?, self.u32()?);
        self.take(16)?; // the server's owner and device numbers mean nothing here
        let (size, blocks, ino, change) = (self.u64()?, self.u64()?, self.u64()?, self.u64()?);
        let atime_sec = self.u64()? as i64;
        let (atime_nsec, blksize) = (self.u32()?, self.u32()?);
        let mtime = (self.u64()? as i64, self.u32()?);
        self.take(4)?;
        let ctime = (self.u64()? as i64, self.u32()?);
        self.take(4)?;
        Ok(Attr {
            mode,
            nlink,
            size,
            blocks,
            ino,
            change,
            blksize,
            atime: (atime_sec, atime_nsec),
            mtime,
            ctime,
        })
    }

    pub fn page(&mut self) -> Res<Page> {
        let verifier = self.u64()?;
        let count = self.u32()?;
        let eof = self.u8()? != 0;
        self.take(3)?;
        let mut entries = Vec::new();
        for _ in 0..count {
            let (next, ino, kind) = (self.u64()?, self.u64()?, self.u8()?);
            self.take(1)?;
            let len = self.u16()?;
            let name = self.take(len.into())?.to_vec();
            // A name goes to the kernel as one path component.
            if name.is_empty()
                || name.len() > NAME_MAX
                || name == b"."
                || name == b".."
                || name.iter().any(|b| matches!(b, 0 | b'/'))
            {
                return Err(Malformed);
            }
            entries.push(Entry {
                next,
                ino,
                kind,
                name,
            });
        }
        if entries.is_empty() && !eof {
            return Err(Malformed); // would be asked for forever
        }
        Ok(Page {
            verifier,
            eof,
            entries,
        })
    }

    pub fn data(&mut self) -> Res<&'a [u8]> {
        let count = self.u32()?;
        self.take(4)?;
        self.take(count as usize)
    }

    pub fn statfs(&mut self) -> Res<Statfs> {
        Ok(Statfs {
            blocks: self.u64()?,
            bfree: self.u64()?,
            bavail: self.u64()?,
            files: self.u64()?,
            ffree: self.u64()?,
            bsize: self.u32()?,
            namemax: self.u32()?,
        })
    }
}

/// The Linux errno for a reply's status, by the protocol's table.
pub fn errno(status: u32) -> i32 {
    match status {
        1 | 2 | 5 | 13 | 17 | 18 | 20 | 21 | 22 | 27 | 28 | 30 | 36 | 39 => status as i32,
        STALE => 116,
        10002 => 9,
        10003 => 71,
        10004 => 95,
        _ => 5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden(text: &str) -> Vec<u8> {
        text.lines()
            .flat_map(|l| l.split('#').next().unwrap_or("").split_whitespace())
            .map(|b| u8::from_str_radix(b, 16).unwrap())
            .collect()
    }

    #[test]
    fn golden_frames() {
        let f = golden(include_str!("../tests/golden/lookup_request.hex"));
        let handle: Vec<u8> = (1..=16).collect();
        let body = Body::default().bytes(&handle).string(b"caf\xc3\xa9-\xff");
        assert_eq!(body.frame(op::LOOKUP, 0x1122_3344_5566_7788), f);

        let f = golden(include_str!("../tests/golden/read_reply.hex"));
        let mut r = Reader::new(&f);
        let h = r.header().unwrap();
        assert_eq!(
            (h.length, h.opcode, h.reply, h.id, h.status),
            (37, op::READ, true, 10, 0)
        );
        assert_eq!(r.data().unwrap(), b"hello");

        let f = golden(include_str!("../tests/golden/readdir_reply.hex"));
        let page = Reader::new(&f[HEADER..]).page().unwrap();
        assert_eq!((page.verifier, page.eof), (0xdead_beef_cafe_f00d, true));
        let names: Vec<_> = page.entries.iter().map(|e| (e.kind, &e.name[..])).collect();
        assert_eq!(names, [(2, &b"sub"[..]), (1, &b"a b.txt"[..])]);

        let f = golden(include_str!("../tests/golden/hello_reply.hex"));
        assert!(Reader::new(&f[HEADER..]).hello().is_ok());
        let f = golden(include_str!("../tests/golden/lookup_reply.hex"));
        let mut r = Reader::new(&f[HEADER..]);
        r.handle().unwrap();
        let a = r.attr().unwrap();
        assert_eq!(r.0.len(), 0, "an attribute block is 104 bytes");
        assert_ne!(a.mode, 0);
    }

    #[test]
    fn short_and_hostile_replies_are_refused() {
        let f = golden(include_str!("../tests/golden/readdir_reply.hex"));
        for n in HEADER..f.len() {
            assert!(Reader::new(&f[HEADER..n]).page().is_err(), "{n}");
        }
        let mut evil = f.clone();
        let at = evil.windows(3).position(|w| w == b"sub").unwrap();
        evil[at..at + 3].copy_from_slice(b"a/b");
        assert!(Reader::new(&evil[HEADER..]).page().is_err());
    }
}
