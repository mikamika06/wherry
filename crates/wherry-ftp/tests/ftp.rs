use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;
use wherry_core::hash::{hash_bytes, hash_file};
use wherry_core::{
    AuthKind, AutoPrompter, Backend, ConnectCtx, EntryKind, Error, FtpMode, HashKind, Protocol, TrustDecision,
    TrustStore,
};
use wherry_testkit::ftpd::{FtpHash, FtpTls, Ftpd, FtpdOptions};

const HOST: &str = "127.0.0.1";

fn trusted_ctx(server: &Ftpd) -> ConnectCtx {
    let ctx = ConnectCtx::auto_accept();
    if let Some(fp) = &server.cert_fingerprint {
        ctx.trust.trust_cert(HOST, server.port(), fp, false).unwrap();
    }
    ctx
}

async fn connect(server: &Ftpd, mode: FtpMode, ctx: &ConnectCtx) -> Box<dyn Backend> {
    connect_site(server, server.site(mode), ctx).await
}

async fn connect_site(server: &Ftpd, site: wherry_core::Site, ctx: &ConnectCtx) -> Box<dyn Backend> {
    match wherry_ftp::connect(&site, ctx).await {
        Ok(b) => b,
        Err(e) => panic!("connect failed: {e}\nclient log:\n{}\nserver log:\n{}", client_log(ctx), server.log()),
    }
}

fn client_log(ctx: &ConnectCtx) -> String {
    ctx.log
        .since(0)
        .iter()
        .map(|l| format!("[{}] {} {}", l.source, l.level.label(), l.text))
        .collect::<Vec<_>>()
        .join("\n")
}

fn pattern(len: usize, seed: u64) -> Vec<u8> {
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

async fn put(b: &mut dyn Backend, path: &str, offset: u64, total: u64, data: &[u8]) -> u64 {
    let mut src = data;
    let mut seen = 0u64;
    let n = b
        .upload(path, offset, total, &mut src, &mut |d| seen += d)
        .await
        .unwrap_or_else(|e| panic!("upload {path}: {e}"));
    assert_eq!(seen, n);
    n
}

async fn get(b: &mut dyn Backend, path: &str, offset: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut seen = 0u64;
    let n =
        b.download(path, offset, &mut out, &mut |d| seen += d).await.unwrap_or_else(|e| panic!("download {path}: {e}"));
    assert_eq!(n, out.len() as u64);
    assert_eq!(seen, n);
    out
}

fn sha(data: &[u8]) -> String {
    hash_bytes(HashKind::Sha256, data).hex
}

async fn big_file_roundtrip(b: &mut dyn Backend, remote: &str, label: &str) {
    const SIZE: usize = 64 * 1024 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("big.src");
    let dst = dir.path().join("big.dst");
    let block = pattern(1 << 20, 99);
    {
        let mut f = std::fs::File::create(&src).unwrap();
        for i in 0..(SIZE >> 20) {
            let mut chunk = block.clone();
            chunk[..8].copy_from_slice(&(i as u64).to_le_bytes());
            std::io::Write::write_all(&mut f, &chunk).unwrap();
        }
    }
    let want = hash_file(&src, HashKind::Sha256).await.unwrap();
    let t = Instant::now();
    let mut file = tokio::fs::File::open(&src).await.unwrap();
    let n = b.upload(remote, 0, SIZE as u64, &mut file, &mut |_| {}).await.unwrap();
    let up = t.elapsed();
    assert_eq!(n, SIZE as u64);
    assert_eq!(b.stat(remote).await.unwrap().size, SIZE as u64);
    let t = Instant::now();
    let mut out = tokio::fs::File::create(&dst).await.unwrap();
    let n = b.download(remote, 0, &mut out, &mut |_| {}).await.unwrap();
    out.flush().await.unwrap();
    drop(out);
    let down = t.elapsed();
    assert_eq!(n, SIZE as u64);
    assert_eq!(hash_file(&dst, HashKind::Sha256).await.unwrap(), want);
    let mib = SIZE as f64 / (1024.0 * 1024.0);
    eprintln!(
        "SPEED {label}: 64 MiB upload {:.2} s ({:.0} MiB/s), download {:.2} s ({:.0} MiB/s)",
        up.as_secs_f64(),
        mib / up.as_secs_f64(),
        down.as_secs_f64(),
        mib / down.as_secs_f64()
    );
}

async fn suite(tls: FtpTls, mode: FtpMode) {
    let label = format!("{tls:?}/{mode:?}");
    let server = Ftpd::start(FtpdOptions::new(tls));
    let ctx = trusted_ctx(&server);
    let mut b = connect(&server, mode, &ctx).await;
    let b = &mut *b;
    assert_eq!(b.home().await.unwrap(), "/");
    let caps = b.caps();
    assert!(caps.resume_download && caps.resume_upload && caps.set_mtime && caps.chmod && caps.rename_dirs);
    assert_eq!(caps.checksum, None);

    let dir = "/Папка з пробілами ü";
    b.mkdir(dir).await.unwrap();
    assert!(matches!(b.mkdir(dir).await, Err(Error::AlreadyExists(_))), "mkdir twice");
    let d = b.stat(dir).await.unwrap();
    assert!(d.is_dir());
    assert_eq!(d.name, "Папка з пробілами ü");
    assert!(server.root().join("Папка з пробілами ü").is_dir());

    let small = pattern(300_000, 1);
    let file = format!("{dir}/файл  name ü.bin");
    assert_eq!(put(b, &file, 0, small.len() as u64, &small).await, small.len() as u64);
    let on_disk = server.root().join("Папка з пробілами ü").join("файл  name ü.bin");
    assert_eq!(std::fs::read(&on_disk).unwrap(), small);

    let e = b.stat(&file).await.unwrap();
    assert!(e.is_file());
    assert_eq!(e.name, "файл  name ü.bin");
    assert_eq!(e.size, small.len() as u64);
    assert!(e.modified.is_some());

    let empty = format!("{dir}/empty");
    assert_eq!(put(b, &empty, 0, 0, &[]).await, 0);
    assert_eq!(get(b, &empty, 0).await, Vec::<u8>::new());

    let listing = b.list(dir).await.unwrap();
    let mut names: Vec<&str> = listing.iter().map(|e| e.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["empty", "файл  name ü.bin"]);
    let le = listing.iter().find(|e| e.name == "файл  name ü.bin").unwrap();
    assert_eq!(le.kind, EntryKind::File);
    assert_eq!(le.size, small.len() as u64);
    let root = b.list("/").await.unwrap();
    assert!(root.iter().any(|e| e.name == "Папка з пробілами ü" && e.is_dir()));

    assert_eq!(get(b, &file, 0).await, small);
    let tail = get(b, &file, 123_457).await;
    let mut joined = small[..123_457].to_vec();
    joined.extend_from_slice(&tail);
    assert_eq!(sha(&joined), sha(&small));

    let resumed = format!("{dir}/resume up.bin");
    put(b, &resumed, 0, 100_000, &small[..100_000]).await;
    assert_eq!(b.upload_resume_offset(&resumed, small.len() as u64).await.unwrap(), 100_000);
    assert_eq!(put(b, &resumed, 100_000, small.len() as u64, &small[100_000..]).await, (small.len() - 100_000) as u64);
    let disk = std::fs::read(server.root().join("Папка з пробілами ü").join("resume up.bin")).unwrap();
    assert_eq!(sha(&disk), sha(&small));
    assert!(matches!(
        b.upload(&resumed, 5, small.len() as u64, &mut &small[5..], &mut |_| {}).await,
        Err(Error::Other(_))
    ));

    b.chmod(&file, 0o600).await.unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&on_disk).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(b.stat(&file).await.unwrap().mode, Some(0o600));
    }
    b.chmod(&file, 0o644).await.unwrap();

    b.set_mtime(&file, 1_600_000_000).await.unwrap();
    assert_eq!(b.stat(&file).await.unwrap().modified, Some(1_600_000_000));
    let disk_mtime = std::fs::metadata(&on_disk).unwrap().modified().unwrap();
    assert_eq!(disk_mtime.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(), 1_600_000_000);

    let renamed = format!("{dir}/renamed ü.bin");
    b.rename(&file, &renamed).await.unwrap();
    assert!(b.stat(&file).await.unwrap_err().is_not_found());
    assert_eq!(get(b, &renamed, 0).await, small);
    let dir2 = "/Перейменована тека";
    b.rename(dir, dir2).await.unwrap();
    assert!(b.stat(dir).await.unwrap_err().is_not_found());
    let renamed = format!("{dir2}/renamed ü.bin");
    assert!(b.stat(&renamed).await.unwrap().is_file());

    big_file_roundtrip(b, &format!("{dir2}/big file.bin"), &label).await;

    assert!(matches!(b.remove_dir(dir2).await, Err(Error::Other(_))));
    for e in b.list(dir2).await.unwrap() {
        b.remove_file(&format!("{dir2}/{}", e.name)).await.unwrap();
    }
    assert!(b.remove_file(&renamed).await.unwrap_err().is_not_found());
    assert!(b.list(dir2).await.unwrap().is_empty());
    b.remove_dir(dir2).await.unwrap();
    assert!(b.stat(dir2).await.unwrap_err().is_not_found());
    assert!(b.list("/").await.unwrap().is_empty());
    b.close().await.unwrap();

    let log = client_log(&ctx);
    assert!(log.contains("PASS ********"));
    assert!(!log.contains(&server.password));
    if tls != FtpTls::None {
        let (resumed, fresh) = server.data_tls_sessions();
        assert!(resumed > 10, "{label}: resumed data sessions {resumed}");
        assert_eq!(fresh, 0, "{label}: data connections without TLS session reuse");
        assert!(!log.contains("did not resume"));
    }
}

macro_rules! suite_test {
    ($name:ident, $tls:expr, $mode:expr) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn $name() {
            suite($tls, $mode).await
        }
    };
}

suite_test!(plain_passive, FtpTls::None, FtpMode::Passive);
suite_test!(plain_active, FtpTls::None, FtpMode::Active);
suite_test!(explicit_tls_passive, FtpTls::Explicit, FtpMode::Passive);
suite_test!(explicit_tls_active, FtpTls::Explicit, FtpMode::Active);
suite_test!(implicit_tls_passive, FtpTls::Implicit, FtpMode::Passive);
suite_test!(implicit_tls_active, FtpTls::Implicit, FtpMode::Active);

fn prompting_ctx(cert: TrustDecision) -> (Arc<AutoPrompter>, ConnectCtx) {
    let p = Arc::new(AutoPrompter::new(TrustDecision::Reject, cert));
    let ctx = ConnectCtx::for_tests(p.clone(), None);
    (p, ctx)
}

async fn cert_accept_once(server: Ftpd) {
    let (p, ctx) = prompting_ctx(TrustDecision::AcceptOnce);
    let mut b = connect(&server, FtpMode::Passive, &ctx).await;
    assert_eq!(p.cert_count(), 1);
    let info = p.last_cert.lock().unwrap().clone().unwrap();
    assert_eq!(Some(info.fingerprint_sha256), server.cert_fingerprint);
    assert_eq!(info.port, server.port());
    put(&mut *b, "/a.txt", 0, 5, b"hello").await;
    assert_eq!(b.list("/").await.unwrap().len(), 1);
    b.close().await.unwrap();
    let mut b = connect(&server, FtpMode::Active, &ctx).await;
    assert_eq!(get(&mut *b, "/a.txt", 0).await, b"hello");
    assert_eq!(p.cert_count(), 1);
    b.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cert_prompt_accept_once_explicit() {
    cert_accept_once(Ftpd::explicit()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cert_prompt_accept_once_implicit() {
    cert_accept_once(Ftpd::implicit()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cert_reject_fails() {
    for server in [Ftpd::explicit(), Ftpd::implicit()] {
        let (p, ctx) = prompting_ctx(TrustDecision::Reject);
        let r = wherry_ftp::connect(&server.site(FtpMode::Passive), &ctx).await;
        assert!(matches!(r, Err(Error::CertRejected(_))), "{:?}", r.err());
        assert_eq!(p.cert_count(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cert_trusted_earlier_does_not_prompt() {
    let server = Ftpd::explicit();
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("trusted_certs.json");
    TrustStore::load(&store).trust_cert(HOST, server.port(), server.cert_fingerprint.as_ref().unwrap(), true).unwrap();
    let (p, mut ctx) = prompting_ctx(TrustDecision::Reject);
    ctx.trust = Arc::new(TrustStore::load(&store));
    let mut b = connect(&server, FtpMode::Passive, &ctx).await;
    assert!(b.list("/").await.unwrap().is_empty());
    assert_eq!(p.cert_count(), 0);
    b.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ftp_upgrades_to_tls_when_offered() {
    for advertise_auth in [true, false] {
        let server = Ftpd::start(FtpdOptions { advertise_auth, ..FtpdOptions::new(FtpTls::Explicit) });
        let ctx = trusted_ctx(&server);
        let mut site = server.site(FtpMode::Passive);
        site.protocol = Protocol::Ftp;
        let mut b = connect_site(&server, site, &ctx).await;
        assert_eq!(b.protocol(), Protocol::Ftp);
        put(&mut *b, "/up.txt", 0, 3, b"abc").await;
        assert_eq!(get(&mut *b, "/up.txt", 0).await, b"abc");
        b.close().await.unwrap();
        let log = client_log(&ctx);
        assert!(log.contains("Command AUTH TLS"), "{log}");
        assert!(log.contains("TLS connection established"));
        assert!(log.contains("Command PROT P"));
        assert!(!log.contains("insecure server"));
        assert_eq!(log.contains("Response  AUTH TLS"), advertise_auth, "{log}");
        let (resumed, fresh) = server.data_tls_sessions();
        assert!(resumed >= 2 && fresh == 0, "advertise_auth {advertise_auth}: {resumed} {fresh}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ftp_stays_plain_with_warning_when_tls_not_offered() {
    let server = Ftpd::plain();
    let ctx = trusted_ctx(&server);
    let mut b = connect(&server, FtpMode::Passive, &ctx).await;
    put(&mut *b, "/p.txt", 0, 1, b"x").await;
    assert_eq!(get(&mut *b, "/p.txt", 0).await, b"x");
    b.close().await.unwrap();
    let log = client_log(&ctx);
    assert!(log.contains("Command AUTH TLS"), "{log}");
    assert!(log.contains("Warning: insecure server"), "{log}");
    assert!(!log.contains("TLS connection established"));
    assert!(!log.contains("Command PROT"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ftpes_requires_tls() {
    let server = Ftpd::plain();
    let ctx = trusted_ctx(&server);
    let mut site = server.site(FtpMode::Passive);
    site.protocol = Protocol::Ftpes;
    let r = wherry_ftp::connect(&site, &ctx).await;
    assert!(matches!(r, Err(Error::Unsupported(_))), "{:?}", r.err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anonymous_login() {
    let mut opts = FtpdOptions::new(FtpTls::None);
    opts.anonymous = true;
    let server = Ftpd::start(opts);
    std::fs::write(server.root().join("readme.txt"), b"public").unwrap();
    let ctx = trusted_ctx(&server);
    let mut site = server.site(FtpMode::Passive);
    site.auth = AuthKind::Anonymous;
    site.user.clear();
    site.secret = None;
    let mut b = connect_site(&server, site, &ctx).await;
    let l = b.list("/").await.unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(get(&mut *b, "/readme.txt", 0).await, b"public");
    assert!(matches!(b.mkdir("/nope").await, Err(Error::PermissionDenied(_))));
    b.close().await.unwrap();
    assert!(client_log(&ctx).contains("Command USER anonymous"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_password_is_auth_error() {
    let server = Ftpd::explicit();
    let ctx = trusted_ctx(&server);
    let mut site = server.site(FtpMode::Passive);
    site.secret = Some(wherry_core::Secret::new("wrong"));
    let r = wherry_ftp::connect(&site, &ctx).await;
    let err = r.err().expect("login must fail");
    assert!(matches!(err, Error::Auth(_)), "{err:?}");
    assert!(!err.is_retryable());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_for_password() {
    let server = Ftpd::plain();
    let prompter = Arc::new(AutoPrompter::accept_all().with_secret(server.password.clone()));
    let ctx = ConnectCtx::for_tests(prompter.clone(), None);
    let mut site = server.site(FtpMode::Passive);
    site.auth = AuthKind::Ask;
    site.secret = None;
    let mut b = connect_site(&server, site.clone(), &ctx).await;
    assert!(b.list("/").await.unwrap().is_empty());
    b.close().await.unwrap();
    assert_eq!(prompter.secret_asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    let ctx = ConnectCtx::for_tests(Arc::new(AutoPrompter::accept_all()), None);
    assert!(matches!(wherry_ftp::connect(&site, &ctx).await, Err(Error::Cancelled)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn four_concurrent_connections() {
    let server = Ftpd::explicit();
    let ctx = trusted_ctx(&server);
    let mut tasks = Vec::new();
    for i in 0..4u64 {
        let site = server.site(if i % 2 == 0 { FtpMode::Passive } else { FtpMode::Active });
        let ctx = ctx.with_source(format!("conn {i}"));
        tasks.push(tokio::spawn(async move {
            let mut b = wherry_ftp::connect(&site, &ctx).await.map_err(|e| format!("conn {i} connect: {e}"))?;
            let data = pattern(3_000_000 + i as usize * 1000, i + 10);
            let path = format!("/c{i}.bin");
            for round in 0..3 {
                let mut src = &data[..];
                b.upload(&path, 0, data.len() as u64, &mut src, &mut |_| {})
                    .await
                    .map_err(|e| format!("conn {i} round {round} upload: {e}"))?;
                let mut out = Vec::new();
                b.download(&path, 0, &mut out, &mut |_| {})
                    .await
                    .map_err(|e| format!("conn {i} round {round} download: {e}"))?;
                if sha(&out) != sha(&data) {
                    return Err(format!("conn {i} round {round}: content differs"));
                }
                let l = b.list("/").await.map_err(|e| format!("conn {i} round {round} list: {e}"))?;
                if l.is_empty() {
                    return Err(format!("conn {i} round {round}: empty listing"));
                }
            }
            b.close().await.map_err(|e| format!("conn {i} close: {e}"))
        }));
    }
    let mut errors = Vec::new();
    for t in tasks {
        if let Err(e) = t.await.unwrap() {
            errors.push(e);
        }
    }
    assert!(errors.is_empty(), "{errors:?}\nclient log:\n{}\nserver log:\n{}", client_log(&ctx), server.log());
    let (resumed, fresh) = server.data_tls_sessions();
    assert_eq!(fresh, 0);
    assert!(resumed >= 36);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_uploads_keep_resuming_tls_session() {
    for (tls12, mode) in [(false, FtpMode::Passive), (false, FtpMode::Active), (true, FtpMode::Passive)] {
        let mut opts = FtpdOptions::new(FtpTls::Explicit);
        opts.tls12_only = tls12;
        let server = Ftpd::start(opts);
        let ctx = trusted_ctx(&server);
        let mut b = connect(&server, mode, &ctx).await;
        for i in 0..15 {
            put(&mut *b, &format!("/u{i}"), 0, 4, b"data").await;
        }
        assert_eq!(b.list("/").await.unwrap().len(), 15);
        for i in 0..5 {
            assert_eq!(get(&mut *b, &format!("/u{i}"), 0).await, b"data");
        }
        assert!(b.stat("/missing").await.unwrap_err().is_not_found());
        assert!(get_err(&mut *b, "/missing").await.is_not_found());
        put(&mut *b, "/after-error", 0, 1, b"z").await;
        b.close().await.unwrap();
        let (resumed, fresh) = server.data_tls_sessions();
        assert_eq!(fresh, 0, "tls12={tls12} {mode:?}\n{}", server.log());
        assert!(resumed >= 21, "tls12={tls12} {mode:?}: {resumed}");
        let version = if tls12 { "TLSv1.2" } else { "TLSv1.3" };
        assert!(server.log().contains(&format!("version={version}")));
    }
}

async fn get_err(b: &mut dyn Backend, path: &str) -> Error {
    let mut out = Vec::new();
    b.download(path, 0, &mut out, &mut |_| {}).await.unwrap_err()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_fallback_and_symlinks() {
    for mlst in [false, true] {
        let mut opts = FtpdOptions::new(FtpTls::None);
        opts.mlst = mlst;
        let server = Ftpd::start(opts);
        let root = server.root();
        std::fs::create_dir(root.join("real dir")).unwrap();
        std::fs::write(root.join("real dir/inner.txt"), b"in").unwrap();
        std::fs::write(root.join("файл з пробілом.txt"), b"0123456789").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("real dir"), root.join("dir link")).unwrap();
            std::os::unix::fs::symlink(root.join("файл з пробілом.txt"), root.join("file link")).unwrap();
        }
        let ctx = trusted_ctx(&server);
        let mut b = connect(&server, FtpMode::Passive, &ctx).await;
        assert!(b.caps().resume_download);
        let mut l = b.list("/").await.unwrap();
        l.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<&str> = l.iter().map(|e| e.name.as_str()).collect();
        #[cfg(unix)]
        assert_eq!(names, vec!["dir link", "file link", "real dir", "файл з пробілом.txt"]);
        #[cfg(not(unix))]
        assert_eq!(names, vec!["real dir", "файл з пробілом.txt"]);
        let get_e = |n: &str| l.iter().find(|e| e.name == n).unwrap().clone();
        assert_eq!(get_e("real dir").kind, EntryKind::Dir);
        let f = get_e("файл з пробілом.txt");
        assert_eq!((f.kind, f.size), (EntryKind::File, 10));
        if cfg!(unix) || !mlst {
            assert!(f.mode.is_some());
        }
        #[cfg(unix)]
        {
            let dl = get_e("dir link");
            assert_eq!(dl.kind, EntryKind::Dir, "mlst={mlst}");
            let fl = get_e("file link");
            assert_eq!(fl.kind, EntryKind::File);
            assert_eq!(fl.size, 10, "mlst={mlst}");
            if !mlst {
                assert!(dl.is_link && fl.is_link);
                assert!(dl.link_target.as_deref().unwrap().ends_with("real dir"));
            }
            assert!(b.stat("/dir link").await.unwrap().is_dir());
            assert!(b.stat("/file link").await.unwrap().is_file());
            assert_eq!(b.list("/dir link").await.unwrap().len(), 1);
        }
        let s = b.stat("/real dir/inner.txt").await.unwrap();
        assert_eq!((s.name.as_str(), s.size), ("inner.txt", 2));
        assert!(s.modified.is_some());
        assert!(b.stat("/").await.unwrap().is_dir());
        assert!(b.stat("/nothing here").await.unwrap_err().is_not_found());
        assert!(b.list("/nothing here").await.unwrap_err().is_not_found());
        assert!(b.list("/").await.is_ok());
        b.close().await.unwrap();
        let log = client_log(&ctx);
        assert_eq!(log.contains("Command MLSD"), mlst);
        assert_eq!(log.contains("Command LIST"), !mlst);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pasv_with_unroutable_address_uses_server_address() {
    for tls in [FtpTls::None, FtpTls::Explicit] {
        let mut opts = FtpdOptions::new(tls);
        opts.epsv = false;
        opts.masquerade = Some("10.255.255.1".into());
        let server = Ftpd::start(opts);
        let ctx = trusted_ctx(&server);
        let mut b = connect(&server, FtpMode::Passive, &ctx).await;
        put(&mut *b, "/m.bin", 0, 4, b"mask").await;
        assert_eq!(get(&mut *b, "/m.bin", 0).await, b"mask");
        assert_eq!(b.list("/").await.unwrap().len(), 1);
        b.close().await.unwrap();
        let log = client_log(&ctx);
        assert!(log.contains("Command EPSV"));
        assert!(log.contains("Command PASV"));
        assert!(log.contains("address 10.255.255.1, using the server address 127.0.0.1"), "{log}");
        assert_eq!(log.matches("Command EPSV").count(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checksums() {
    let data = pattern(1_234_567, 5);
    for (hash, kind) in
        [(FtpHash::Hash, Some(HashKind::Sha256)), (FtpHash::XCommands, Some(HashKind::Sha256)), (FtpHash::None, None)]
    {
        let mut opts = FtpdOptions::new(FtpTls::Implicit);
        opts.hash = hash;
        let server = Ftpd::start(opts);
        let ctx = trusted_ctx(&server);
        let mut b = connect(&server, FtpMode::Passive, &ctx).await;
        assert_eq!(b.caps().checksum, kind);
        put(&mut *b, "/sum me.bin", 0, data.len() as u64, &data).await;
        let got = b.checksum("/sum me.bin").await.unwrap();
        match kind {
            Some(k) => assert_eq!(got.unwrap(), hash_bytes(k, &data)),
            None => assert!(got.is_none()),
        }
        if hash == FtpHash::Hash {
            assert!(client_log(&ctx).contains("Command OPTS HASH SHA-256"));
            assert!(b.checksum("/missing").await.unwrap_err().is_not_found());
            assert_eq!(b.checksum("/sum me.bin").await.unwrap().unwrap().hex, sha(&data));
            assert_eq!(client_log(&ctx).matches("OPTS HASH").count(), 1);
        }
        if hash == FtpHash::XCommands {
            assert!(client_log(&ctx).contains("Command XSHA256 /sum me.bin"));
        }
        b.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn errors_keep_connection_usable() {
    let server = Ftpd::plain();
    let ctx = trusted_ctx(&server);
    let mut b = connect(&server, FtpMode::Active, &ctx).await;
    std::fs::write(server.root().join("f"), b"1").unwrap();
    assert!(get_err(&mut *b, "/nope").await.is_not_found());
    assert!(b.remove_file("/nope").await.unwrap_err().is_not_found());
    assert!(b.remove_dir("/nope").await.unwrap_err().is_not_found());
    assert!(b.rename("/nope", "/x").await.unwrap_err().is_not_found());
    assert!(matches!(b.list("/f").await, Err(Error::Other(_))));
    assert!(b.stat("/f").await.unwrap().is_file());
    assert!(b.mkdir("/a/b").await.unwrap_err().is_not_found());
    assert!(b.download("/f", 0, &mut Vec::new(), &mut |_| {}).await.is_ok());
    assert!(b.list("/x\r\nDELE /f").await.is_err());
    assert!(server.root().join("f").exists());
    let mut stuck = Stuck;
    let r = tokio::time::timeout(Duration::from_millis(300), b.download("/f", 0, &mut stuck, &mut |_| {})).await;
    assert!(r.is_err());
    assert!(matches!(b.list("/").await, Err(Error::Connection(_))));
    b.close().await.unwrap();
}

struct Stuck;

impl tokio::io::AsyncWrite for Stuck {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, _: &[u8]) -> Poll<std::io::Result<usize>> {
        Poll::Pending
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn silent_server_times_out() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hold = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((s, _)) = listener.accept().await {
            held.push(s);
        }
    });
    let mut ctx = ConnectCtx::auto_accept();
    ctx.timeout = Duration::from_millis(700);
    let site =
        wherry_core::Site { protocol: Protocol::Ftp, host: HOST.into(), port, user: "u".into(), ..Default::default() };
    let t = Instant::now();
    let r = wherry_ftp::connect(&site, &ctx).await;
    assert!(matches!(r, Err(Error::Timeout(_))), "{:?}", r.err());
    assert!(t.elapsed() < Duration::from_secs(5));
    hold.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_port_is_connection_error() {
    let port = wherry_testkit::env::free_port();
    let site = wherry_core::Site { protocol: Protocol::Ftps, host: HOST.into(), port, ..Default::default() };
    let r = wherry_ftp::connect(&site, &ConnectCtx::auto_accept()).await;
    let e = r.err().unwrap();
    assert!(matches!(e, Error::Connection(_)), "{e:?}");
    assert!(e.is_retryable());
}
