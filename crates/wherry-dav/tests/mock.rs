mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use common::*;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use wherry_core::{Error, HashKind, Protocol, Secret, Site};

#[derive(Clone, Debug)]
struct Req {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    fn body_str(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Resp {
    fn new(status: u16) -> Resp {
        Resp { status, headers: Vec::new(), body: Vec::new() }
    }

    fn header(mut self, k: &str, v: &str) -> Resp {
        self.headers.push((k.to_string(), v.to_string()));
        self
    }

    fn body(mut self, b: impl Into<Vec<u8>>) -> Resp {
        self.body = b.into();
        self
    }

    fn xml(self, b: impl Into<Vec<u8>>) -> Resp {
        self.header("Content-Type", "application/xml; charset=utf-8").body(b)
    }
}

type Handler = Arc<dyn Fn(&Req) -> Resp + Send + Sync>;

struct Mock {
    port: u16,
    requests: Arc<Mutex<Vec<Req>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Mock {
    async fn start(handler: impl Fn(&Req) -> Resp + Send + Sync + 'static) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handler: Handler = Arc::new(handler);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let reqs = requests.clone();
        let task = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                tokio::spawn(serve(sock, handler.clone(), reqs.clone()));
            }
        });
        Mock { port, requests, task }
    }

    fn site(&self) -> Site {
        Site { protocol: Protocol::WebDav, host: format!("127.0.0.1:{}", self.port), ..Site::default() }
    }

    fn site_with_login(&self) -> Site {
        Site { user: "alice".into(), secret: Some(Secret::new("wonder land")), ..self.site() }
    }

    fn count(&self, method: &str) -> usize {
        self.requests.lock().unwrap().iter().filter(|r| r.method == method).count()
    }

    fn last(&self, method: &str) -> Req {
        self.requests.lock().unwrap().iter().rev().find(|r| r.method == method).cloned().unwrap()
    }
}

async fn serve(mut sock: TcpStream, handler: Handler, reqs: Arc<Mutex<Vec<Req>>>) {
    let mut buf = Vec::new();
    loop {
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            let mut tmp = [0u8; 8192];
            match sock.read(&mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        buf.drain(..head_end + 4);
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or("").split(' ');
        let method = first.next().unwrap_or("").to_string();
        let target = first.next().unwrap_or("").to_string();
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
            .collect();
        let len: usize = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse().ok())
            .unwrap_or(0);
        while buf.len() < len {
            let mut tmp = vec![0u8; 65536];
            match sock.read(&mut tmp).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
            }
        }
        let body: Vec<u8> = buf.drain(..len).collect();
        let req = Req { method, target, headers, body };
        reqs.lock().unwrap().push(req.clone());
        let resp = handler(&req);
        let mut out = format!("HTTP/1.1 {} Mock\r\n", resp.status);
        let mut has_len = false;
        for (k, v) in &resp.headers {
            has_len |= k.eq_ignore_ascii_case("content-length");
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        if !has_len {
            out.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
        }
        out.push_str("\r\n");
        let mut bytes = out.into_bytes();
        if req.method != "HEAD" {
            bytes.extend_from_slice(&resp.body);
        }
        if sock.write_all(&bytes).await.is_err() {
            return;
        }
    }
}

fn ms(responses: &str) -> Resp {
    Resp::new(207).xml(format!(
        r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:">{responses}</d:multistatus>"#
    ))
}

fn dir_resp(href: &str) -> String {
    format!(
        r#"<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#
    )
}

fn file_resp(href: &str, size: usize, extra: &str) -> String {
    format!(
        r#"<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>{size}</d:getcontentlength><d:getlastmodified>Tue, 22 Dec 2026 08:00:00 GMT</d:getlastmodified>{extra}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#
    )
}

fn path_of(target: &str) -> &str {
    target.split('?').next().unwrap_or(target)
}

#[tokio::test]
async fn mock_range_ignored_skips_prefix() {
    let mock = Mock::start(|r| match (r.method.as_str(), path_of(&r.target)) {
        ("PROPFIND", "/") => ms(&dir_resp("/")),
        ("GET", "/f.bin") => Resp::new(200).body("0123456789"),
        _ => Resp::new(404),
    })
    .await;
    let c = ctx();
    let mut b = connect_site(&mock.site(), &c).await;
    assert_eq!(get(b.as_mut(), "/f.bin", 4).await, b"456789");
    assert_eq!(mock.last("GET").header("range"), Some("bytes=4-"));
    assert_eq!(mock.last("GET").header("accept-encoding"), Some("identity"));
    assert!(log_text(&c).contains("ignored the Range request"), "{}", log_text(&c));
    let mut out = Vec::new();
    let e = b.download("/f.bin", 20, &mut out, &mut |_| {}).await.unwrap_err();
    assert!(e.to_string().contains("shorter"), "{e}");
}

fn sha_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

fn auth_params(h: &str) -> Vec<(String, String)> {
    let rest = h.strip_prefix("Digest ").unwrap_or("");
    let mut out = Vec::new();
    let mut i = 0;
    let b = rest.as_bytes();
    while i < b.len() {
        while i < b.len() && (b[i] == b' ' || b[i] == b',') {
            i += 1;
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' {
            i += 1;
        }
        let key = rest[ks..i].to_string();
        i += 1;
        let val = if i < b.len() && b[i] == b'"' {
            i += 1;
            let vs = i;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            let v = rest[vs..i].to_string();
            i += 1;
            v
        } else {
            let vs = i;
            while i < b.len() && b[i] != b',' {
                i += 1;
            }
            rest[vs..i].to_string()
        };
        out.push((key, val));
    }
    out
}

struct DigestState {
    nonce: String,
    last_nc: u32,
    ok_with_nonce: usize,
    rotate_after: usize,
}

fn digest_check(r: &Req, st: &mut DigestState) -> Result<(), bool> {
    let Some(h) = r.header("authorization") else { return Err(false) };
    let p = auth_params(h);
    let get = |k: &str| p.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).unwrap_or_default();
    assert_eq!(get("algorithm"), "SHA-256", "{h}");
    assert_eq!(get("username"), "alice");
    assert_eq!(get("realm"), "mock");
    assert_eq!(get("opaque"), "op aque");
    assert_eq!(get("uri"), r.target, "digest uri must equal the request target");
    if get("nonce") != st.nonce {
        return Err(true);
    }
    let nc = u32::from_str_radix(&get("nc"), 16).unwrap();
    assert!(nc > st.last_nc, "nonce count must grow: {nc} after {}", st.last_nc);
    st.last_nc = nc;
    let ha1 = sha_hex("alice:mock:wonder land");
    let ha2 = sha_hex(&format!("{}:{}", r.method, r.target));
    let want = sha_hex(&format!("{ha1}:{}:{}:{}:auth:{ha2}", st.nonce, get("nc"), get("cnonce")));
    assert_eq!(get("response"), want, "digest response");
    st.ok_with_nonce += 1;
    if st.ok_with_nonce > st.rotate_after {
        st.nonce = format!("n{}", st.ok_with_nonce * 7919);
        st.last_nc = 0;
        st.ok_with_nonce = 0;
        return Err(true);
    }
    Ok(())
}

fn digest_server(rotate_after: usize) -> (Arc<AtomicUsize>, impl Fn(&Req) -> Resp + Send + Sync + 'static) {
    let st =
        Arc::new(Mutex::new(DigestState { nonce: "first nonce".into(), last_nc: 0, ok_with_nonce: 0, rotate_after }));
    let unauthorized = Arc::new(AtomicUsize::new(0));
    let files = Arc::new(Mutex::new(std::collections::BTreeMap::<String, Vec<u8>>::new()));
    let u2 = unauthorized.clone();
    let handler = move |r: &Req| {
        let mut s = st.lock().unwrap();
        if let Err(stale) = digest_check(r, &mut s) {
            u2.fetch_add(1, Ordering::SeqCst);
            let n = s.nonce.clone();
            let stale = if stale { ", stale=true" } else { "" };
            return Resp::new(401)
                .header("WWW-Authenticate", r#"Basic realm="mock""#)
                .header("WWW-Authenticate", &format!(r#"Digest realm="mock", qop="auth", algorithm=MD5, nonce="{n}"{stale}"#))
                .header(
                    "WWW-Authenticate",
                    &format!(r#"Digest realm="mock", qop="auth,auth-int", algorithm=SHA-256, nonce="{n}", opaque="op aque"{stale}"#),
                );
        }
        drop(s);
        let path = path_of(&r.target).to_string();
        let mut f = files.lock().unwrap();
        match r.method.as_str() {
            "PROPFIND" if path.ends_with('/') => {
                let mut x = dir_resp(&path);
                if r.header("depth") == Some("1") {
                    for (name, data) in f.iter() {
                        x.push_str(&file_resp(name, data.len(), ""));
                    }
                }
                ms(&x)
            }
            "PROPFIND" => match f.get(&path) {
                Some(d) => ms(&file_resp(&path, d.len(), "")),
                None => Resp::new(404),
            },
            "PUT" => {
                f.insert(path, r.body.clone());
                Resp::new(201)
            }
            "GET" => match f.get(&path) {
                Some(d) => Resp::new(200).body(d.clone()),
                None => Resp::new(404),
            },
            _ => Resp::new(405),
        }
    };
    (unauthorized, handler)
}

#[tokio::test]
async fn mock_digest_sha256_end_to_end() {
    let (unauthorized, handler) = digest_server(usize::MAX);
    let mock = Mock::start(handler).await;
    let c = ctx();
    let mut b = connect_site(&mock.site_with_login(), &c).await;
    assert!(log_text(&c).contains("authentication: Digest (SHA-256)"), "{}", log_text(&c));
    for name in SPECIAL_NAMES {
        put(b.as_mut(), &format!("/{name}"), name.as_bytes()).await;
        assert_eq!(get(b.as_mut(), &format!("/{name}"), 0).await, name.as_bytes());
    }
    assert_eq!(b.list("/").await.unwrap().len(), SPECIAL_NAMES.len());
    assert_eq!(unauthorized.load(Ordering::SeqCst), 1, "credentials must be sent up front after the first challenge");
    let log = log_text(&c);
    assert!(!log.contains("wonder land"));
}

#[tokio::test]
async fn mock_digest_stale_nonce_is_renewed() {
    let (unauthorized, handler) = digest_server(3);
    let mock = Mock::start(handler).await;
    let c = ctx();
    let mut b = connect_site(&mock.site_with_login(), &c).await;
    let mut retried = 0;
    for i in 0..10 {
        b.list("/").await.unwrap();
        let p = format!("/f{i}");
        let mut src: &[u8] = b"x";
        match b.upload(&p, 0, 1, &mut src, &mut |_| {}).await {
            Ok(_) => {}
            Err(e) if e.is_retryable() && !e.needs_new_connection() => {
                retried += 1;
                put(b.as_mut(), &p, b"x").await;
            }
            Err(e) => panic!("{e:?}"),
        }
        assert_eq!(get(b.as_mut(), &p, 0).await, b"x");
    }
    println!("uploads retried after a stale nonce: {retried}");
    assert!(unauthorized.load(Ordering::SeqCst) >= 5);
    assert!(log_text(&c).contains("nonce expired"), "{}", log_text(&c));
}

#[tokio::test]
async fn mock_put_challenge_gives_retryable_error_then_succeeds() {
    let expected = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("alice:wonder land"));
    let mock = Mock::start(move |r| match r.method.as_str() {
        "PROPFIND" => ms(&dir_resp("/")),
        "PUT" if r.header("authorization") == Some(expected.as_str()) => Resp::new(201),
        "PUT" => Resp::new(401).header("WWW-Authenticate", r#"Basic realm="writes""#),
        _ => Resp::new(405),
    })
    .await;
    let mut b = connect_site(&mock.site_with_login(), &ctx()).await;
    let mut src: &[u8] = b"payload";
    let e = b.upload("/x", 0, 7, &mut src, &mut |_| {}).await.unwrap_err();
    assert!(e.is_retryable() && !e.needs_new_connection(), "{e:?}");
    put(b.as_mut(), "/x", b"payload").await;
    assert_eq!(mock.last("PUT").body, b"payload");
    assert_eq!(mock.count("PUT"), 2);
    let mut s = mock.site_with_login();
    s.secret = Some(Secret::new("bad"));
    let mut b = connect_site(&s, &ctx()).await;
    let mut src: &[u8] = b"payload";
    let _ = b.upload("/x", 0, 7, &mut src, &mut |_| {}).await.unwrap_err();
    let mut src: &[u8] = b"payload";
    let e = b.upload("/x", 0, 7, &mut src, &mut |_| {}).await.unwrap_err();
    assert!(matches!(e, Error::Auth(_)), "{e:?}");
}

#[tokio::test]
async fn mock_repr_digest_and_untrusted_etag() {
    let data = b"the quick brown fox".to_vec();
    let sum = Sha256::digest(&data);
    let repr = format!("sha-256=:{}:", base64::engine::general_purpose::STANDARD.encode(sum));
    let d2 = data.clone();
    let md5_like_etag = r#"<d:getetag>"900150983cd24fb0d6963f7d28e17f72"</d:getetag>"#;
    let mock = Mock::start(move |r| match (r.method.as_str(), path_of(&r.target)) {
        ("PROPFIND", "/") => ms(&dir_resp("/")),
        ("PROPFIND", "/f") => ms(&file_resp("/f", d2.len(), md5_like_etag)),
        ("GET", "/f") | ("HEAD", "/f") => Resp::new(200)
            .header("Repr-Digest", &repr)
            .header("ETag", "\"900150983cd24fb0d6963f7d28e17f72\"")
            .body(d2.clone()),
        _ => Resp::new(404),
    })
    .await;
    let mut b = connect_site(&mock.site(), &ctx()).await;
    b.stat("/f").await.unwrap();
    assert_eq!(b.caps().checksum, None, "an ETag is never taken as a hash");
    assert_eq!(b.checksum("/f").await.unwrap(), None);
    assert_eq!(get(b.as_mut(), "/f", 0).await, data);
    assert!(mock.last("GET").header("want-repr-digest").is_some());
    assert_eq!(b.caps().checksum, Some(HashKind::Sha256));
    let c = b.checksum("/f").await.unwrap().unwrap();
    assert_eq!(c.kind, HashKind::Sha256);
    assert_eq!(c.hex, hex::encode(sum));
    assert!(mock.last("HEAD").header("want-repr-digest").unwrap().contains("sha-256"));
}

#[tokio::test]
async fn mock_status_mapping() {
    let mock = Mock::start(|r| match (r.method.as_str(), path_of(&r.target)) {
        ("PROPFIND", "/") => ms(&dir_resp("/")),
        ("PROPFIND", "/locked.txt") | ("PROPFIND", "/a") => ms(&file_resp(path_of(&r.target), 1, "")),
        ("PROPFIND", "/multi/") => ms(&dir_resp("/multi/")),
        ("PROPFIND", "/moved") => Resp::new(301).header("Location", "/moved/"),
        ("PROPFIND", "/moved/") => ms(&dir_resp("/moved/")),
        ("PROPFIND", "/elsewhere/") => Resp::new(302).header("Location", "http://other.example/elsewhere/"),
        ("PUT", "/full") => Resp::new(507),
        ("GET", "/busy") => Resp::new(503),
        ("GET", "/gz") => Resp::new(200).header("Content-Encoding", "gzip").body("xx"),
        ("DELETE", "/locked.txt") => Resp::new(423),
        ("DELETE", "/multi/") => {
            ms(r#"<d:response><d:href>/multi/held.txt</d:href><d:status>HTTP/1.1 423 Locked</d:status></d:response>"#)
        }
        ("MOVE", "/a") => Resp::new(412),
        ("MKCOL", "/x/y/") => Resp::new(409),
        ("MKCOL", "/exists/") => Resp::new(405),
        _ => Resp::new(404),
    })
    .await;
    let mut b = connect_site(&mock.site(), &ctx()).await;
    let mut src: &[u8] = b"z";
    let e = b.upload("/full", 0, 1, &mut src, &mut |_| {}).await.unwrap_err();
    assert!(!e.is_retryable() && e.to_string().contains("insufficient storage"), "{e:?}");
    let mut out = Vec::new();
    let e = b.download("/busy", 0, &mut out, &mut |_| {}).await.unwrap_err();
    assert!(matches!(e, Error::Connection(_)) && e.is_retryable() && e.needs_new_connection(), "{e:?}");
    let e = b.download("/gz", 0, &mut out, &mut |_| {}).await.unwrap_err();
    assert!(matches!(e, Error::Unsupported(_)), "{e:?}");
    assert!(b.remove_file("/locked.txt").await.is_err_and(|e| e.is_retryable()));
    let e = b.remove_dir("/multi").await.unwrap_err();
    assert!(e.is_retryable() && e.to_string().contains("held.txt"), "{e:?}");
    assert_eq!(mock.last("DELETE").target, "/multi/");
    assert!(matches!(b.rename("/a", "/b").await, Err(Error::AlreadyExists(t)) if t == "/b"));
    let mv = mock.last("MOVE");
    assert_eq!(mv.header("overwrite"), Some("F"));
    assert_eq!(mv.header("destination"), Some(format!("http://127.0.0.1:{}/b", mock.port).as_str()));
    assert!(b.mkdir("/x/y").await.unwrap_err().is_not_found());
    assert!(matches!(b.mkdir("/exists").await, Err(Error::AlreadyExists(_))));
    assert!(b.stat("/moved").await.unwrap().is_dir());
    assert_eq!(mock.last("PROPFIND").target, "/moved/");
    let e = b.list("/elsewhere").await.unwrap_err();
    assert!(e.to_string().contains("other.example"), "{e}");
    assert!(b.stat("/nope").await.unwrap_err().is_not_found());
}

#[tokio::test]
async fn mock_mtime_unsupported_is_remembered() {
    let mock = Mock::start(|r| match (r.method.as_str(), path_of(&r.target)) {
        ("PROPFIND", "/") => ms(&dir_resp("/")),
        ("PROPFIND", "/f") => ms(&file_resp("/f", 1, "")),
        ("PROPPATCH", "/f") => {
            assert!(r.body_str().contains("propertyupdate"));
            ms(r#"<d:response><d:href>/f</d:href><d:propstat><d:prop/><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#)
        }
        _ => Resp::new(404),
    })
    .await;
    let mut b = connect_site(&mock.site(), &ctx()).await;
    assert!(b.caps().set_mtime);
    assert!(matches!(b.set_mtime("/f", 1_600_000_000).await, Err(Error::Unsupported(_))));
    assert_eq!(mock.count("PROPPATCH"), 3);
    assert!(!b.caps().set_mtime);
    assert!(matches!(b.set_mtime("/f", 1_600_000_000).await, Err(Error::Unsupported(_))));
    assert_eq!(mock.count("PROPPATCH"), 3);
}

#[tokio::test]
async fn mock_not_webdav_and_allprop_fallback() {
    let mock = Mock::start(|_| Resp::new(200).header("Content-Type", "text/html").body("<html>hello</html>")).await;
    let e = wherry_dav::connect(&mock.site(), &ctx()).await.err().unwrap();
    assert!(matches!(e, Error::Unsupported(_)), "{e:?}");

    let mock = Mock::start(|r| {
        if r.body_str().contains("checksums") {
            return Resp::new(400);
        }
        match path_of(&r.target) {
            "/" => ms(&format!("{}{}", dir_resp("/"), file_resp("/only.txt", 4, ""))),
            _ => Resp::new(404),
        }
    })
    .await;
    let c = ctx();
    let mut b = connect_site(&mock.site(), &c).await;
    let l = b.list("/").await.unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].name, "only.txt");
    assert!(mock.last("PROPFIND").body_str().contains("allprop"));
    assert!(log_text(&c).contains("allprop"));
}

#[tokio::test]
async fn mock_connection_refused_is_retryable() {
    let port = wherry_testkit::env::free_port();
    let s = Site { protocol: Protocol::WebDav, host: format!("127.0.0.1:{port}"), ..Site::default() };
    let e = wherry_dav::connect(&s, &ctx()).await.err().unwrap();
    assert!(matches!(e, Error::Connection(_)) && e.is_retryable(), "{e:?}");
}
