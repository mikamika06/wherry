use std::time::Instant;

use wherry_core::{AuthKind, Backend, ConnectCtx, Error, FtpMode, Protocol, Result, Secret, Site, hash::hash_bytes};

fn var(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

fn pattern(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

async fn put(b: &mut dyn Backend, p: &str, data: &[u8], offset: u64) -> Result<u64> {
    let mut src = &data[offset as usize..];
    b.upload(p, offset, data.len() as u64, &mut src, &mut |_| {}).await
}

async fn get(b: &mut dyn Backend, p: &str, offset: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    b.download(p, offset, &mut out, &mut |_| {}).await?;
    Ok(out)
}

fn same(label: &str, a: &[u8], b: &[u8]) -> Result<()> {
    if a == b {
        Ok(())
    } else {
        Err(Error::Other(format!("{label}: content differs ({} vs {} bytes)", a.len(), b.len())))
    }
}

async fn scenario(b: &mut dyn Backend, base: &str, rounds: usize) -> Result<()> {
    let caps = b.caps();
    println!("home {} caps {caps:?}", b.home().await?);
    let dir = format!("{}/wherry interop ü {}", base.trim_end_matches('/'), std::process::id());
    b.mkdir(&dir).await?;
    if !matches!(b.mkdir(&dir).await, Err(Error::AlreadyExists(_))) {
        return Err(Error::Other("second mkdir did not report AlreadyExists".into()));
    }
    let t = Instant::now();
    for i in 0..rounds {
        put(b, &format!("{dir}/small {i}.bin"), &pattern(200_000 + i * 1000, i as u64 + 1), 0).await?;
    }
    println!("{rounds} uploads in a row in {:.2} s", t.elapsed().as_secs_f64());
    let t = Instant::now();
    for i in 0..rounds {
        let p = format!("{dir}/small {i}.bin");
        let data = pattern(200_000 + i * 1000, i as u64 + 1);
        same(&p, &get(b, &p, 0).await?, &data)?;
        if b.stat(&p).await?.size != data.len() as u64 {
            return Err(Error::Other(format!("{p}: wrong size from stat")));
        }
    }
    println!("{rounds} downloads and stats in {:.2} s", t.elapsed().as_secs_f64());
    let listed = b.list(&dir).await?;
    if listed.len() != rounds {
        return Err(Error::Other(format!("listing has {} entries, expected {rounds}", listed.len())));
    }
    if let Some(mib) = var("FTP_BIG_MIB").and_then(|m| m.parse::<usize>().ok()) {
        let data = pattern(mib << 20, 7);
        let p = format!("{dir}/speed.bin");
        let t = Instant::now();
        put(b, &p, &data, 0).await?;
        let up = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let back = get(b, &p, 0).await?;
        let down = t.elapsed().as_secs_f64();
        same("speed file", &back, &data)?;
        println!(
            "SPEED {mib} MiB: upload {up:.2} s ({:.0} MiB/s), download {down:.2} s ({:.0} MiB/s)",
            mib as f64 / up,
            mib as f64 / down
        );
        b.remove_file(&p).await?;
    }
    let big = pattern(16 << 20, 99);
    let p = format!("{dir}/big.bin");
    put(b, &p, &big[..6 << 20], 0).await?;
    let off = b.upload_resume_offset(&p, big.len() as u64).await?;
    if off != 6 << 20 {
        return Err(Error::Other(format!("resume offset {off}, expected {}", 6 << 20)));
    }
    let t = Instant::now();
    put(b, &p, &big, off).await?;
    same("resumed upload", &get(b, &p, 0).await?, &big)?;
    same("resumed download", &get(b, &p, 10 << 20).await?, &big[10 << 20..])?;
    println!("16 MiB resume checks in {:.2} s", t.elapsed().as_secs_f64());
    if let Some(kind) = caps.checksum {
        let c = b.checksum(&p).await?;
        let want = c.as_ref().map(|c| hash_bytes(c.kind, &big).hex);
        let ok = c.as_ref().map(|c| Some(&c.hex) == want.as_ref()).unwrap_or(false);
        println!("checksum {kind:?}: {}", if ok { "matches" } else { "MISMATCH" });
    }
    match b.chmod(&p, 0o640).await {
        Ok(()) => println!("chmod ok"),
        Err(e) => println!("chmod refused: {e}"),
    }
    if caps.set_mtime {
        b.set_mtime(&p, 1_600_000_000).await?;
        println!("set_mtime -> {:?}", b.stat(&p).await?.modified);
    }
    let q = format!("{dir}/renamed.bin");
    b.rename(&p, &q).await?;
    if !b.stat(&p).await.err().map(|e| e.is_not_found()).unwrap_or(false) {
        return Err(Error::Other("old name still exists after rename".into()));
    }
    b.remove_file(&q).await?;
    for i in 0..rounds {
        b.remove_file(&format!("{dir}/small {i}.bin")).await?;
    }
    b.remove_dir(&dir).await?;
    Ok(())
}

#[tokio::main]
async fn main() {
    let protocol = match var("FTP_PROTOCOL").as_deref() {
        Some("ftps") => Protocol::Ftps,
        Some("ftpes") => Protocol::Ftpes,
        _ => Protocol::Ftp,
    };
    let user = var("FTP_USER").unwrap_or_default();
    let site = Site {
        name: "interop".into(),
        protocol,
        host: var("FTP_HOST").unwrap_or_else(|| "127.0.0.1".into()),
        port: var("FTP_PORT").and_then(|p| p.parse().ok()).unwrap_or(0),
        auth: if user.is_empty() { AuthKind::Anonymous } else { AuthKind::Password },
        user,
        secret: var("FTP_PASS").map(Secret::new),
        ftp_mode: if var("FTP_MODE").as_deref() == Some("active") { FtpMode::Active } else { FtpMode::Passive },
        ..Site::default()
    };
    let rounds = var("FTP_ROUNDS").and_then(|r| r.parse().ok()).unwrap_or(20);
    let ctx = ConnectCtx::auto_accept();
    let outcome = async {
        let mut b = wherry_ftp::connect(&site, &ctx).await?;
        scenario(&mut *b, &var("FTP_DIR").unwrap_or_else(|| "/".into()), rounds).await?;
        b.close().await
    }
    .await;
    let lines = ctx.log.since(0);
    if var("FTP_VERBOSE").is_some() || outcome.is_err() {
        for l in &lines {
            println!("{} {}", l.level.label(), l.text);
        }
    }
    let unresumed = lines.iter().filter(|l| l.text.contains("did not resume")).count();
    println!("data connections without TLS session reuse: {unresumed}");
    match outcome {
        Ok(()) => println!("RESULT ok"),
        Err(e) => {
            println!("RESULT failed: {e}");
            std::process::exit(1);
        }
    }
}
