mod common;

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::*;
use tokio::io::AsyncWriteExt;
use wherry_testkit::sshd::Sshd;

fn ssh_opts(s: &Sshd) -> Vec<String> {
    vec![
        "-F".into(),
        "/dev/null".into(),
        "-i".into(),
        s.client_key.private.display().to_string(),
        "-o".into(),
        "IdentitiesOnly=yes".into(),
        "-o".into(),
        "IdentityAgent=none".into(),
        "-o".into(),
        "StrictHostKeyChecking=no".into(),
        "-o".into(),
        "UserKnownHostsFile=/dev/null".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "LogLevel=ERROR".into(),
        "-P".into(),
        s.port.to_string(),
    ]
}

fn timed(mut cmd: Command) -> Duration {
    let t = Instant::now();
    let out = cmd.stdin(Stdio::null()).output().unwrap();
    let d = t.elapsed();
    assert!(out.status.success(), "{:?} failed: {}", cmd, String::from_utf8_lossy(&out.stderr));
    d
}

fn sftp_cmd(s: &Sshd, batch: &Path, cipher: Option<&str>) -> Command {
    let mut c = Command::new("sftp");
    c.args(ssh_opts(s)).arg("-b").arg(batch);
    if let Some(cipher) = cipher {
        c.arg("-c").arg(cipher);
    }
    c.arg(format!("{}@127.0.0.1", s.user));
    c
}

fn scp_cmd(s: &Sshd, legacy: bool, from: String, to: String) -> Command {
    let mut c = Command::new("scp");
    c.args(ssh_opts(s));
    if legacy {
        c.arg("-O");
    }
    c.arg(from).arg(to);
    c
}

fn best(runs: usize, mut f: impl FnMut() -> Duration) -> Duration {
    (0..runs).map(|_| f()).min().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn bench_1gib_against_openssh() {
    let mib: u64 = std::env::var("WHERRY_BENCH_MIB").ok().and_then(|v| v.parse().ok()).unwrap_or(1024);
    let runs: usize = std::env::var("WHERRY_BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    let size = mib * 1024 * 1024;
    let s = Sshd::start();
    let local = tempfile::tempdir().unwrap();
    let src = local.path().join("src.bin");
    write_random_file(&src, size, 1);
    let remote_src = s.data.join("src.bin");
    std::fs::copy(&src, &remote_src).unwrap();
    let want = sha256_file(&src);
    assert_eq!(sha256_file(&remote_src), want);
    let rsrc = remote(&remote_src);
    let mut rows: Vec<(String, Duration)> = Vec::new();

    let t = trusting(s.known_hosts_line());
    let mut b = wherry_sftp::connect(&key_site(&s, &s.client_key.private), &t.ctx).await.unwrap();
    let down = local.path().join("ours-down.bin");
    let mut d_best = Duration::MAX;
    for _ in 0..runs {
        let mut out = tokio::fs::File::create(&down).await.unwrap();
        let st = Instant::now();
        let n = b.download(&rsrc, 0, &mut out, &mut |_| {}).await.unwrap();
        out.flush().await.unwrap();
        d_best = d_best.min(st.elapsed());
        assert_eq!(n, size);
    }
    assert_eq!(sha256_file(&down), want);
    rows.push(("wherry download".into(), d_best));
    let rup = format!("{}/ours-up.bin", remote(&s.data));
    let mut u_best = Duration::MAX;
    for _ in 0..runs {
        let mut f = tokio::fs::File::open(&src).await.unwrap();
        let st = Instant::now();
        let n = b.upload(&rup, 0, size, &mut f, &mut |_| {}).await.unwrap();
        u_best = u_best.min(st.elapsed());
        assert_eq!(n, size);
    }
    assert_eq!(sha256_file(&s.data.join("ours-up.bin")), want);
    rows.push(("wherry upload".into(), u_best));
    let log: Vec<String> = t
        .ctx
        .log
        .since(0)
        .iter()
        .map(|l| l.text.clone())
        .filter(|l| l.contains("cipher") || l.contains("in flight"))
        .collect();
    b.close().await.unwrap();

    if std::env::var_os("WHERRY_BENCH_ONLY_OURS").is_some() {
        println!("\n{} MiB, best of {runs}; {}", mib, log.join("; "));
        for (name, d) in &rows {
            println!("{:<40} {:>8.2} {:>10.0}", name, d.as_secs_f64(), size as f64 / 1e6 / d.as_secs_f64());
        }
        return;
    }
    let get_batch = local.path().join("get.batch");
    let ssh_down = local.path().join("ssh-down.bin");
    std::fs::write(&get_batch, format!("get \"{}\" \"{}\"\n", rsrc, ssh_down.display())).unwrap();
    let put_batch = local.path().join("put.batch");
    std::fs::write(&put_batch, format!("put \"{}\" \"{}/ssh-up.bin\"\n", src.display(), remote(&s.data))).unwrap();
    for cipher in [None, Some("aes128-gcm@openssh.com")] {
        let label = cipher.map(|c| format!(" -c {c}")).unwrap_or_default();
        rows.push((format!("sftp -b get{label}"), best(runs, || timed(sftp_cmd(&s, &get_batch, cipher)))));
        assert_eq!(std::fs::metadata(&ssh_down).unwrap().len(), size);
        rows.push((format!("sftp -b put{label}"), best(runs, || timed(sftp_cmd(&s, &put_batch, cipher)))));
        assert_eq!(std::fs::metadata(s.data.join("ssh-up.bin")).unwrap().len(), size);
    }
    let remote_spec = format!("{}@127.0.0.1:{}", s.user, rsrc);
    let up_spec = format!("{}@127.0.0.1:{}/scp-up.bin", s.user, remote(&s.data));
    for legacy in [false, true] {
        let label = if legacy { "scp -O" } else { "scp" };
        rows.push((
            format!("{label} download"),
            best(runs, || timed(scp_cmd(&s, legacy, remote_spec.clone(), ssh_down.display().to_string()))),
        ));
        rows.push((
            format!("{label} upload"),
            best(runs, || timed(scp_cmd(&s, legacy, src.display().to_string(), up_spec.clone()))),
        ));
    }

    println!("\n{} MiB over loopback, best of {runs}; {}", mib, log.join("; "));
    println!("{:<40} {:>8} {:>10}", "client", "seconds", "MB/s");
    for (name, d) in &rows {
        println!("{:<40} {:>8.2} {:>10.0}", name, d.as_secs_f64(), size as f64 / 1e6 / d.as_secs_f64());
    }
}
