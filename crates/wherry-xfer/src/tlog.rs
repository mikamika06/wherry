use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::api::*;

#[derive(Default)]
pub(crate) struct TransferLog {
    file: Mutex<Option<(PathBuf, File)>>,
}

impl TransferLog {
    pub fn write(&self, path: &Path, lines: &[String]) -> std::io::Result<()> {
        let mut g = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_none_or(|(p, _)| p != path) {
            if let Some(dir) = path.parent()
                && !dir.as_os_str().is_empty()
            {
                std::fs::create_dir_all(dir)?;
            }
            let f = OpenOptions::new().create(true).append(true).open(path)?;
            *g = Some((path.to_path_buf(), f));
        }
        let (_, f) = g.as_mut().expect("transfer log");
        let mut buf = String::new();
        for l in lines {
            buf.push_str(l);
            buf.push('\n');
        }
        f.write_all(buf.as_bytes())
    }
}

fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

pub(crate) fn line(v: &JobView, secs: f64, moved: u64) -> String {
    let time = iso_time(v.finished.unwrap_or_else(SystemTime::now));
    let dir = match v.direction {
        Direction::Upload => "upload",
        Direction::Download => "download",
    };
    let result = match v.state {
        JobState::Done => "done".to_string(),
        JobState::Skipped => "skipped".to_string(),
        JobState::Cancelled => "cancelled".to_string(),
        JobState::Failed => format!("failed: {}", v.error.as_deref().unwrap_or("")),
        other => format!("{other:?}").to_lowercase(),
    };
    let ver = match v.verification {
        Verification::NotChecked => "none".to_string(),
        Verification::SizeOnly => "size".to_string(),
        Verification::Checksum(k) => k.label().to_string(),
    };
    let speed = if secs > 0.0 { moved as f64 / secs } else { 0.0 };
    format!(
        "{time}\t{dir}\t{}\t{}\t{}\t{moved}\t{secs:.3}\t{speed:.0}\t{}\t{ver}",
        clean(&v.site_name),
        clean(&v.remote),
        clean(&v.local.display().to_string()),
        clean(&result)
    )
}

pub(crate) fn iso_time(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, day) = civil(days);
    format!(
        "{y:04}-{m:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60,
        d.subsec_millis()
    )
}

fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

pub(crate) fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[u]) }
}
