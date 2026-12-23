use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("already exists: {0}")]
    AlreadyExists(String),
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("host key rejected for {0}")]
    HostKeyRejected(String),
    #[error("certificate rejected for {0}")]
    CertRejected(String),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("connection error: {0}")]
    Connection(String),
    #[error("timed out: {0}")]
    Timeout(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    #[error("cancelled")]
    Cancelled,
    #[error("checksum mismatch: {0}")]
    ChecksumMismatch(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn is_retryable(&self) -> bool {
        match self {
            Error::Connection(_) | Error::Timeout(_) | Error::Protocol(_) | Error::ChecksumMismatch(_) => true,
            Error::Io(e) => !matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
            ),
            _ => false,
        }
    }

    pub fn is_not_found(&self) -> bool {
        match self {
            Error::NotFound(_) => true,
            Error::Io(e) => e.kind() == io::ErrorKind::NotFound,
            _ => false,
        }
    }

    pub fn needs_new_connection(&self) -> bool {
        matches!(self, Error::Connection(_) | Error::Timeout(_) | Error::Protocol(_) | Error::Cancelled)
    }
}

impl Error {
    pub fn plain(&self) -> String {
        match self {
            Error::Connection(m) => humanize(m),
            Error::Io(e) => humanize(&e.to_string()),
            Error::Cancelled => "cancelled".to_string(),
            other => humanize(&other.to_string()),
        }
    }
}

const PHRASES: &[(&str, &str)] = &[
    ("connection refused", "the server refused the connection"),
    ("no route to host", "no route to the host"),
    ("network is unreachable", "the network is unreachable"),
    ("connection reset by peer", "the server reset the connection"),
    ("an existing connection was forcibly closed by the remote host", "the server reset the connection"),
    ("no connection could be made because the target machine actively refused it", "the server refused the connection"),
    ("broken pipe", "the connection was closed"),
    ("failed to lookup address information: name or service not known", "the host name was not found"),
    (
        "failed to lookup address information: nodename nor servname provided, or not known",
        "the host name was not found",
    ),
    (
        "failed to lookup address information: temporary failure in name resolution",
        "the host name could not be looked up",
    ),
    ("no such host is known", "the host name was not found"),
    ("connection timed out", "the connection timed out"),
    ("operation timed out", "the connection timed out"),
];

pub fn humanize(text: &str) -> String {
    let mut s = strip_os_error(text);
    for (raw, plain) in PHRASES {
        if let Some(i) = find_ci(&s, raw) {
            s.replace_range(i..i + raw.len(), plain);
        }
    }
    s
}

fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let lower = hay.to_ascii_lowercase();
    lower.find(needle).filter(|i| hay.is_char_boundary(*i) && hay.is_char_boundary(*i + needle.len()))
}

fn strip_os_error(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(" (os error ") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 11..];
        match tail.find(')') {
            Some(j) if tail[..j].chars().all(|c| c.is_ascii_digit() || c == '-') => rest = &tail[j + 1..],
            _ => {
                out.push_str(" (os error ");
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod plain_tests {
    use super::*;

    #[test]
    fn os_error_codes_are_dropped_and_phrases_made_plain() {
        let e = Error::Connection("could not connect to 127.0.0.1:42999: Connection refused (os error 111)".into());
        assert_eq!(e.plain(), "could not connect to 127.0.0.1:42999: the server refused the connection");
        assert_eq!(
            humanize(
                "tcp connect error: No connection could be made because the target machine actively refused it. (os error 10061)"
            ),
            "tcp connect error: the server refused the connection."
        );
        assert_eq!(
            humanize("failed to lookup address information: Name or service not known"),
            "the host name was not found"
        );
        assert_eq!(humanize("odd (os error x) text"), "odd (os error x) text");
        assert_eq!(humanize("a (os error 2) b (os error 13)"), "a b");
    }

    #[test]
    fn io_errors_read_plainly() {
        let e = Error::Io(io::Error::from_raw_os_error(104));
        assert!(!e.plain().contains("os error"), "{}", e.plain());
    }
}
