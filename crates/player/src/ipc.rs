//! mpv's JSON IPC: newline-delimited JSON over a Unix socket.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::Child;

pub struct Ipc {
    pub reader: Lines<BufReader<OwnedReadHalf>>,
    pub writer: OwnedWriteHalf,
}

impl Ipc {
    /// Connects once mpv has created its socket; fails if mpv exits first.
    pub async fn connect(path: &Path, mpv: &mut Child, timeout: Duration) -> Result<Self> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = mpv.try_wait()? {
                bail!("mpv exited ({status}) before opening its IPC socket");
            }
            match UnixStream::connect(path).await {
                Ok(stream) => {
                    let (r, w) = stream.into_split();
                    return Ok(Self {
                        reader: BufReader::new(r).lines(),
                        writer: w,
                    });
                }
                Err(_) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(50)).await
                }
                Err(e) => bail!("mpv IPC socket never opened: {e}"),
            }
        }
    }

    pub async fn command(&mut self, args: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&json!({ "command": args }))?;
        line.push(b'\n');
        self.writer.write_all(&line).await?;
        Ok(())
    }
}
