use std::time::{SystemTime, UNIX_EPOCH};

pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["kB", "MB", "GB", "TB", "PB", "EB"];
    if n < 1000 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1000.0;
    let mut unit = 0;
    while v >= 999.5 && unit + 1 < UNITS.len() {
        v /= 1000.0;
        unit += 1;
    }
    if v >= 100.0 {
        format!("{v:.0} {}", UNITS[unit])
    } else if v >= 10.0 {
        format!("{v:.1} {}", UNITS[unit])
    } else {
        format!("{v:.2} {}", UNITS[unit])
    }
}

pub fn speed(bps: f64) -> String {
    if !bps.is_finite() || bps <= 0.0 {
        return String::new();
    }
    format!("{}/s", human_bytes(bps as u64))
}

pub fn eta(secs: u64) -> String {
    let d = secs / 86_400;
    let h = (secs % 86_400) / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if d > 0 { format!("{d}d {h:02}:{m:02}:{s:02}") } else { format!("{h:02}:{m:02}:{s:02}") }
}

pub fn percent(done: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (done as f64 / total as f64).clamp(0.0, 1.0) as f32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

pub fn civil_from_unix(secs: i64) -> Civil {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    Civil {
        year,
        month: m,
        day: d,
        hour: (rem / 3600) as u32,
        minute: ((rem % 3600) / 60) as u32,
        second: (rem % 60) as u32,
    }
}

#[cfg(unix)]
pub fn local_offset(secs: i64) -> i64 {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    if r.is_null() { 0 } else { tm.tm_gmtoff as i64 }
}

#[cfg(windows)]
pub fn local_offset(secs: i64) -> i64 {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    };
    const EPOCH_DIFF: i64 = 11_644_473_600;
    let ticks = (secs + EPOCH_DIFF).max(0) as u64 * 10_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    unsafe {
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0 {
            return 0;
        }
        let mut local: SYSTEMTIME = std::mem::zeroed();
        if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 {
            return 0;
        }
        let mut lft: FILETIME = std::mem::zeroed();
        if SystemTimeToFileTime(&local, &mut lft) == 0 {
            return 0;
        }
        let lticks = ((lft.dwHighDateTime as u64) << 32) | lft.dwLowDateTime as u64;
        (lticks / 10_000_000) as i64 - EPOCH_DIFF - secs
    }
}

#[cfg(not(any(unix, windows)))]
pub fn local_offset(_secs: i64) -> i64 {
    0
}

pub fn datetime_with_offset(secs: i64, offset: i64) -> String {
    let c = civil_from_unix(secs + offset);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", c.year, c.month, c.day, c.hour, c.minute)
}

pub fn local_datetime(secs: Option<i64>) -> String {
    match secs {
        Some(s) => datetime_with_offset(s, local_offset(s)),
        None => String::new(),
    }
}

pub fn local_datetime_seconds(secs: Option<i64>) -> String {
    match secs {
        Some(s) => {
            let c = civil_from_unix(s + local_offset(s));
            format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", c.year, c.month, c.day, c.hour, c.minute, c.second)
        }
        None => String::new(),
    }
}

pub fn clock(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let c = civil_from_unix(secs + local_offset(secs));
    format!("{:02}:{:02}:{:02}", c.hour, c.minute, c.second)
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

pub fn queue_summary(files: usize, dirs: usize, bytes: u64) -> String {
    let mut parts = Vec::new();
    if files > 0 {
        parts.push(plural(files, "file", "files"));
    }
    if dirs > 0 {
        parts.push(plural(dirs, "folder", "folders"));
    }
    if parts.is_empty() {
        return "empty".to_string();
    }
    let what = parts.join(" and ");
    if bytes > 0 { format!("{what} ({})", human_bytes(bytes)) } else { what }
}

pub fn listing_summary(files: usize, dirs: usize, bytes: u64, selected: bool) -> String {
    let mut parts = Vec::new();
    if files > 0 || dirs == 0 {
        parts.push(plural(files, "file", "files"));
    }
    if dirs > 0 {
        parts.push(plural(dirs, "directory", "directories"));
    }
    let what = parts.join(" and ");
    let prefix = if selected { "Selected " } else { "" };
    if files > 0 {
        format!("{prefix}{what}. Total size: {} bytes", thousands(bytes))
    } else {
        format!("{prefix}{what}.")
    }
}

pub fn mode_octal(mode: u32) -> String {
    format!("{:03o}", mode & 0o7777)
}

pub fn parse_octal(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() || s.len() > 4 {
        return None;
    }
    u32::from_str_radix(s, 8).ok().filter(|m| *m <= 0o7777)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.54 kB");
        assert_eq!(human_bytes(268_435_456), "268 MB");
        assert_eq!(human_bytes(10 * 1024 * 1024), "10.5 MB");
        assert_eq!(human_bytes(999_999), "1.00 MB");
        assert_eq!(human_bytes(500 * 1024 * 1024 * 1024), "537 GB");
        assert_eq!(speed(0.0), "");
        assert_eq!(speed(2048.0), "2.05 kB/s");
        assert_eq!(speed(76_200_000.0), "76.2 MB/s");
        assert_eq!(eta(83), "00:01:23");
        assert_eq!(eta(90_061), "1d 01:01:01");
        assert_eq!(percent(1, 4), 0.25);
        assert_eq!(percent(5, 0), 0.0);
    }

    #[test]
    fn dates() {
        assert_eq!(civil_from_unix(0), Civil { year: 1970, month: 1, day: 1, hour: 0, minute: 0, second: 0 });
        assert_eq!(datetime_with_offset(1_798_000_000, 0), "2026-12-23 04:26");
        assert_eq!(datetime_with_offset(951_782_400, 0), "2000-02-29 00:00");
        assert_eq!(datetime_with_offset(-86_400, 3600), "1969-12-31 01:00");
        assert_eq!(datetime_with_offset(1_798_000_000, -5 * 3600), "2026-12-22 23:26");
    }

    #[test]
    fn summaries() {
        assert_eq!(queue_summary(0, 0, 0), "empty");
        assert_eq!(queue_summary(0, 1, 0), "1 folder");
        assert_eq!(queue_summary(3, 1, 2048), "3 files and 1 folder (2.05 kB)");
        assert_eq!(listing_summary(3, 2, 12345, false), "3 files and 2 directories. Total size: 12,345 bytes");
        assert_eq!(listing_summary(1, 0, 5, true), "Selected 1 file. Total size: 5 bytes");
        assert_eq!(listing_summary(0, 1, 0, false), "1 directory.");
        assert_eq!(listing_summary(0, 0, 0, false), "0 files.");
    }

    #[test]
    fn octal() {
        assert_eq!(mode_octal(0o755), "755");
        assert_eq!(mode_octal(0o4755), "4755");
        assert_eq!(parse_octal("644"), Some(0o644));
        assert_eq!(parse_octal("0644"), Some(0o644));
        assert_eq!(parse_octal("8"), None);
        assert_eq!(parse_octal(""), None);
        assert_eq!(parse_octal("77777"), None);
    }
}
