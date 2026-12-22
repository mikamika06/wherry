use std::io;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::time::timeout;
use wherry_core::{Error, Log, Result};

use crate::reply::{Reply, ReplyBuilder, decode};
use crate::stream::Stream;

const MAX_LINE: usize = 64 * 1024;
const MAX_LINES: usize = 100_000;

pub struct Control {
    reader: BufReader<Stream>,
    log: Log,
    source: String,
    timeout: Duration,
}

pub fn mask(cmd: &str) -> &str {
    if cmd.len() >= 4 && cmd[..4].eq_ignore_ascii_case("PASS") { "PASS ********" } else { cmd }
}

fn verb(cmd: &str) -> &str {
    cmd.split(' ').next().unwrap_or(cmd)
}

impl Control {
    pub fn new(stream: Stream, log: Log, source: String, timeout: Duration) -> Self {
        Control { reader: BufReader::new(stream), log, source, timeout }
    }

    pub fn stream(&self) -> &Stream {
        self.reader.get_ref()
    }

    pub fn into_stream(self) -> Result<Stream> {
        if !self.reader.buffer().is_empty() {
            return Err(Error::Protocol("the server sent data before the TLS handshake".into()));
        }
        Ok(self.reader.into_inner())
    }

    pub async fn send(&mut self, cmd: &str) -> Result<()> {
        self.log.command(&self.source, mask(cmd));
        let mut line = Vec::with_capacity(cmd.len() + 2);
        line.extend_from_slice(cmd.as_bytes());
        line.extend_from_slice(b"\r\n");
        let w = self.reader.get_mut();
        let fut = async {
            w.write_all(&line).await?;
            w.flush().await
        };
        match timeout(self.timeout, fut).await {
            Err(_) => Err(Error::Timeout(format!("sending {}", verb(cmd)))),
            Ok(Err(e)) => Err(Error::Connection(format!("sending {}: {e}", verb(cmd)))),
            Ok(Ok(())) => Ok(()),
        }
    }

    pub async fn reply(&mut self) -> Result<Reply> {
        self.reply_within(self.timeout).await
    }

    pub async fn reply_within(&mut self, limit: Duration) -> Result<Reply> {
        let mut builder = ReplyBuilder::default();
        loop {
            let raw = match timeout(limit, read_line(&mut self.reader, MAX_LINE)).await {
                Err(_) => {
                    return Err(Error::Timeout(format!("no reply from the server within {} s", limit.as_secs())));
                }
                Ok(Err(e)) => return Err(Error::Connection(format!("reading the server reply: {e}"))),
                Ok(Ok(None)) => return Err(Error::Connection("the server closed the connection".into())),
                Ok(Ok(Some(l))) => l,
            };
            let text = decode(&raw);
            if !text.trim().is_empty() || builder.line_count() > 0 {
                self.log.response(&self.source, text.clone());
            }
            match builder.push(text) {
                Ok(Some(r)) => return Ok(r),
                Ok(None) => {}
                Err(m) => return Err(Error::Protocol(m)),
            }
            if builder.line_count() > MAX_LINES {
                return Err(Error::Protocol("reply from the server is too long".into()));
            }
        }
    }

    pub async fn cmd(&mut self, cmd: &str) -> Result<Reply> {
        self.send(cmd).await?;
        self.reply().await
    }

    pub async fn shutdown(&mut self) {
        let _ = timeout(Duration::from_secs(2), self.reader.get_mut().shutdown()).await;
    }
}

async fn read_line<R: AsyncBufRead + Unpin>(r: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return if out.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed in the middle of a reply"))
            };
        }
        match buf.iter().position(|&b| b == b'\n') {
            Some(i) => {
                out.extend_from_slice(&buf[..i]);
                r.consume(i + 1);
                break;
            }
            None => {
                let n = buf.len();
                out.extend_from_slice(buf);
                r.consume(n);
            }
        }
        if out.len() > max {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "reply line too long"));
        }
    }
    if out.last() == Some(&b'\r') {
        out.pop();
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lines_with_mixed_endings() {
        let data: &[u8] = b"220-a\r\n220 b\nrest";
        let mut r = tokio::io::BufReader::new(data);
        assert_eq!(read_line(&mut r, 100).await.unwrap().unwrap(), b"220-a");
        assert_eq!(read_line(&mut r, 100).await.unwrap().unwrap(), b"220 b");
        assert!(read_line(&mut r, 100).await.is_err());
        let mut empty = tokio::io::BufReader::new(&b""[..]);
        assert!(read_line(&mut empty, 100).await.unwrap().is_none());
        let long = vec![b'x'; 300];
        let mut r = tokio::io::BufReader::with_capacity(16, &long[..]);
        assert!(read_line(&mut r, 100).await.is_err());
    }

    #[test]
    fn masks_password() {
        assert_eq!(mask("PASS hunter2"), "PASS ********");
        assert_eq!(mask("pass x"), "PASS ********");
        assert_eq!(mask("USER bob"), "USER bob");
    }
}
