use std::collections::BTreeSet;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Instant;

use tokio::io::{AsyncRead, ReadBuf};
use wherry_core::hash::hash_bytes;
use wherry_core::{
    AuthKind, Backend, ConnectCtx, Error, HashKind, Protocol, S3UrlStyle, Secret, Site, remove_recursive,
};
use wherry_s3::{MIB, S3Backend, S3Options};
use wherry_testkit::env::host_fs_allows;
use wherry_testkit::minio::{self, Minio, MinioConfig};
use wherry_testkit::proxy::FaultProxy;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn unique(tag: &str) -> String {
    format!("wt-{tag}-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::SeqCst))
}

fn site_for(endpoint: &str, user: &str, secret: &str) -> Site {
    Site {
        protocol: Protocol::S3,
        host: endpoint.to_string(),
        user: user.to_string(),
        secret: Some(Secret::new(secret)),
        s3_region: "us-east-1".to_string(),
        ..Site::default()
    }
}

fn site(m: &Minio) -> Site {
    site_for(&m.endpoint, &m.access_key, &m.secret_key)
}

fn opts() -> S3Options {
    S3Options { multipart_threshold: 5 * MIB, min_part_size: 5 * MIB, ..S3Options::default() }
}

async fn connect_site(s: &Site) -> S3Backend {
    wherry_s3::connect_with(s, &ConnectCtx::auto_accept(), opts()).await.expect("connect to MinIO")
}

async fn connect(m: &Minio) -> S3Backend {
    connect_site(&site(m)).await
}

fn data(len: usize, seed: u64) -> Vec<u8> {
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

async fn put(b: &mut S3Backend, path: &str, bytes: &[u8]) -> u64 {
    let mut src = bytes;
    b.upload(path, 0, bytes.len() as u64, &mut src, &mut |_| {}).await.unwrap_or_else(|e| panic!("upload {path}: {e}"))
}

async fn get(b: &mut S3Backend, path: &str, offset: u64) -> Vec<u8> {
    let mut out = Vec::new();
    b.download(path, offset, &mut out, &mut |_| {}).await.unwrap_or_else(|e| panic!("download {path}: {e}"));
    out
}

async fn new_bucket(b: &mut S3Backend, tag: &str) -> String {
    let name = unique(tag);
    b.mkdir(&format!("/{name}")).await.unwrap_or_else(|e| panic!("create bucket {name}: {e}"));
    name
}

struct FailingSource {
    data: Vec<u8>,
    pos: usize,
    fail_at: usize,
}

impl AsyncRead for FailingSource {
    fn poll_read(mut self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        if self.pos >= self.fail_at {
            return Poll::Ready(Err(std::io::Error::other("source failed on purpose")));
        }
        let end = self.data.len().min(self.fail_at).min(self.pos + buf.remaining());
        let start = self.pos;
        buf.put_slice(&self.data[start..end]);
        self.pos = end;
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn list_buckets_and_create_bucket() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    assert_eq!(b.home().await.unwrap(), "/");
    assert_eq!(b.caps().checksum, Some(HashKind::Md5));
    assert!(!b.caps().rename_dirs && b.caps().resume_upload && b.caps().resume_download);
    let name = new_bucket(&mut b, "create").await;
    let buckets = b.list("/").await.unwrap();
    let e = buckets.iter().find(|e| e.name == name).expect("new bucket listed");
    assert!(e.is_dir());
    assert!(e.modified.is_some());
    assert!(b.stat(&format!("/{name}")).await.unwrap().is_dir());
    assert!(b.stat("/").await.unwrap().is_dir());
    assert!(matches!(b.mkdir(&format!("/{name}")).await, Err(Error::AlreadyExists(_))));
    assert!(b.list(&format!("/{name}")).await.unwrap().is_empty());
    assert!(b.stat(&format!("/{}", unique("missing"))).await.unwrap_err().is_not_found());
    assert!(b.list(&format!("/{}", unique("missing"))).await.unwrap_err().is_not_found());
}

#[tokio::test]
async fn mkdir_list_and_remove_empty_dir() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    let bucket = new_bucket(&mut b, "mkdir").await;
    let dir = format!("/{bucket}/photos");
    b.mkdir(&dir).await.unwrap();
    wherry_core::backend::mkdir_all(&mut b, &format!("/{bucket}/photos/2024/summer")).await.unwrap();
    let root = b.list(&format!("/{bucket}")).await.unwrap();
    assert_eq!(root.len(), 1);
    assert_eq!(root[0].name, "photos");
    assert!(root[0].is_dir());
    let photos = b.list(&dir).await.unwrap();
    assert_eq!(photos.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), vec!["2024"]);
    assert!(b.list(&format!("/{bucket}/photos/2024/summer")).await.unwrap().is_empty());
    assert!(b.stat(&format!("/{bucket}/photos/2024")).await.unwrap().is_dir());
    let err = b.remove_dir(&dir).await.unwrap_err();
    assert!(format!("{err}").contains("not empty"), "{err}");
    b.remove_dir(&format!("/{bucket}/photos/2024/summer")).await.unwrap();
    b.remove_dir(&format!("/{bucket}/photos/2024")).await.unwrap();
    b.remove_dir(&dir).await.unwrap();
    assert!(b.stat(&dir).await.unwrap_err().is_not_found());
    b.remove_dir(&dir).await.unwrap();
}

#[tokio::test]
async fn upload_small_download_and_checksum() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    let bucket = new_bucket(&mut b, "small").await;
    let body = data(100_000, 1);
    let path = format!("/{bucket}/docs/report.bin");
    let mut seen = 0u64;
    let mut src = &body[..];
    let n = b.upload(&path, 0, body.len() as u64, &mut src, &mut |d| seen += d).await.unwrap();
    assert_eq!(n, 100_000);
    assert_eq!(seen, 100_000);
    let st = b.stat(&path).await.unwrap();
    assert!(st.is_file());
    assert_eq!(st.size, 100_000);
    assert!(st.modified.is_some());
    let listed = b.list(&format!("/{bucket}/docs")).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].size, 100_000);
    let mut got_progress = 0u64;
    let mut out = Vec::new();
    b.download(&path, 0, &mut out, &mut |d| got_progress += d).await.unwrap();
    assert_eq!(out, body);
    assert_eq!(got_progress, 100_000);
    let sum = b.checksum(&path).await.unwrap().expect("checksum");
    assert_eq!(sum, hash_bytes(HashKind::Md5, &body));
    let empty = format!("/{bucket}/empty.txt");
    assert_eq!(put(&mut b, &empty, b"").await, 0);
    assert_eq!(b.stat(&empty).await.unwrap().size, 0);
    assert!(get(&mut b, &empty, 0).await.is_empty());
    assert_eq!(b.upload_resume_offset(&path, 100_000).await.unwrap(), 0);
}

#[tokio::test]
async fn upload_multipart_and_checksum() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    let bucket = new_bucket(&mut b, "multi").await;
    let body = data(12 * MIB as usize + 123, 2);
    let path = format!("/{bucket}/big.bin");
    let mut seen = 0u64;
    let mut src = &body[..];
    let n = b.upload(&path, 0, body.len() as u64, &mut src, &mut |d| seen += d).await.unwrap();
    assert_eq!(n, body.len() as u64);
    assert_eq!(seen, body.len() as u64);
    let sum = b.checksum(&path).await.unwrap().expect("multipart checksum");
    let kind = HashKind::S3MultipartMd5 { part_size: 5 * MIB };
    assert_eq!(sum.kind, kind);
    assert!(sum.hex.ends_with("-3"), "{}", sum.hex);
    assert_eq!(sum, hash_bytes(kind, &body));
    let head = b.head_object(&bucket, "big.bin").await.unwrap();
    assert_eq!(head.part_size, Some(5 * MIB));
    let out = get(&mut b, &path, 0).await;
    assert_eq!(hash_bytes(HashKind::Sha256, &out), hash_bytes(HashKind::Sha256, &body));
    assert!(b.list_uploads(&bucket, "big.bin").await.unwrap().is_empty());
}

#[tokio::test]
async fn interrupted_multipart_upload_resumes() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    let bucket = new_bucket(&mut b, "resume").await;
    let body = data(23 * MIB as usize + 777, 3);
    let total = body.len() as u64;
    let path = format!("/{bucket}/dir/resume.bin");
    let mut failing = FailingSource { data: body.clone(), pos: 0, fail_at: 12 * MIB as usize };
    let mut seen = 0u64;
    let err = b.upload(&path, 0, total, &mut failing, &mut |d| seen += d).await.unwrap_err();
    assert!(matches!(err, Error::Io(_)), "{err:?}");
    assert_eq!(seen, 10 * MIB);
    assert!(b.stat(&path).await.unwrap_err().is_not_found());
    assert_eq!(b.list_uploads(&bucket, "dir/resume.bin").await.unwrap().len(), 1);
    let mut fresh = connect(&m).await;
    let offset = fresh.upload_resume_offset(&path, total).await.unwrap();
    assert_eq!(offset, 10 * MIB);
    let mut rest = &body[offset as usize..];
    let mut more = 0u64;
    let n = fresh.upload(&path, offset, total, &mut rest, &mut |d| more += d).await.unwrap();
    assert_eq!(n, total - offset);
    assert_eq!(more, total - offset);
    let out = get(&mut fresh, &path, 0).await;
    assert_eq!(out.len(), body.len());
    assert_eq!(hash_bytes(HashKind::Md5, &out), hash_bytes(HashKind::Md5, &body));
    assert_eq!(hash_bytes(HashKind::Sha256, &out), hash_bytes(HashKind::Sha256, &body));
    let kind = HashKind::S3MultipartMd5 { part_size: 5 * MIB };
    assert_eq!(fresh.checksum(&path).await.unwrap().unwrap(), hash_bytes(kind, &body));
    assert!(fresh.list_uploads(&bucket, "dir/resume.bin").await.unwrap().is_empty());

    let mut failing = FailingSource { data: body.clone(), pos: 0, fail_at: 6 * MIB as usize };
    b.upload(&path, 0, total, &mut failing, &mut |_| {}).await.unwrap_err();
    assert_eq!(b.list_uploads(&bucket, "dir/resume.bin").await.unwrap().len(), 1);
    assert_eq!(b.upload_resume_offset(&path, total).await.unwrap(), 5 * MIB);
    assert_eq!(b.upload_resume_offset(&path, total + 5 * MIB * 10_000).await.unwrap(), 0);
    let mut src = &body[..];
    b.upload(&path, 0, total, &mut src, &mut |_| {}).await.unwrap();
    assert!(b.list_uploads(&bucket, "dir/resume.bin").await.unwrap().is_empty());
    assert_eq!(get(&mut b, &path, 0).await, body);
}

#[tokio::test]
async fn range_download_resume() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    let bucket = new_bucket(&mut b, "range").await;
    let body = data(3 * MIB as usize + 5, 4);
    let path = format!("/{bucket}/range.bin");
    put(&mut b, &path, &body).await;
    let tail = get(&mut b, &path, MIB).await;
    assert_eq!(tail, &body[MIB as usize..]);
    assert!(get(&mut b, &path, body.len() as u64).await.is_empty());
    assert!(b.download(&path, body.len() as u64 + 10, &mut Vec::new(), &mut |_| {}).await.is_err());

    let proxy = FaultProxy::start(m.addr()).await;
    let mut via =
        connect_site(&site_for(&format!("http://127.0.0.1:{}", proxy.port), &m.access_key, &m.secret_key)).await;
    proxy.cut_after_bytes(1_000_000);
    let mut first = Vec::new();
    let err = via.download(&path, 0, &mut first, &mut |_| {}).await.unwrap_err();
    assert!(err.is_retryable(), "{err:?}");
    assert!(!first.is_empty() && first.len() < body.len(), "{}", first.len());
    let rest = get(&mut via, &path, first.len() as u64).await;
    first.extend_from_slice(&rest);
    assert_eq!(hash_bytes(HashKind::Sha256, &first), hash_bytes(HashKind::Sha256, &body));
}

#[tokio::test]
async fn list_more_than_1000_objects() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    let bucket = new_bucket(&mut b, "page").await;
    let count = 1005usize;
    let mut tasks = Vec::new();
    for worker in 0..8usize {
        let s = site(&m);
        let bucket = bucket.clone();
        tasks.push(tokio::spawn(async move {
            let mut b = connect_site(&s).await;
            for i in (worker..count).step_by(8) {
                put(&mut b, &format!("/{bucket}/many/obj-{i:05}.txt"), format!("{i}").as_bytes()).await;
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    put(&mut b, &format!("/{bucket}/many/sub/inner.txt"), b"x").await;
    let listed = b.list(&format!("/{bucket}/many")).await.unwrap();
    assert_eq!(listed.len(), count + 1);
    let names: BTreeSet<String> = listed.iter().filter(|e| e.is_file()).map(|e| e.name.clone()).collect();
    assert_eq!(names.len(), count);
    assert!(names.contains("obj-00000.txt") && names.contains("obj-01004.txt"));
    assert!(listed.iter().any(|e| e.name == "sub" && e.is_dir()));
    assert_eq!(remove_recursive(&mut b, &format!("/{bucket}")).await.unwrap(), count as u64 + 4);
    assert!(b.stat(&format!("/{bucket}")).await.unwrap_err().is_not_found());
}

#[tokio::test]
async fn keys_with_special_characters() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    let bucket = new_bucket(&mut b, "chars").await;
    let names = [
        "a b.txt",
        "plus+sign.txt",
        "ünïcödé-файл-日本.txt",
        "percent%20literal%.txt",
        "hash#tag.txt",
        "question?mark.txt",
        "tilde~.txt",
        "brackets[1](2){3}.txt",
        "quote'\"&<>.txt",
        "semi;colon=eq,comma@at$dollar!.txt",
        " leading and trailing space ",
        "tab\tand-caret^.txt",
    ];
    let names: Vec<&str> = names.into_iter().filter(|n| host_fs_allows(n)).collect();
    let dir = format!("/{bucket}/dir with space+plus");
    for (i, n) in names.iter().enumerate() {
        put(&mut b, &format!("{dir}/{n}"), format!("content {i}").as_bytes()).await;
    }
    let listed = b.list(&dir).await.unwrap();
    let got: BTreeSet<String> = listed.iter().map(|e| e.name.clone()).collect();
    let want: BTreeSet<String> = names.iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want);
    let top = b.list(&format!("/{bucket}")).await.unwrap();
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].name, "dir with space+plus");
    for (i, n) in names.iter().enumerate() {
        let p = format!("{dir}/{n}");
        assert_eq!(b.stat(&p).await.unwrap().size, format!("content {i}").len() as u64, "{n}");
        assert_eq!(get(&mut b, &p, 0).await, format!("content {i}").as_bytes(), "{n}");
        assert!(b.checksum(&p).await.unwrap().is_some(), "{n}");
    }
    let renamed =
        if host_fs_allows("?") { format!("{dir}/renamed ü+%#?.txt") } else { format!("{dir}/renamed ü+%#.txt") };
    b.rename(&format!("{dir}/{}", names[2]), &renamed).await.unwrap();
    assert_eq!(get(&mut b, &renamed, 0).await, b"content 2");
}

#[tokio::test]
async fn rename_files_and_refuse_dirs() {
    let m = minio::shared();
    let small_copy = S3Options { copy_part_threshold: 6 * MIB, ..opts() };
    let mut b = wherry_s3::connect_with(&site(&m), &ConnectCtx::auto_accept(), small_copy).await.unwrap();
    let bucket = new_bucket(&mut b, "rename").await;
    let other = new_bucket(&mut b, "rename-to").await;
    let small = data(1000, 5);
    put(&mut b, &format!("/{bucket}/a.txt"), &small).await;
    b.rename(&format!("/{bucket}/a.txt"), &format!("/{bucket}/sub/b.txt")).await.unwrap();
    assert!(b.stat(&format!("/{bucket}/a.txt")).await.unwrap_err().is_not_found());
    assert_eq!(get(&mut b, &format!("/{bucket}/sub/b.txt"), 0).await, small);
    b.rename(&format!("/{bucket}/sub/b.txt"), &format!("/{other}/c.txt")).await.unwrap();
    assert_eq!(get(&mut b, &format!("/{other}/c.txt"), 0).await, small);
    let err = b.rename(&format!("/{bucket}/sub"), &format!("/{bucket}/sub2")).await.unwrap_err();
    assert!(err.is_not_found(), "{err:?}");
    b.mkdir(&format!("/{bucket}/folder")).await.unwrap();
    put(&mut b, &format!("/{bucket}/folder/x"), b"x").await;
    let err = b.rename(&format!("/{bucket}/folder"), &format!("/{bucket}/folder2")).await.unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "{err:?}");
    let big = data(13 * MIB as usize, 6);
    put(&mut b, &format!("/{bucket}/big.bin"), &big).await;
    b.rename(&format!("/{bucket}/big.bin"), &format!("/{bucket}/moved/big.bin")).await.unwrap();
    let moved = get(&mut b, &format!("/{bucket}/moved/big.bin"), 0).await;
    assert_eq!(hash_bytes(HashKind::Sha256, &moved), hash_bytes(HashKind::Sha256, &big));
    let sum = b.checksum(&format!("/{bucket}/moved/big.bin")).await.unwrap().expect("checksum after copy");
    assert_eq!(sum, hash_bytes(sum.kind, &big));
    assert!(b.stat(&format!("/{bucket}/big.bin")).await.unwrap_err().is_not_found());
}

#[tokio::test]
async fn delete_files_dirs_and_buckets() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    let bucket = new_bucket(&mut b, "delete").await;
    put(&mut b, &format!("/{bucket}/d/f1"), b"1").await;
    put(&mut b, &format!("/{bucket}/d/f2"), b"2").await;
    let err = b.remove_dir(&format!("/{bucket}")).await.unwrap_err();
    assert!(format!("{err}").contains("not empty"), "{err}");
    assert!(!err.is_retryable());
    let err = b.remove_dir(&format!("/{bucket}/d")).await.unwrap_err();
    assert!(format!("{err}").contains("not empty"), "{err}");
    b.remove_file(&format!("/{bucket}/d/f1")).await.unwrap();
    assert!(b.stat(&format!("/{bucket}/d/f1")).await.unwrap_err().is_not_found());
    b.remove_file(&format!("/{bucket}/d/f2")).await.unwrap();
    assert!(b.stat(&format!("/{bucket}/d")).await.unwrap_err().is_not_found());
    assert!(b.download(&format!("/{bucket}/d/f2"), 0, &mut Vec::new(), &mut |_| {}).await.unwrap_err().is_not_found());
    b.remove_dir(&format!("/{bucket}")).await.unwrap();
    assert!(b.stat(&format!("/{bucket}")).await.unwrap_err().is_not_found());
    assert!(b.list(&format!("/{bucket}")).await.unwrap_err().is_not_found());
    assert!(matches!(b.chmod(&format!("/{bucket}/x"), 0o644).await, Err(Error::Unsupported(_))));
    assert!(matches!(b.set_mtime(&format!("/{bucket}/x"), 0).await, Err(Error::Unsupported(_))));
}

#[tokio::test]
async fn wrong_credentials_give_auth_error() {
    let m = minio::shared();
    let s = site_for(&m.endpoint, &m.access_key, "definitely-wrong-secret");
    let err = wherry_s3::connect(&s, &ConnectCtx::auto_accept()).await.err().expect("wrong secret must fail");
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
    assert!(!err.is_retryable());
    let s = site_for(&m.endpoint, "NOSUCHACCESSKEY", &m.secret_key);
    let err = wherry_s3::connect(&s, &ConnectCtx::auto_accept()).await.err().expect("unknown key must fail");
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
    let mut ask = site(&m);
    ask.auth = AuthKind::Ask;
    ask.secret = None;
    let prompter = Arc::new(wherry_core::AutoPrompter::accept_all().with_secret(m.secret_key.clone()));
    let ctx = ConnectCtx::for_tests(prompter.clone(), None);
    let mut b = wherry_s3::connect(&ask, &ctx).await.expect("secret from the prompter");
    assert_eq!(prompter.secret_asked.load(Ordering::SeqCst), 1);
    b.list("/").await.unwrap();
    let closed = site_for(&format!("http://127.0.0.1:{}", wherry_testkit::env::free_port()), "a", "b");
    let err = wherry_s3::connect(&closed, &ConnectCtx::auto_accept()).await.err().expect("closed port must fail");
    assert!(matches!(err, Error::Connection(_)), "{err:?}");
}

#[tokio::test]
async fn anonymous_access_to_public_bucket() {
    let m = minio::shared();
    let mut b = connect(&m).await;
    let public = new_bucket(&mut b, "public").await;
    let private = new_bucket(&mut b, "private").await;
    put(&mut b, &format!("/{public}/pub/hello.txt"), b"hello world").await;
    put(&mut b, &format!("/{private}/secret.txt"), b"nope").await;
    let policy = format!(
        r#"{{"Version":"2012-10-17","Statement":[{{"Effect":"Allow","Principal":{{"AWS":["*"]}},"Action":["s3:GetBucketLocation","s3:ListBucket"],"Resource":["arn:aws:s3:::{public}"]}},{{"Effect":"Allow","Principal":{{"AWS":["*"]}},"Action":["s3:GetObject"],"Resource":["arn:aws:s3:::{public}/*"]}}]}}"#
    );
    b.put_bucket_policy(&public, &policy).await.unwrap();
    let mut anon_site =
        Site { protocol: Protocol::S3, host: m.endpoint.clone(), auth: AuthKind::Anonymous, ..Site::default() };
    anon_site.remote_dir = format!("/{public}");
    let ctx = ConnectCtx::auto_accept();
    let mut anon = wherry_s3::connect_with(&anon_site, &ctx, opts()).await.expect("anonymous connect");
    assert_eq!(anon.home().await.unwrap(), format!("/{public}"));
    let listed = anon.list(&format!("/{public}/pub")).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "hello.txt");
    assert_eq!(get(&mut anon, &format!("/{public}/pub/hello.txt"), 6).await, b"world");
    assert!(matches!(anon.list("/").await, Err(Error::PermissionDenied(_))));
    let err = anon.list(&format!("/{private}")).await.unwrap_err();
    assert!(matches!(err, Error::PermissionDenied(_)), "{err:?}");
    let mut src = &b"x"[..];
    let err = anon.upload(&format!("/{public}/new.txt"), 0, 1, &mut src, &mut |_| {}).await.unwrap_err();
    assert!(matches!(err, Error::PermissionDenied(_)), "{err:?}");
    let lines = ctx.log.since(0);
    assert!(lines.iter().any(|l| l.text.contains("anonymous")));
}

#[tokio::test]
async fn region_mismatch_is_retried_and_remembered() {
    let m = Minio::launch(MinioConfig { region: Some("eu-west-1".into()), ..MinioConfig::default() });
    let s = site(&m);
    let ctx = ConnectCtx::auto_accept();
    let mut b = wherry_s3::connect_with(&s, &ctx, opts()).await.expect("connect with the wrong region");
    let bucket = new_bucket(&mut b, "region").await;
    assert_eq!(b.bucket_region(&bucket), "eu-west-1");
    assert_eq!(b.region(), "eu-west-1");
    put(&mut b, &format!("/{bucket}/k"), b"v").await;
    assert_eq!(get(&mut b, &format!("/{bucket}/k"), 0).await, b"v");
    let second = new_bucket(&mut b, "region2").await;
    put(&mut b, &format!("/{second}/k"), b"w").await;
    let texts: Vec<String> = ctx.log.since(0).into_iter().map(|l| l.text).collect();
    assert_eq!(texts.iter().filter(|t| t.contains("AuthorizationHeaderMalformed")).count(), 1, "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("is in region eu-west-1")), "{texts:?}");
}

#[tokio::test]
async fn path_style_is_used_for_ip_hosts_even_when_virtual_requested() {
    let m = minio::shared();
    let mut s = site(&m);
    s.s3_url_style = S3UrlStyle::VirtualHost;
    let mut b = connect_site(&s).await;
    let bucket = new_bucket(&mut b, "style").await;
    put(&mut b, &format!("/{bucket}/k"), b"v").await;
    assert_eq!(get(&mut b, &format!("/{bucket}/k"), 0).await, b"v");
}

#[tokio::test]
async fn log_has_requests_but_no_secrets() {
    let m = minio::shared();
    let ctx = ConnectCtx::auto_accept();
    let mut b = wherry_s3::connect_with(&site(&m), &ctx, opts()).await.unwrap();
    let bucket = new_bucket(&mut b, "log").await;
    put(&mut b, &format!("/{bucket}/k.txt"), b"v").await;
    b.list(&format!("/{bucket}")).await.unwrap();
    let lines = ctx.log.since(0);
    assert!(lines.iter().any(|l| l.text == format!("PUT /{bucket}/k.txt")));
    assert!(lines.iter().any(|l| l.text.starts_with("200")));
    for l in &lines {
        assert!(!l.text.contains(&m.secret_key), "secret in log: {}", l.text);
        assert!(!l.text.contains("Signature="), "signature in log: {}", l.text);
        assert!(!l.text.contains("Credential="), "credential in log: {}", l.text);
    }
}

#[tokio::test]
async fn throughput_on_loopback() {
    let m = minio::shared();
    let mut b = wherry_s3::connect_with(&site(&m), &ConnectCtx::auto_accept(), S3Options::default()).await.unwrap();
    let bucket = new_bucket(&mut b, "speed").await;
    let body = data(64 * MIB as usize, 7);
    let path = format!("/{bucket}/speed.bin");
    let t = Instant::now();
    put(&mut b, &path, &body).await;
    let up = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let out = get(&mut b, &path, 0).await;
    let down = t.elapsed().as_secs_f64();
    assert_eq!(out.len(), body.len());
    eprintln!(
        "S3 loopback throughput, 64 MiB, 8 MiB parts: upload {:.0} MiB/s ({up:.2} s), download {:.0} MiB/s ({down:.2} s)",
        64.0 / up,
        64.0 / down
    );
    remove_recursive(&mut b, &format!("/{bucket}")).await.unwrap();
}
