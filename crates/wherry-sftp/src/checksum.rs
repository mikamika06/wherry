use std::time::Duration;

use russh::ChannelMsg;
use russh::client::Handle;
use russh_sftp::client::RawSftpSession;
use russh_sftp::protocol::Packet;

use crate::connect::ClientHandler;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecHash {
    Unknown,
    Sha256sum,
    Shasum,
    Unavailable,
}

impl ExecHash {
    pub fn command(self) -> Option<&'static str> {
        match self {
            ExecHash::Sha256sum => Some("sha256sum"),
            ExecHash::Shasum => Some("shasum -a 256"),
            _ => None,
        }
    }
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

pub fn parse_hash_line(out: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(out).ok()?;
    let line = text.lines().next()?.trim_start_matches('\\');
    let hex = line.split_whitespace().next()?;
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) { Some(hex.to_ascii_lowercase()) } else { None }
}

pub enum ExecOutcome {
    Hash(String),
    Missing,
    FileError,
    Refused,
}

pub async fn exec_hash(handle: &Handle<ClientHandler>, command: &str, path: &str, limit: Duration) -> ExecOutcome {
    let cmd = format!("{command} -- {}", shell_quote(path));
    match tokio::time::timeout(limit, run(handle, &cmd)).await {
        Ok(Some((status, stdout))) => match (status, parse_hash_line(&stdout)) {
            (Some(0), Some(h)) => ExecOutcome::Hash(h),
            (Some(126 | 127), _) => ExecOutcome::Missing,
            (Some(0), None) | (None, _) => ExecOutcome::Refused,
            (Some(_), _) => ExecOutcome::FileError,
        },
        Ok(None) => ExecOutcome::Refused,
        Err(_) => ExecOutcome::FileError,
    }
}

async fn run(handle: &Handle<ClientHandler>, cmd: &str) -> Option<(Option<u32>, Vec<u8>)> {
    let mut channel = handle.channel_open_session().await.ok()?;
    channel.exec(true, cmd).await.ok()?;
    let _ = channel.eof().await;
    let mut stdout = Vec::new();
    let mut status = None;
    let mut accepted = false;
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Success => accepted = true,
            ChannelMsg::Failure if !accepted => {
                let _ = channel.close().await;
                return None;
            }
            ChannelMsg::Data { data } => {
                if stdout.len() < 1 << 16 {
                    stdout.extend_from_slice(&data);
                }
            }
            ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    let _ = channel.close().await;
    Some((status, stdout))
}

fn take_string(buf: &mut &[u8]) -> Option<Vec<u8>> {
    let len = u32::from_be_bytes(buf.get(..4)?.try_into().ok()?) as usize;
    let s = buf.get(4..4 + len)?.to_vec();
    *buf = &buf[4 + len..];
    Some(s)
}

pub fn check_file_request(path: &str) -> Vec<u8> {
    let mut data = Vec::new();
    for s in [path.as_bytes(), b"sha256".as_slice()] {
        data.extend_from_slice(&(s.len() as u32).to_be_bytes());
        data.extend_from_slice(s);
    }
    data.extend_from_slice(&0u64.to_be_bytes());
    data.extend_from_slice(&0u64.to_be_bytes());
    data.extend_from_slice(&0u32.to_be_bytes());
    data
}

pub fn parse_check_file_reply(mut data: &[u8]) -> Option<String> {
    let mut alg = take_string(&mut data)?;
    if alg == b"check-file" {
        alg = take_string(&mut data)?;
    }
    if alg != b"sha256" || data.len() != 32 {
        return None;
    }
    Some(data.iter().map(|b| format!("{b:02x}")).collect())
}

pub async fn check_file(sftp: &RawSftpSession, path: &str) -> Option<String> {
    match sftp.extended("check-file-name", check_file_request(path)).await.ok()? {
        Packet::ExtendedReply(r) => parse_check_file_reply(&r.data),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_and_parsing() {
        assert_eq!(shell_quote("/a b/it's"), r"'/a b/it'\''s'");
        let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(parse_hash_line(format!("{h}  /x y\n").as_bytes()), Some(h.to_string()));
        assert_eq!(parse_hash_line(format!("\\{h}  /x\\\\y\n").as_bytes()), Some(h.to_string()));
        assert_eq!(parse_hash_line(b"sha256sum: /x: No such file or directory\n"), None);
        assert_eq!(parse_hash_line(b""), None);
        assert_eq!(parse_hash_line(&[0xff, 0xfe]), None);
    }

    #[test]
    fn check_file_reply_with_and_without_name() {
        let digest = [7u8; 32];
        let mut with = Vec::new();
        for s in [b"check-file".as_slice(), b"sha256".as_slice()] {
            with.extend_from_slice(&(s.len() as u32).to_be_bytes());
            with.extend_from_slice(s);
        }
        with.extend_from_slice(&digest);
        let expect = "07".repeat(32);
        assert_eq!(parse_check_file_reply(&with), Some(expect.clone()));
        assert_eq!(parse_check_file_reply(&with[14..]), Some(expect));
        assert_eq!(parse_check_file_reply(&with[..40]), None);
        let req = check_file_request("/f");
        assert_eq!(req.len(), 4 + 2 + 4 + 6 + 8 + 8 + 4);
    }
}
