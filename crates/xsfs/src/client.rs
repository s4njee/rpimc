//! A connection to an xsfs server that comes back after it is lost.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_rustls::TlsConnector;

use crate::proto::{Attr, Body, HEADER, Handle, Limits, Malformed, Reader, errno, op};

const EIO: i32 = 5;
/// Connecting, the TLS handshake and MOUNT together.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A link with requests waiting that brings nothing for this long is dead.
const SILENCE: Duration = Duration::from_secs(8);
/// How long one request survives lost connections before its caller gets EIO.
const PATIENCE: Duration = Duration::from_secs(20);
const MAX_FRAME: u32 = 1 << 20;

pub struct Target {
    pub addresses: Vec<SocketAddr>,
    pub name: ServerName<'static>,
    pub export: String,
    pub tls: Arc<rustls::ClientConfig>,
}

/// Why a request failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The server's answer.
    Status(u32),
    /// No answer, or one that makes no sense.
    Lost,
}

impl Failure {
    pub fn errno(self) -> i32 {
        match self {
            Self::Status(s) => errno(s),
            Self::Lost => EIO,
        }
    }
}

impl From<Malformed> for Failure {
    fn from(_: Malformed) -> Self {
        Self::Lost
    }
}

type Reply = Result<Vec<u8>, Failure>;
type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Reply>>>>;

struct Live {
    send: mpsc::Sender<Vec<u8>>,
    waiting: Waiting,
    dead: Arc<AtomicBool>,
    next: AtomicU64,
    credits: Semaphore,
    limits: Limits,
    root: (Handle, Attr),
}

/// One link. A client has two, so that what a player asks for does not queue
/// behind what is being read ahead: the server answers a link's requests in turn.
pub struct Link {
    target: Arc<Target>,
    live: tokio::sync::Mutex<Option<Arc<Live>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Link {
    pub fn new(target: Arc<Target>) -> Self {
        Self {
            target,
            live: tokio::sync::Mutex::new(None),
        }
    }

    /// The export's root, connecting if need be. One attempt.
    pub async fn root(&self) -> Result<(Handle, Attr), String> {
        Ok(self.live().await?.root)
    }

    pub async fn limits(&self) -> Result<Limits, String> {
        Ok(self.live().await?.limits)
    }

    async fn live(&self) -> Result<Arc<Live>, String> {
        let mut slot = self.live.lock().await;
        if let Some(live) = &*slot
            && !live.dead.load(Ordering::Acquire)
        {
            return Ok(live.clone());
        }
        let mut problems = Vec::new();
        for &address in &self.target.addresses {
            match timeout(CONNECT_TIMEOUT, connect(&self.target, address)).await {
                Ok(Ok(live)) => return Ok(slot.insert(Arc::new(live)).clone()),
                Ok(Err(e)) => problems.push(format!("{address}: {e}")),
                Err(_) => problems.push(format!("{address}: no answer")),
            }
        }
        Err(problems.join("; "))
    }

    /// Sends a request and returns its reply's body. Everything here only
    /// reads, so a request whose connection was lost is simply sent again.
    pub async fn call(&self, opcode: u16, body: Body) -> Reply {
        let deadline = Instant::now() + PATIENCE;
        let mut pause = Duration::from_millis(200);
        loop {
            let reply = match timeout_at(deadline, self.live()).await {
                Ok(Ok(live)) => live.call(opcode, &body).await,
                Ok(Err(_)) => Err(Failure::Lost),
                Err(_) => return Err(Failure::Lost),
            };
            if reply != Err(Failure::Lost) || Instant::now() + pause >= deadline {
                return reply;
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(Duration::from_secs(3));
        }
    }
}

impl Live {
    async fn call(&self, opcode: u16, body: &Body) -> Reply {
        let _credit = self.credits.acquire().await.map_err(|_| Failure::Lost)?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.waiting).insert(id, tx);
        // Checked after the insert: `fail` empties the table after setting it.
        if self.dead.load(Ordering::Acquire)
            || self.send.send(body.frame(opcode, id)).await.is_err()
        {
            lock(&self.waiting).remove(&id);
            return Err(Failure::Lost);
        }
        rx.await.unwrap_or(Err(Failure::Lost))
    }
}

/// Marks a connection dead and lets everyone waiting on it go.
fn fail(dead: &AtomicBool, waiting: &Waiting) {
    dead.store(true, Ordering::Release);
    lock(waiting).clear();
}

async fn connect(target: &Target, address: SocketAddr) -> Result<Live, String> {
    let tcp = TcpStream::connect(address)
        .await
        .map_err(|e| format!("connecting: {e}"))?;
    let _ = tcp.set_nodelay(true);
    let tls = TlsConnector::from(target.tls.clone())
        .connect(target.name.clone(), tcp)
        .await
        .map_err(|e| format!("TLS: {e}"))?;
    let (mut read, mut write) = tokio::io::split(tls);

    let waiting = Waiting::default();
    let dead = Arc::new(AtomicBool::new(false));
    let (send, mut queue) = mpsc::channel::<Vec<u8>>(64);
    let (w, d) = (waiting.clone(), dead.clone());
    tokio::spawn(async move {
        while let Some(frame) = queue.recv().await {
            let sent = async {
                write.write_all(&frame).await?;
                write.flush().await
            };
            if !matches!(timeout(SILENCE, sent).await, Ok(Ok(()))) {
                break;
            }
        }
        fail(&d, &w);
        let _ = timeout(Duration::from_secs(1), write.shutdown()).await;
    });
    let (w, d) = (waiting.clone(), dead.clone());
    tokio::spawn(async move {
        let _ = receive(&mut read, &w, &d).await;
        fail(&d, &w);
    });

    let mut live = Live {
        send,
        waiting,
        dead,
        next: AtomicU64::new(1),
        credits: Semaphore::new(1),
        limits: Limits {
            credits: 1,
            max_frame: 4096,
            max_io: 1,
        },
        root: Default::default(),
    };
    let refused = |what: &str, f: Failure| format!("{what}: {f:?}");
    // With TLS 1.3 a refused client certificate first shows here.
    let hello = live
        .call(op::HELLO, &Body::hello(MAX_FRAME, MAX_FRAME, 64))
        .await
        .map_err(|e| refused("the server refused this client's certificate or version", e))?;
    live.limits = Reader::new(&hello)
        .hello()
        .map_err(|_| "a malformed HELLO reply".to_owned())?;
    let mount = live
        .call(op::MOUNT, &Body::default().string(target.export.as_bytes()))
        .await
        .map_err(|e| refused("the export", e))?;
    let mut r = Reader::new(&mount);
    live.root = (|| {
        r.take(16)?;
        Ok::<_, Malformed>((r.handle()?, r.attr()?))
    })()
    .map_err(|_| "a malformed MOUNT reply".to_owned())?;
    live.credits
        .add_permits(usize::from(live.limits.credits) - 1);
    Ok(live)
}

async fn receive(
    read: &mut (impl AsyncReadExt + Unpin),
    waiting: &Waiting,
    dead: &AtomicBool,
) -> std::io::Result<()> {
    loop {
        let mut head = [0u8; HEADER];
        fill(read, &mut head, waiting, dead).await?;
        let bad = || std::io::Error::from(std::io::ErrorKind::InvalidData);
        let h = Reader::new(&head).header().map_err(|_| bad())?;
        if !h.reply || (h.length as usize) < HEADER || h.length > MAX_FRAME {
            return Err(bad());
        }
        let mut body = vec![0; h.length as usize - HEADER];
        fill(read, &mut body, waiting, dead).await?;
        if let Some(tx) = lock(waiting).remove(&h.id) {
            let _ = tx.send(match h.status {
                0 => Ok(body),
                s => Err(Failure::Status(s)),
            });
        }
    }
}

/// `read_exact` that gives up when nothing at all arrives for [`SILENCE`]
/// while an answer is due. A slow link that still brings data is left alone.
async fn fill(
    read: &mut (impl AsyncReadExt + Unpin),
    buf: &mut [u8],
    waiting: &Waiting,
    dead: &AtomicBool,
) -> std::io::Result<()> {
    let mut at = 0;
    let mut due = false;
    while at < buf.len() {
        match timeout(SILENCE / 2, read.read(&mut buf[at..])).await {
            Ok(Ok(0)) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(Ok(n)) => {
                at += n;
                due = false;
            }
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                let waits = at > 0 || !lock(waiting).is_empty();
                if dead.load(Ordering::Acquire) || (due && waits) {
                    return Err(std::io::ErrorKind::TimedOut.into());
                }
                due = waits;
            }
        }
    }
    Ok(())
}
