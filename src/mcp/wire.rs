use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    thread,
};

use anyhow::{Result, ensure};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAX_MESSAGE: u64 = 8 * 1024 * 1024;

pub(super) async fn read(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Option<Value>> {
    let mut line = Vec::new();
    let size = reader
        .take(MAX_MESSAGE + 1)
        .read_until(b'\n', &mut line)
        .await?;
    if size == 0 {
        return Ok(None);
    }
    ensure!(size as u64 <= MAX_MESSAGE, "oversized MCP message");
    Ok(Some(serde_json::from_slice(&line)?))
}

pub(super) async fn write(writer: &mut (impl AsyncWrite + Unpin), message: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await?;
    Ok(())
}

// The client waits for each reply without closing stdin. Flush both ways
// before reading another chunk, even when stdout is a pipe.
fn pump(mut from: impl Read, mut to: impl Write) -> io::Result<()> {
    let mut bytes = [0; 16384];
    loop {
        let n = from.read(&mut bytes)?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&bytes[..n])?;
        to.flush()?;
    }
}

// This mode owns the whole guest subprocess. A blocked stdin thread must
// not keep the process alive after the launcher closes its end.
pub(crate) fn relay(path: &Path) -> Result<()> {
    let mut socket = UnixStream::connect(path)?;
    let mut upstream = socket.try_clone()?;
    thread::Builder::new().spawn(move || {
        let _ = pump(io::stdin().lock(), &mut upstream);
        let _ = upstream.shutdown(Shutdown::Write);
    })?;
    pump(&mut socket, io::stdout().lock())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_flushes_before_the_next_request() -> io::Result<()> {
        let (mut sender, input) = UnixStream::pair()?;
        let (output, mut receiver) = UnixStream::pair()?;
        receiver.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
        let worker = thread::spawn(move || pump(input, io::BufWriter::new(output)));
        for line in [b"first\n", b"again\n"] {
            sender.write_all(line)?;
            let mut reply = [0; 6];
            receiver.read_exact(&mut reply)?;
            assert_eq!(&reply, line);
        }
        drop(sender);
        worker.join().unwrap()
    }

    #[tokio::test]
    async fn frames_are_bounded_and_independent() {
        let mut bytes = &b"{\"id\":1}\r\n{\"id\":2}\n"[..];
        assert_eq!(read(&mut bytes).await.unwrap().unwrap()["id"], 1);
        assert_eq!(read(&mut bytes).await.unwrap().unwrap()["id"], 2);
        assert!(read(&mut bytes).await.unwrap().is_none());
        let oversized = tokio::io::repeat(b' ');
        let mut reader = tokio::io::BufReader::new(oversized);
        assert!(
            read(&mut reader)
                .await
                .unwrap_err()
                .to_string()
                .contains("oversized")
        );
    }
}
