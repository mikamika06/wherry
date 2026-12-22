#[cfg(target_os = "macos")]
use std::time::UNIX_EPOCH;
use std::time::{Duration, Instant, SystemTime};

pub const ENV: &str = "WHERRY_BENCH";

pub struct Bench {
    main_entered: Instant,
    main_entered_wall: SystemTime,
    process_start: Option<SystemTime>,
    frames: u32,
    done: bool,
}

impl Bench {
    pub fn from_env(main_entered: Instant, main_entered_wall: SystemTime) -> Option<Bench> {
        let on = std::env::var(ENV).map(|v| !v.is_empty() && v != "0").unwrap_or(false);
        on.then(|| Bench {
            main_entered,
            main_entered_wall,
            process_start: process_start_time(),
            frames: 0,
            done: false,
        })
    }

    pub fn frame(&mut self) -> bool {
        if self.done {
            return false;
        }
        self.frames += 1;
        if self.frames < 2 {
            return true;
        }
        self.done = true;
        let since_main = self.main_entered.elapsed();
        let before_main = self
            .process_start
            .map(|s| self.main_entered_wall.duration_since(s).unwrap_or(Duration::ZERO))
            .filter(|d| *d < Duration::from_secs(60));
        match before_main {
            Some(pre) => eprintln!(
                "WHERRY_BENCH first_frame_ms={} since=process_start main_entered_ms={}",
                (pre + since_main).as_millis(),
                pre.as_millis()
            ),
            None => eprintln!("WHERRY_BENCH first_frame_ms={} since=main", since_main.as_millis()),
        }
        false
    }
}

#[cfg(target_os = "linux")]
fn process_start_time() -> Option<SystemTime> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let after = stat.rsplit_once(')')?.1;
    let start_ticks: u64 = after.split_whitespace().nth(19)?.parse().ok()?;
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks <= 0 {
        return None;
    }
    let now = SystemTime::now();
    let uptime: f64 = std::fs::read_to_string("/proc/uptime").ok()?.split_whitespace().next()?.parse().ok()?;
    let age = uptime - start_ticks as f64 / ticks as f64;
    if !(0.0..86_400.0).contains(&age) {
        return None;
    }
    now.checked_sub(Duration::from_secs_f64(age))
}

#[cfg(target_os = "macos")]
fn process_start_time() -> Option<SystemTime> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(
            std::process::id() as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    if n != size {
        return None;
    }
    Some(UNIX_EPOCH + Duration::from_secs(info.pbi_start_tvsec) + Duration::from_micros(info.pbi_start_tvusec))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_start_time() -> Option<SystemTime> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_start_is_in_the_past() {
        if let Some(t) = process_start_time() {
            let age = SystemTime::now().duration_since(t).unwrap_or_default();
            assert!(age < Duration::from_secs(3600), "process age {age:?}");
        }
    }

    #[test]
    fn reports_once_on_second_frame() {
        let mut b = Bench {
            main_entered: Instant::now(),
            main_entered_wall: SystemTime::now(),
            process_start: None,
            frames: 0,
            done: false,
        };
        assert!(b.frame());
        assert!(!b.frame());
        assert!(!b.frame());
    }
}
