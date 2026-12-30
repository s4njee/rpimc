//! mpv's JSON IPC: newline-delimited JSON over a Unix socket.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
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
        tokio::time::timeout(timeout, async {
            loop {
                if let Some(status) = mpv.try_wait()? {
                    bail!("mpv exited ({status}) before opening its IPC socket");
                }
                if let Ok(stream) = UnixStream::connect(path).await {
                    let (r, w) = stream.into_split();
                    return Ok(Self {
                        reader: BufReader::new(r).lines(),
                        writer: w,
                    });
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .context("mpv did not open its IPC socket in time")?
    }

    pub async fn command(&mut self, args: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&json!({ "command": args }))?;
        line.push(b'\n');
        tokio::time::timeout(Duration::from_secs(1), self.writer.write_all(&line))
            .await
            .context("mpv IPC write timed out")??;
        Ok(())
    }
}
