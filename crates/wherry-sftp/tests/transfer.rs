mod common;

use std::time::Instant;

use common::*;
use tokio::io::AsyncWriteExt;
use wherry_core::Backend;
use wherry_testkit::proxy::FaultProxy;
use wherry_testkit::sshd::Sshd;

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn resume_download_matches_sha256() {
    let s = Sshd::start();
    let src = s.data.join("big.bin");
    write_random_file(&src, 9 * 1024 * 1024 + 4321, 3);
    let local_dir = tempfile::tempdir().unwrap();
    let local = local_dir.path().join("big.part");
    let full = std::fs::read(&src).unwrap();
    let cut = 3 * 1024 * 1024 + 17;
    std::fs::write(&local, &full[..cut]).unwrap();
    let mut b = connect_sshd(&s).await;
    let mut f = tokio::fs::OpenOptions::new().append(true).open(&local).await.unwrap();
    let mut seen = 0u64;
    let n = b.download(&remote(&src), cut as u64, &mut f, &mut |d| seen += d).await.unwrap();
    f.flush().await.unwrap();
    drop(f);
    assert_eq!(n, (full.len() - cut) as u64);
    assert_eq!(seen, n);
    assert_eq!(sha256_file(&local), sha256_file(&src));
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn resume_upload_matches_sha256() {
    let s = Sshd::start();
    let local_dir = tempfile::tempdir().unwrap();
    let local = local_dir.path().join("up.bin");
    write_random_file(&local, 7 * 1024 * 1024 + 99, 4);
    let full = std::fs::read(&local).unwrap();
    let dst = s.data.join("up.bin");
    let rp = remote(&dst);
    let mut b = connect_sshd(&s).await;
    let cut = 2 * 1024 * 1024 + 5;
    let mut first = &full[..cut];
    b.upload(&rp, 0, full.len() as u64, &mut first, &mut |_| {}).await.unwrap();
    assert_eq!(std::fs::metadata(&dst).unwrap().len(), cut as u64);
    let offset = b.upload_resume_offset(&rp, full.len() as u64).await.unwrap();
    assert!(offset <= cut as u64, "{offset}");
    assert_eq!(b.upload_resume_offset(&rp, cut as u64).await.unwrap(), 0);
    let mut rest = &full[cut..];
    let mut seen = 0u64;
    let n = b.upload(&rp, cut as u64, full.len() as u64, &mut rest, &mut |d| seen += d).await.unwrap();
    assert_eq!((n, seen), ((full.len() - cut) as u64, (full.len() - cut) as u64));
    assert_eq!(sha256_file(&dst), sha256_file(&local));
    let mut garbage = pseudo_random(full.len() + 50_000, 99);
    garbage[..cut].copy_from_slice(&full[..cut]);
    std::fs::write(&dst, &garbage).unwrap();
    let mut rest = &full[cut..];
    b.upload(&rp, cut as u64, full.len() as u64, &mut rest, &mut |_| {}).await.unwrap();
    assert_eq!(sha256_file(&dst), sha256_file(&local), "resume must cut what lies past the offset");
    let mut empty: &[u8] = b"";
    b.upload(&rp, 0, 0, &mut empty, &mut |_| {}).await.unwrap();
    assert_eq!(std::fs::metadata(&dst).unwrap().len(), 0, "offset 0 truncates");
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn round_trip_256_mib_random_file() {
    let s = Sshd::start();
    let local_dir = tempfile::tempdir().unwrap();
    let src = local_dir.path().join("src.bin");
    let size = 256u64 * 1024 * 1024;
    write_random_file(&src, size, 42);
    let want = sha256_file(&src);
    let mut b = connect_sshd(&s).await;
    let rp = format!("{}/round.bin", remote(&s.data));
    let mut file = tokio::fs::File::open(&src).await.unwrap();
    let t = Instant::now();
    let n = b.upload(&rp, 0, size, &mut file, &mut |_| {}).await.unwrap();
    let up = t.elapsed();
    assert_eq!(n, size);
    assert_eq!(sha256_file(&s.data.join("round.bin")), want);
    let back = local_dir.path().join("back.bin");
    let mut out = tokio::fs::File::create(&back).await.unwrap();
    let t = Instant::now();
    let n = b.download(&rp, 0, &mut out, &mut |_| {}).await.unwrap();
    out.flush().await.unwrap();
    let down = t.elapsed();
    drop(out);
    assert_eq!(n, size);
    assert_eq!(sha256_file(&back), want);
    let sum = b.checksum(&rp).await.unwrap().expect("remote checksum");
    assert_eq!(sum.hex, want);
    let mb = size as f64 / 1e6;
    println!(
        "256 MiB round trip: upload {:.0} MB/s, download {:.0} MB/s",
        mb / up.as_secs_f64(),
        mb / down.as_secs_f64()
    );
    b.close().await.unwrap();
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn eight_concurrent_connections() {
    let s = Sshd::start();
    let base = remote(&s.data);
    let mut tasks = Vec::new();
    for i in 0..8u64 {
        let site = key_site(&s, &s.client_key.private);
        let line = s.known_hosts_line();
        let base = base.clone();
        tasks.push(tokio::spawn(async move {
            let t = trusting(line);
            let mut b = wherry_sftp::connect(&site, &t.ctx.with_source(format!("transfer {i}"))).await.unwrap();
            let data = pseudo_random(6 * 1024 * 1024 + i as usize * 1000, 100 + i);
            let p = format!("{base}/conc-{i}.bin");
            let mut src = &data[..];
            b.upload(&p, 0, data.len() as u64, &mut src, &mut |_| {}).await.unwrap();
            let mut out = Vec::new();
            b.download(&p, 0, &mut out, &mut |_| {}).await.unwrap();
            assert_eq!(sha256(&out), sha256(&data));
            let listed = b.list(&base).await.unwrap();
            assert!(listed.iter().any(|e| e.name == format!("conc-{i}.bin")));
            b.close().await.unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    for i in 0..8u64 {
        assert!(s.data.join(format!("conc-{i}.bin")).is_file());
    }
}

#[tokio::test]
#[cfg_attr(windows, ignore = "needs the OpenSSH sshd from /usr/sbin/sshd, which Windows lacks")]
async fn cut_connection_is_retryable_and_resume_completes() {
    let s = Sshd::start();
    let proxy = FaultProxy::start(format!("127.0.0.1:{}", s.port).parse().unwrap()).await;
    let t = trusting(s.host_key.known_hosts_line("127.0.0.1", proxy.port));
    let mut site = key_site(&s, &s.client_key.private);
    site.port = proxy.port;
    let size = 48u64 * 1024 * 1024;
    let src = s.data.join("cut.bin");
    write_random_file(&src, size, 9);
    let rp = remote(&src);
    let local_dir = tempfile::tempdir().unwrap();
    let local = local_dir.path().join("cut.part");
    let mut b = wherry_sftp::connect(&site, &t.ctx).await.unwrap();
    let mut f = tokio::fs::File::create(&local).await.unwrap();
    proxy.cut_after_bytes(6 * 1024 * 1024);
    let err = b.download(&rp, 0, &mut f, &mut |_| {}).await.unwrap_err();
    f.flush().await.unwrap();
    drop(f);
    assert!(err.is_retryable() && err.needs_new_connection(), "{err:?}");
    let have = std::fs::metadata(&local).unwrap().len();
    assert!(have < size, "{have}");
    drop(b);
    let mut b = wherry_sftp::connect(&site, &t.ctx).await.unwrap();
    let mut f = tokio::fs::OpenOptions::new().append(true).open(&local).await.unwrap();
    b.download(&rp, have, &mut f, &mut |_| {}).await.unwrap();
    f.flush().await.unwrap();
    drop(f);
    assert_eq!(sha256_file(&local), sha256_file(&src));

    let up = format!("{}/cut-up.bin", remote(&s.data));
    let mut source = tokio::fs::File::open(&src).await.unwrap();
    proxy.cut_after_bytes(6 * 1024 * 1024);
    let err = b.upload(&up, 0, size, &mut source, &mut |_| {}).await.unwrap_err();
    assert!(err.is_retryable() && err.needs_new_connection(), "{err:?}");
    drop(b);
    let mut b: Box<dyn Backend> = wherry_sftp::connect(&site, &t.ctx).await.unwrap();
    let offset = b.upload_resume_offset(&up, size).await.unwrap();
    assert!(offset < size);
    let mut source = tokio::fs::File::open(&src).await.unwrap();
    tokio::io::AsyncSeekExt::seek(&mut source, std::io::SeekFrom::Start(offset)).await.unwrap();
    b.upload(&up, offset, size, &mut source, &mut |_| {}).await.unwrap();
    assert_eq!(sha256_file(&s.data.join("cut-up.bin")), sha256_file(&src));
}
