use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LogLevel {
    Status,
    Command,
    Response,
    Error,
    Transfer,
}

impl LogLevel {
    pub fn label(&self) -> &'static str {
        match self {
            LogLevel::Status => "Status",
            LogLevel::Command => "Command",
            LogLevel::Response => "Response",
            LogLevel::Error => "Error",
            LogLevel::Transfer => "Transfer",
        }
    }
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub seq: u64,
    pub time: SystemTime,
    pub level: LogLevel,
    pub source: String,
    pub text: String,
}

type Notify = Arc<dyn Fn() + Send + Sync>;

struct Inner {
    lines: VecDeque<LogLine>,
    next_seq: u64,
    cap: usize,
    file: Option<File>,
    notify: Option<Notify>,
}

#[derive(Clone)]
pub struct Log {
    inner: Arc<Mutex<Inner>>,
}

impl Default for Log {
    fn default() -> Self {
        Log::new(10_000)
    }
}

impl std::fmt::Debug for Log {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Log")
    }
}

impl Log {
    pub fn new(cap: usize) -> Self {
        Log {
            inner: Arc::new(Mutex::new(Inner {
                lines: VecDeque::new(),
                next_seq: 0,
                cap: cap.max(1),
                file: None,
                notify: None,
            })),
        }
    }

    pub fn set_file(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let f = OpenOptions::new().create(true).append(true).open(path)?;
        self.inner.lock().unwrap().file = Some(f);
        Ok(())
    }

    pub fn set_notify(&self, notify: Notify) {
        self.inner.lock().unwrap().notify = Some(notify);
    }

    pub fn push(&self, level: LogLevel, source: &str, text: impl Into<String>) {
        let mut text = text.into();
        if level == LogLevel::Error {
            text = crate::error::humanize(&text);
        }
        let notify;
        {
            let mut g = self.inner.lock().unwrap();
            let seq = g.next_seq;
            g.next_seq += 1;
            let time = SystemTime::now();
            if let Some(f) = g.file.as_mut() {
                let secs = time.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                let _ = writeln!(f, "{secs}\t{}\t{source}\t{text}", level.label());
            }
            if g.lines.len() == g.cap {
                g.lines.pop_front();
            }
            g.lines.push_back(LogLine { seq, time, level, source: source.to_string(), text });
            notify = g.notify.clone();
        }
        if let Some(n) = notify {
            n();
        }
    }

    pub fn status(&self, source: &str, text: impl Into<String>) {
        self.push(LogLevel::Status, source, text)
    }

    pub fn command(&self, source: &str, text: impl Into<String>) {
        self.push(LogLevel::Command, source, text)
    }

    pub fn response(&self, source: &str, text: impl Into<String>) {
        self.push(LogLevel::Response, source, text)
    }

    pub fn error(&self, source: &str, text: impl Into<String>) {
        self.push(LogLevel::Error, source, text)
    }

    pub fn transfer(&self, source: &str, text: impl Into<String>) {
        self.push(LogLevel::Transfer, source, text)
    }

    pub fn since(&self, seq: u64) -> Vec<LogLine> {
        let g = self.inner.lock().unwrap();
        g.lines.iter().filter(|l| l.seq >= seq).cloned().collect()
    }

    pub fn next_seq(&self) -> u64 {
        self.inner.lock().unwrap().next_seq
    }

    pub fn clear(&self) {
        self.inner.lock().unwrap().lines.clear();
    }
}
