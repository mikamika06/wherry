use std::fs::File;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub fn project_root() -> PathBuf {
    real_path(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

pub fn real_path(path: &Path) -> PathBuf {
    let p = path.canonicalize().unwrap_or_else(|e| panic!("cannot resolve {}: {e}", path.display()));
    strip_verbatim(p)
}

#[cfg(windows)]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p
    }
}

#[cfg(not(windows))]
fn strip_verbatim(p: PathBuf) -> PathBuf {
    p
}

pub fn test_env() -> PathBuf {
    std::env::var_os("WHERRY_TEST_ENV").map(PathBuf::from).unwrap_or_else(|| project_root().join(".test-env"))
}

pub fn venv_python() -> PathBuf {
    let p = if cfg!(windows) { test_env().join("venv/Scripts/python.exe") } else { test_env().join("venv/bin/python") };
    assert!(p.exists(), "missing {}: run scripts/test-env.sh first", p.display());
    p
}

pub fn python_check(python: &Path, code: &str) -> Result<(), String> {
    let out = Command::new(python)
        .arg("-c")
        .arg(code)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run {}: {e}", python.display()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }
}

pub fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

pub fn which(name: &str) -> Option<PathBuf> {
    let file = exe_name(name);
    let local = test_env().join("bin").join(&file);
    if local.is_file() {
        return Some(local);
    }
    std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|d| d.join(&file)).find(|p| p.is_file()))
}

pub fn host_fs_allows(name: &str) -> bool {
    if !cfg!(windows) {
        return !name.contains('/') && !name.contains('\0');
    }
    !name.is_empty()
        && !name.chars().any(|c| (c as u32) < 32 || "<>:\"/\\|?*".contains(c))
        && !name.ends_with(' ')
        && !name.ends_with('.')
}

pub fn require(name: &str) -> PathBuf {
    which(name).unwrap_or_else(|| panic!("{name} not found in .test-env/bin or PATH: run scripts/test-env.sh first"))
}

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub fn wait_for_port(port: u16, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

pub struct ServerProcess {
    pub name: String,
    pub port: u16,
    pub dir: tempfile::TempDir,
    child: Option<Child>,
}

impl ServerProcess {
    pub fn spawn(name: &str, mut cmd: Command, port: u16, dir: tempfile::TempDir) -> ServerProcess {
        let log = File::create(dir.path().join(format!("{name}.log"))).expect("server log");
        let log2 = log.try_clone().expect("server log");
        cmd.stdin(Stdio::null()).stdout(Stdio::from(log)).stderr(Stdio::from(log2)).env("PYTHONUTF8", "1");
        let child = cmd.spawn().unwrap_or_else(|e| panic!("failed to start {name}: {e}"));
        let server = ServerProcess { name: name.to_string(), port, dir, child: Some(child) };
        if !wait_for_port(port, Duration::from_secs(30)) {
            let log = server.log();
            panic!("{name} did not listen on 127.0.0.1:{port} within 30 s; log:\n{log}");
        }
        server
    }

    pub fn pid(&self) -> u32 {
        self.child.as_ref().map(|c| c.id()).unwrap_or(0)
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn log(&self) -> String {
        std::fs::read(self.dir.path().join(format!("{}.log", self.name)))
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            kill_tree(&mut c);
            let _ = c.wait();
        }
    }
}

#[cfg(windows)]
fn kill_tree(c: &mut Child) {
    if matches!(c.try_wait(), Ok(None)) {
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID"])
            .arg(c.id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = c.kill();
}

#[cfg(not(windows))]
fn kill_tree(c: &mut Child) {
    let _ = c.kill();
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        self.stop();
    }
}
