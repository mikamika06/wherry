use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::StatusCode;
use wherry_core::Error;

pub fn is_eof(e: &SftpError) -> bool {
    matches!(e, SftpError::Status(s) if s.status_code == StatusCode::Eof)
}

pub fn is_failure(e: &SftpError) -> bool {
    matches!(e, SftpError::Status(s) if s.status_code == StatusCode::Failure)
}

pub fn sftp(e: SftpError, path: &str) -> Error {
    match e {
        SftpError::Status(s) => {
            let msg =
                if s.error_message.trim().is_empty() { s.status_code.to_string() } else { s.error_message.clone() };
            match s.status_code {
                StatusCode::NoSuchFile => Error::NotFound(path.to_string()),
                StatusCode::PermissionDenied => Error::PermissionDenied(path.to_string()),
                StatusCode::OpUnsupported => Error::Unsupported(format!("{path}: {msg}")),
                StatusCode::NoConnection | StatusCode::ConnectionLost => Error::Connection(msg),
                StatusCode::BadMessage => Error::Protocol(format!("{path}: {msg}")),
                StatusCode::Eof => Error::Protocol(format!("{path}: unexpected end of file")),
                StatusCode::Failure | StatusCode::Ok => Error::Other(format!("{path}: {msg}")),
            }
        }
        SftpError::Timeout => Error::Timeout(format!("no reply from the server for {path}")),
        SftpError::IO(m) => Error::Connection(m),
        SftpError::Limited(m) => Error::Protocol(m),
        SftpError::UnexpectedPacket => Error::Protocol(format!("{path}: unexpected reply from the server")),
        SftpError::UnexpectedBehavior(m) => {
            let lower = m.to_ascii_lowercase();
            if ["closed", "dropped", "senderror", "recverror", "eof"].iter().any(|w| lower.contains(w)) {
                Error::Connection(format!("SFTP session ended: {m}"))
            } else {
                Error::Protocol(m)
            }
        }
    }
}

pub fn ssh(e: russh::Error) -> Error {
    match e {
        russh::Error::IO(io) => match io.kind() {
            std::io::ErrorKind::TimedOut => Error::Timeout(io.to_string()),
            _ => Error::Connection(io.to_string()),
        },
        russh::Error::ConnectionTimeout | russh::Error::KeepaliveTimeout | russh::Error::InactivityTimeout => {
            Error::Timeout(e.to_string())
        }
        russh::Error::NoCommonAlgo { .. } | russh::Error::UnknownAlgo => {
            Error::Unsupported(format!("the server offers no algorithm this client supports: {e}"))
        }
        russh::Error::ChannelOpenFailure(_) | russh::Error::RequestDenied => Error::Unsupported(e.to_string()),
        russh::Error::Version | russh::Error::Kex | russh::Error::KexInit | russh::Error::WrongServerSig => {
            Error::Protocol(e.to_string())
        }
        other => Error::Connection(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh_sftp::protocol::Status;

    fn status(code: StatusCode, msg: &str) -> SftpError {
        SftpError::Status(Status { id: 1, status_code: code, error_message: msg.into(), language_tag: String::new() })
    }

    #[test]
    fn status_codes_map_to_core_errors() {
        assert!(matches!(sftp(status(StatusCode::NoSuchFile, "x"), "/a"), Error::NotFound(p) if p == "/a"));
        assert!(matches!(sftp(status(StatusCode::PermissionDenied, ""), "/a"), Error::PermissionDenied(_)));
        assert!(matches!(sftp(status(StatusCode::OpUnsupported, ""), "/a"), Error::Unsupported(_)));
        assert!(matches!(sftp(status(StatusCode::ConnectionLost, ""), "/a"), Error::Connection(_)));
        assert!(
            matches!(sftp(status(StatusCode::Failure, "dir not empty"), "/a"), Error::Other(m) if m.contains("dir not empty"))
        );
        assert!(matches!(sftp(SftpError::Timeout, "/a"), Error::Timeout(_)));
        assert!(matches!(sftp(SftpError::UnexpectedBehavior("session closed".into()), "/a"), Error::Connection(_)));
        assert!(sftp(SftpError::IO("broken pipe".into()), "/a").needs_new_connection());
        assert!(!sftp(status(StatusCode::NoSuchFile, ""), "/a").is_retryable());
        assert!(is_eof(&status(StatusCode::Eof, "")));
        assert!(is_failure(&status(StatusCode::Failure, "")));
    }
}
