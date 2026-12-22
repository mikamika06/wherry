#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use wherry_core::{AutoPrompter, Backend, ConnectCtx, Error, Protocol, Secret, Site, TrustDecision, remove_recursive};
use wherry_testkit::env::host_fs_allows;
use wherry_testkit::webdav::DavServer;

pub fn site(server: &DavServer) -> Site {
    Site {
        protocol: if server.tls { Protocol::WebDavs } else { Protocol::WebDav },
        host: server.url(),
        user: server.user.clone(),
        secret: Some(Secret::new(server.password.clone())),
        ..Site::default()
    }
}

pub fn ctx() -> ConnectCtx {
    ConnectCtx::auto_accept()
}

pub fn ctx_with(prompter: Arc<AutoPrompter>) -> ConnectCtx {
    ConnectCtx::for_tests(prompter, None)
}

pub fn rejecting() -> Arc<AutoPrompter> {
    Arc::new(AutoPrompter::new(TrustDecision::Reject, TrustDecision::Reject))
}

pub async fn connect(server: &DavServer) -> Box<dyn Backend> {
    connect_site(&site(server), &ctx()).await
}

pub async fn connect_site(site: &Site, ctx: &ConnectCtx) -> Box<dyn Backend> {
    match wherry_dav::connect(site, ctx).await {
        Ok(b) => b,
        Err(e) => {
            let log: Vec<String> = ctx.log.since(0).into_iter().map(|l| l.text).collect();
            panic!("connect to {} failed: {e}\nlog:\n{}", site.host, log.join("\n"))
        }
    }
}

pub async fn put(b: &mut dyn Backend, path: &str, data: &[u8]) -> u64 {
    let mut src = data;
    let mut seen = 0u64;
    let n = b
        .upload(path, 0, data.len() as u64, &mut src, &mut |d| seen += d)
        .await
        .unwrap_or_else(|e| panic!("upload {path}: {e}"));
    assert_eq!(n, data.len() as u64);
    assert_eq!(seen, data.len() as u64);
    n
}

pub async fn get(b: &mut dyn Backend, path: &str, offset: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut seen = 0u64;
    let n =
        b.download(path, offset, &mut out, &mut |d| seen += d).await.unwrap_or_else(|e| panic!("download {path}: {e}"));
    assert_eq!(n, out.len() as u64);
    assert_eq!(seen, n);
    out
}

pub fn pattern(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

pub async fn write_pattern_file(path: &Path, len: u64, seed: u64) -> String {
    let mut f = tokio::fs::File::create(path).await.unwrap();
    let mut h = Sha256::new();
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut left = len;
    let mut buf = vec![0u8; 1 << 20];
    while left > 0 {
        let n = (buf.len() as u64).min(left) as usize;
        for chunk in buf[..n].chunks_mut(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let b = x.to_le_bytes();
            chunk.copy_from_slice(&b[..chunk.len()]);
        }
        h.update(&buf[..n]);
        f.write_all(&buf[..n]).await.unwrap();
        left -= n as u64;
    }
    f.flush().await.unwrap();
    hex::encode(h.finalize())
}

pub fn log_text(ctx: &ConnectCtx) -> String {
    ctx.log.since(0).into_iter().map(|l| format!("{}\t{}", l.level.label(), l.text)).collect::<Vec<_>>().join("\n")
}

pub const SPECIAL_NAMES: &[&str] = &[
    "with space.txt",
    "\u{fc}n\u{ef}c\u{f8}d\u{e9} \u{65e5}\u{672c}\u{8a9e}.txt",
    "100%.txt",
    "%41%20literal.txt",
    "hash#tag.txt",
    "plus+sign.txt",
    "a&b=c.txt",
    "semi;colon,comma.txt",
    "quote'apos(1).txt",
    "~tilde@at$.txt",
    "question?mark.txt",
];

pub async fn conformance(server: &DavServer, b: &mut dyn Backend, mkcol_existing_fails: bool) {
    let home = b.home().await.unwrap();
    assert_eq!(home, server.base_path);
    let root = server.remote("t");
    b.mkdir(&root).await.unwrap();
    match b.mkdir(&root).await {
        Err(Error::AlreadyExists(_)) => {}
        Ok(()) if !mkcol_existing_fails => {}
        other => panic!("second mkdir: {other:?}"),
    }
    assert!(server.local("t").is_dir());
    match b.mkdir(&format!("{root}/missing/child")).await {
        Err(e) => assert!(e.is_not_found(), "mkdir with a missing parent: {e:?}"),
        Ok(()) => panic!("mkdir with a missing parent succeeded"),
    }

    let hello = format!("{root}/hello.txt");
    put(b, &hello, b"hello world").await;
    assert_eq!(std::fs::read(server.local("t/hello.txt")).unwrap(), b"hello world");
    let st = b.stat(&hello).await.unwrap();
    assert!(st.is_file());
    assert_eq!(st.size, 11);
    assert_eq!(st.name, "hello.txt");
    assert!(st.modified.is_some());
    let st = b.stat(&root).await.unwrap();
    assert!(st.is_dir());
    assert_eq!(st.name, "t");
    let list = b.list(&root).await.unwrap();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].name, "hello.txt");
    assert_eq!(list[0].size, 11);
    assert_eq!(get(b, &hello, 0).await, b"hello world");
    assert_eq!(get(b, &hello, 6).await, b"world");
    put(b, &hello, b"replaced").await;
    assert_eq!(get(b, &hello, 0).await, b"replaced");
    put(b, &format!("{root}/empty.bin"), b"").await;
    assert_eq!(b.stat(&format!("{root}/empty.bin")).await.unwrap().size, 0);
    assert!(get(b, &format!("{root}/empty.bin"), 0).await.is_empty());

    let names: Vec<&str> = SPECIAL_NAMES.iter().copied().filter(|n| host_fs_allows(n)).collect();
    for (i, name) in names.iter().enumerate() {
        let p = format!("{root}/{name}");
        let data = format!("content {i} of {name}").into_bytes();
        put(b, &p, &data).await;
        assert_eq!(std::fs::read(server.local(&format!("t/{name}"))).unwrap(), data, "server file for {name}");
        assert_eq!(get(b, &p, 0).await, data, "download of {name}");
        assert_eq!(b.stat(&p).await.unwrap().name, *name);
    }
    let list = b.list(&root).await.unwrap();
    for name in &names {
        assert!(list.iter().any(|e| e.name == *name && e.is_file()), "{name} missing from {list:?}");
    }
    assert_eq!(list.len(), names.len() + 2);

    let odd_dir = format!("{root}/dir #1 & 50% +x");
    b.mkdir(&odd_dir).await.unwrap();
    put(b, &format!("{odd_dir}/inner file.txt"), b"inner").await;
    let inner = b.list(&odd_dir).await.unwrap();
    assert_eq!(inner.len(), 1);
    assert_eq!(inner[0].name, "inner file.txt");
    let list = b.list(&root).await.unwrap();
    assert!(list.iter().any(|e| e.name == "dir #1 & 50% +x" && e.is_dir()));

    let renamed = format!("{root}/renamed.txt");
    b.rename(&hello, &renamed).await.unwrap();
    assert!(b.stat(&hello).await.unwrap_err().is_not_found());
    assert_eq!(get(b, &renamed, 0).await, b"replaced");
    let other = format!("{root}/{}", names[0]);
    assert!(matches!(b.rename(&renamed, &other).await, Err(Error::AlreadyExists(_))), "MOVE onto an existing file");
    assert_eq!(get(b, &other, 0).await, b"content 0 of with space.txt");
    let moved_dir = format!("{root}/moved dir");
    b.rename(&odd_dir, &moved_dir).await.unwrap();
    assert_eq!(get(b, &format!("{moved_dir}/inner file.txt"), 0).await, b"inner");
    assert!(server.local("t/moved dir/inner file.txt").is_file());
    assert!(b.rename(&format!("{root}/nope"), &format!("{root}/nope2")).await.unwrap_err().is_not_found());

    let err = b.remove_dir(&moved_dir).await.unwrap_err();
    assert!(err.to_string().contains("not empty"), "{err}");
    assert!(server.local("t/moved dir/inner file.txt").is_file());
    let err = b.remove_file(&moved_dir).await.unwrap_err();
    assert!(err.to_string().contains("is a directory"), "{err}");
    assert!(server.local("t/moved dir").is_dir());
    b.remove_file(&format!("{moved_dir}/inner file.txt")).await.unwrap();
    b.remove_dir(&moved_dir).await.unwrap();
    assert!(!server.local("t/moved dir").exists());
    b.remove_file(&renamed).await.unwrap();
    assert!(!server.local("t/renamed.txt").exists());
    assert!(b.remove_file(&renamed).await.unwrap_err().is_not_found());

    let missing = format!("{root}/missing.txt");
    assert!(b.stat(&missing).await.unwrap_err().is_not_found());
    assert!(b.list(&format!("{root}/missing-dir")).await.unwrap_err().is_not_found());
    let mut sink = Vec::new();
    assert!(b.download(&missing, 0, &mut sink, &mut |_| {}).await.unwrap_err().is_not_found());
    let mut src: &[u8] = b"x";
    let e = b.upload(&format!("{root}/no/such/dir/f"), 0, 1, &mut src, &mut |_| {}).await.unwrap_err();
    assert!(e.is_not_found(), "{e:?}");
    let e = b.list(&format!("{root}/{}", names[0])).await.unwrap_err();
    assert!(e.to_string().contains("not a directory"), "{e}");

    let removed = remove_recursive(b, &root).await.unwrap();
    assert_eq!(removed as usize, names.len() + 2);
    assert!(!server.local("t").exists());
    let caps = b.caps();
    assert!(caps.resume_download);
    assert!(!caps.resume_upload);
    assert!(!caps.chmod);
    assert!(caps.rename_dirs);
}

pub async fn resume_download(b: &mut dyn Backend, path: &str) {
    let data = pattern(1_000_003, 7);
    put(b, path, &data).await;
    assert_eq!(get(b, path, 0).await, data);
    assert_eq!(get(b, path, 300_000).await, &data[300_000..]);
    assert_eq!(get(b, path, data.len() as u64 - 1).await, &data[data.len() - 1..]);
    assert!(get(b, path, data.len() as u64).await.is_empty());
}
