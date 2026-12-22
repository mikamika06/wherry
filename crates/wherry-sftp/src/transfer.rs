use std::collections::VecDeque;
use std::time::{Duration, Instant};

use futures_util::stream::FuturesOrdered;
use futures_util::{FutureExt, StreamExt};
use russh_sftp::client::RawSftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::SftpHandle;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use wherry_core::{Error, ProgressFn, Result};

use crate::errors;

const SLOW_SOURCE: Duration = Duration::from_millis(100);

pub struct ReadPlan {
    pub chunk: u32,
    pub depth: usize,
}

async fn fill_gap(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    pos: &mut u64,
    end: u64,
    sink: &mut (dyn AsyncWrite + Send + Unpin),
    progress: &mut ProgressFn<'_>,
    path: &str,
) -> Result<bool> {
    while *pos < end {
        let want = (end - *pos).min(u32::MAX as u64) as u32;
        match sftp.read(handle.clone(), *pos, want).await {
            Ok(d) if d.data.is_empty() => return Ok(true),
            Ok(d) => {
                if d.data.len() as u64 > want as u64 {
                    return Err(Error::Protocol(format!("{path}: the server sent more data than requested")));
                }
                sink.write_all(&d.data).await?;
                *pos += d.data.len() as u64;
                progress(d.data.len() as u64);
            }
            Err(e) if errors::is_eof(&e) => return Ok(true),
            Err(e) => return Err(errors::sftp(e, path)),
        }
    }
    Ok(false)
}

pub async fn download(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    offset: u64,
    sink: &mut (dyn AsyncWrite + Send + Unpin),
    mut progress: ProgressFn<'_>,
    plan: ReadPlan,
    path: &str,
) -> Result<u64> {
    let mut chunk = plan.chunk.max(1);
    let depth = plan.depth.max(1);
    let mut window = depth.min(4);
    let mut next = offset;
    let mut pos = offset;
    let mut gap: Option<(u64, u32)> = None;
    let mut size_request = std::pin::pin!(sftp.fstat(handle.clone()));
    let mut size_reply = (&mut size_request).now_or_never();
    let mut inflight = FuturesOrdered::new();
    loop {
        while inflight.len() < window {
            let off = next;
            let len = chunk;
            let h = handle.clone();
            inflight.push_back(async move { (off, len, sftp.read(h, off, len).await) });
            next += len as u64;
        }
        let Some((off, len, res)) = inflight.next().await else { break };
        let data = match res {
            Ok(d) => d.data,
            Err(e) if errors::is_eof(&e) => Vec::new(),
            Err(e) => return Err(errors::sftp(e, path)),
        };
        if data.is_empty() {
            if let Some((end, _)) = gap.take() {
                let reply = match size_reply.take() {
                    Some(r) => r,
                    None => (&mut size_request).await,
                };
                let size = reply.ok().and_then(|a| a.attrs.size);
                if size.is_none_or(|s| pos < s) {
                    fill_gap(sftp, handle, &mut pos, end, sink, &mut progress, path).await?;
                }
            }
            break;
        }
        if let Some((end, got)) = gap.take() {
            if fill_gap(sftp, handle, &mut pos, end, sink, &mut progress, path).await? {
                return Err(Error::Protocol(format!("{path}: the file shrank while it was being read")));
            }
            chunk = chunk.min(got.max(1));
        }
        if off != pos {
            return Err(Error::Protocol(format!("{path}: read replies out of order")));
        }
        if data.len() > len as usize {
            return Err(Error::Protocol(format!("{path}: the server sent more data than requested")));
        }
        sink.write_all(&data).await?;
        pos += data.len() as u64;
        progress(data.len() as u64);
        if data.len() < len as usize {
            gap = Some((off + len as u64, data.len() as u32));
        } else {
            window = (window + 1).min(depth);
        }
    }
    drop(inflight);
    sink.flush().await?;
    Ok(pos - offset)
}

pub struct WritePlan {
    pub chunk: usize,
    pub depth: usize,
}

async fn read_chunk(source: &mut (dyn AsyncRead + Send + Unpin), buf: &mut [u8]) -> Result<usize> {
    let started = Instant::now();
    let mut filled = 0;
    while filled < buf.len() {
        let n = source.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
        if started.elapsed() >= SLOW_SOURCE {
            break;
        }
    }
    Ok(filled)
}

fn ack(res: std::result::Result<russh_sftp::protocol::Status, SftpError>, path: &str) -> Result<()> {
    res.map(|_| ()).map_err(|e| errors::sftp(e, path))
}

pub async fn upload(
    sftp: &RawSftpSession,
    handle: &SftpHandle,
    offset: u64,
    source: &mut (dyn AsyncRead + Send + Unpin),
    progress: ProgressFn<'_>,
    plan: WritePlan,
    path: &str,
) -> Result<u64> {
    let chunk = plan.chunk.max(1);
    let depth = plan.depth.max(1);
    let mut pending = VecDeque::with_capacity(depth);
    let mut buf = vec![0u8; chunk];
    let mut off = offset;
    let mut total = 0u64;
    loop {
        let n = read_chunk(source, &mut buf).await?;
        if n == 0 {
            break;
        }
        let w = sftp.write_nowait(handle, off, &buf[..n]).map_err(|e| errors::sftp(e, path))?;
        pending.push_back((n as u64, w));
        off += n as u64;
        while pending.len() >= depth {
            let (len, w) = pending.pop_front().unwrap();
            ack(w.await, path)?;
            total += len;
            progress(len);
        }
        while let Some((len, w)) = pending.front_mut() {
            let Some(res) = w.now_or_never() else { break };
            let len = *len;
            pending.pop_front();
            ack(res, path)?;
            total += len;
            progress(len);
        }
    }
    while let Some((len, w)) = pending.pop_front() {
        ack(w.await, path)?;
        total += len;
        progress(len);
    }
    Ok(total)
}
