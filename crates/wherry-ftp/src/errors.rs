use wherry_core::{Error, Result, path};

use crate::reply::Reply;

pub fn reply_error(r: &Reply, subject: &str) -> Error {
    let text = r.message();
    let msg = if subject.is_empty() { format!("{} {text}", r.code) } else { format!("{subject}: {} {text}", r.code) };
    match r.code {
        421 | 425 | 426 | 522 => Error::Connection(msg),
        430 | 530 | 532 => Error::Auth(msg),
        452 | 552 => Error::Other(msg),
        400..=499 | 503 => Error::Protocol(msg),
        500 | 502 | 504 => Error::Unsupported(msg),
        534 | 553 => Error::PermissionDenied(msg),
        550 => classify_550(&text, msg),
        _ => Error::Other(msg),
    }
}

fn classify_550(text: &str, msg: String) -> Error {
    let t = text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&["no such", "not found", "not exist", "n't exist", "cannot find", "can't find", "could not find"]) {
        Error::NotFound(msg)
    } else if has(&["not empty", "not a directory", "is a directory", "not a regular file", "not a plain file"]) {
        Error::Other(msg)
    } else if has(&["exist"]) {
        Error::AlreadyExists(msg)
    } else if has(&["permission", "denied", "privilege", "not allowed", "forbidden", "access"]) {
        Error::PermissionDenied(msg)
    } else {
        Error::NotFound(msg)
    }
}

pub fn arg(p: &str) -> Result<String> {
    if p.contains(['\r', '\n', '\0']) {
        return Err(Error::Other(format!("invalid character in path {p:?}")));
    }
    Ok(path::normalize(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(code: u16, text: &str) -> Reply {
        Reply { code, lines: vec![format!("{code} {text}")] }
    }

    #[test]
    fn mapping() {
        assert!(matches!(reply_error(&r(550, "No such file or directory."), "/a"), Error::NotFound(_)));
        assert!(matches!(reply_error(&r(550, "File exists."), "/a"), Error::AlreadyExists(_)));
        assert!(matches!(reply_error(&r(550, "Not enough privileges."), "/a"), Error::PermissionDenied(_)));
        assert!(matches!(reply_error(&r(550, "Permission denied."), "/a"), Error::PermissionDenied(_)));
        assert!(matches!(reply_error(&r(550, "Directory not empty."), "/a"), Error::Other(_)));
        assert!(matches!(reply_error(&r(550, "Failed to open file."), "/a"), Error::NotFound(_)));
        assert!(matches!(reply_error(&r(530, "Login incorrect."), ""), Error::Auth(_)));
        assert!(matches!(reply_error(&r(426, "Connection closed"), ""), Error::Connection(_)));
        assert!(matches!(reply_error(&r(451, "Local error"), ""), Error::Protocol(_)));
        assert!(matches!(reply_error(&r(502, "Not implemented"), ""), Error::Unsupported(_)));
        assert!(matches!(reply_error(&r(552, "Quota"), ""), Error::Other(_)));
        assert!(reply_error(&r(550, "x"), "/dir/f").to_string().contains("/dir/f: 550 x"));
    }

    #[test]
    fn args() {
        assert_eq!(arg("/a//b/").unwrap(), "/a/b");
        assert!(arg("/a\r\nDELE /b").is_err());
    }
}
