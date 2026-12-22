use wherry_core::{Entry, EntryKind};

use crate::time;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub entry: Entry,
    pub resolve: bool,
}

pub fn parse_mlsx(line: &str) -> Option<Listed> {
    let line = line.trim_end_matches(['\r', '\n']);
    let line = line.strip_prefix(' ').unwrap_or(line);
    let i = line.find(' ')?;
    let (facts, name) = (&line[..i], &line[i + 1..]);
    if name.is_empty() {
        return None;
    }
    let mut kind = None;
    let mut is_link = false;
    let mut target = None;
    let mut size = 0u64;
    let mut modified = None;
    let mut mode = None;
    let (mut owner, mut group, mut uid, mut gid) = (None, None, None, None);
    for fact in facts.split(';').filter(|f| !f.is_empty()) {
        let Some(eq) = fact.find('=') else { continue };
        let (k, v) = (&fact[..eq], &fact[eq + 1..]);
        match k.to_ascii_lowercase().as_str() {
            "type" => {
                let lv = v.to_ascii_lowercase();
                match lv.as_str() {
                    "file" => kind = Some(EntryKind::File),
                    "dir" => kind = Some(EntryKind::Dir),
                    "cdir" | "pdir" => return None,
                    _ if lv.starts_with("os.unix=slink") || lv.starts_with("os.unix=symlink") => {
                        is_link = true;
                        target = v.find(':').map(|c| v[c + 1..].to_string()).filter(|t| !t.is_empty());
                    }
                    _ => kind = Some(EntryKind::Other),
                }
            }
            "size" | "sizd" => size = v.parse().unwrap_or(0),
            "modify" => modified = time::parse_compact(v),
            "unix.mode" => {
                let digits = v.strip_prefix("0o").or_else(|| v.strip_prefix("0O")).unwrap_or(v);
                mode = u32::from_str_radix(digits, 8).ok().map(|m| m & 0o7777);
            }
            "unix.owner" => owner = Some(v.to_string()),
            "unix.group" => group = Some(v.to_string()),
            "unix.uid" => uid = Some(v.to_string()),
            "unix.gid" => gid = Some(v.to_string()),
            _ => {}
        }
    }
    let name = if name.len() > 1 && name.contains('/') {
        name.trim_end_matches('/').rsplit('/').next().unwrap_or(name)
    } else {
        name
    };
    let resolve = is_link || kind.is_none();
    let kind = kind.unwrap_or(EntryKind::File);
    let entry = Entry {
        name: name.to_string(),
        kind,
        is_link,
        link_target: target,
        size: if kind == EntryKind::Dir { 0 } else { size },
        modified,
        mode,
        owner: owner.or(uid),
        group: group.or(gid),
    };
    Some(Listed { entry, resolve })
}

pub fn parse_list_line(line: &str, now: i64) -> Option<Listed> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() {
        return None;
    }
    parse_unix(line, now).or_else(|| parse_dos(line))
}

fn tokens(line: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        if c == ' ' || c == '\t' {
            if let Some(s) = start.take() {
                out.push((s, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push((s, line.len()));
    }
    out
}

fn parse_perms(s: &str) -> Option<(char, u32)> {
    let b = s.as_bytes();
    if b.len() < 10 || !b"-dlbcpsD".contains(&b[0]) {
        return None;
    }
    let allowed: [&[u8]; 9] = [b"r-", b"w-", b"xsS-", b"r-", b"w-", b"xsSlL-", b"r-", b"w-", b"xtT-"];
    let mut mode = 0u32;
    for (i, ok) in allowed.iter().enumerate() {
        let c = b[i + 1];
        if !ok.contains(&c) {
            return None;
        }
        let shift = 6 - 3 * (i as u32 / 3);
        mode |= match (i % 3, c) {
            (0, b'r') => 4 << shift,
            (1, b'w') => 2 << shift,
            (2, b'x') => 1 << shift,
            (2, b's') => (1 << shift) | if i == 2 { 0o4000 } else { 0o2000 },
            (2, b'S') => {
                if i == 2 {
                    0o4000
                } else {
                    0o2000
                }
            }
            (2, b'l') | (2, b'L') => 0o2000,
            (2, b't') => 1 | 0o1000,
            (2, b'T') => 0o1000,
            _ => 0,
        };
    }
    Some((b[0] as char, mode))
}

fn month(s: &str) -> Option<u32> {
    if s.len() != 3 {
        return None;
    }
    let names = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let l = s.to_ascii_lowercase();
    names.iter().position(|n| *n == l).map(|i| i as u32 + 1)
}

fn day(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 2 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|d| (1..=31).contains(d))
}

fn clock(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = s.split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let sec: u32 = match parts.next() {
        Some(p) => p.split('.').next()?.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() || h > 23 || m > 59 || sec > 60 {
        return None;
    }
    Some((h, m, sec))
}

fn year4(s: &str) -> Option<i64> {
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None }
}

fn iso_date(s: &str) -> Option<(i64, u32, u32)> {
    let mut parts = s.split('-');
    let y = year4(parts.next()?)?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((y, m, d))
}

fn zone(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 5 || (b[0] != b'+' && b[0] != b'-') || !b[1..].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let h: i64 = s[1..3].parse().ok()?;
    let m: i64 = s[3..5].parse().ok()?;
    let off = h * 3600 + m * 60;
    Some(if b[0] == b'-' { -off } else { off })
}

fn infer_year(mo: u32, d: u32, h: u32, mi: u32, now: i64) -> Option<i64> {
    let cy = time::year_of(now);
    for y in (cy - 4..=cy).rev() {
        if let Some(t) = time::timestamp(y, mo, d, h, mi, 0)
            && t <= now + 2 * 86_400
        {
            return Some(t);
        }
    }
    None
}

fn date_value(mo: u32, d: u32, tail: &str, now: i64) -> Option<Option<i64>> {
    if tail.contains(':') {
        let (h, mi, _) = clock(tail)?;
        Some(infer_year(mo, d, h, mi, now))
    } else {
        let y = year4(tail)?;
        Some(time::timestamp(y, mo, d, 0, 0, 0))
    }
}

fn match_date<'a>(t: &dyn Fn(usize) -> Option<&'a str>, i: usize, now: i64) -> Option<(Option<i64>, usize)> {
    if let (Some(mo), Some(d), Some(tail)) = (t(i).and_then(month), t(i + 1).and_then(day), t(i + 2))
        && let Some(v) = date_value(mo, d, tail, now)
    {
        return Some((v, i + 2));
    }
    if let (Some(d), Some(mo), Some(tail)) = (t(i).and_then(day), t(i + 1).and_then(month), t(i + 2))
        && let Some(v) = date_value(mo, d, tail, now)
    {
        return Some((v, i + 2));
    }
    if let (Some((y, mo, d)), Some((h, mi, s))) = (t(i).and_then(iso_date), t(i + 1).and_then(clock)) {
        let base = time::timestamp(y, mo, d, h, mi, s);
        return match t(i + 2).and_then(zone) {
            Some(off) => Some((base.map(|b| b - off), i + 2)),
            None => Some((base, i + 1)),
        };
    }
    None
}

fn parse_unix(line: &str, now: i64) -> Option<Listed> {
    let toks = tokens(line);
    if toks.len() < 5 {
        return None;
    }
    let t = |i: usize| toks.get(i).map(|&(a, b)| &line[a..b]);
    let (type_char, mode) = parse_perms(t(0)?)?;
    for i in 2..toks.len() {
        let Some((modified, last)) = match_date(&t, i, now) else { continue };
        let Some(size) = t(i - 1).and_then(|s| s.parse::<u64>().ok()) else { continue };
        let rest = &line[toks[last].1..];
        let name = rest.strip_prefix([' ', '\t']).unwrap_or(rest);
        if name.is_empty() {
            return None;
        }
        let mut mid: Vec<&str> = toks[1..i - 1].iter().map(|&(a, b)| &line[a..b]).collect();
        if mid.last().is_some_and(|s| s.ends_with(',')) {
            mid.pop();
        }
        let numeric = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        let (owner, group) = match mid.as_slice() {
            [] => (None, None),
            [a] if numeric(a) => (None, None),
            [a] => (Some(*a), None),
            [a, b] if numeric(a) => (Some(*b), None),
            [a, b] => (Some(*a), Some(*b)),
            [_, b, c, ..] => (Some(*b), Some(*c)),
        };
        let (name, target) = match (type_char, name.find(" -> ")) {
            ('l', Some(p)) => (&name[..p], Some(name[p + 4..].to_string())),
            _ => (name, None),
        };
        if name == "." || name == ".." {
            return None;
        }
        let (kind, resolve) = match type_char {
            'd' | 'D' => (EntryKind::Dir, false),
            '-' => (EntryKind::File, false),
            'l' => (EntryKind::File, true),
            _ => (EntryKind::Other, false),
        };
        let entry = Entry {
            name: name.to_string(),
            kind,
            is_link: type_char == 'l',
            link_target: target,
            size: if kind == EntryKind::Dir { 0 } else { size },
            modified,
            mode: Some(mode),
            owner: owner.map(str::to_string),
            group: group.map(str::to_string),
        };
        return Some(Listed { entry, resolve });
    }
    None
}

fn dos_date(s: &str) -> Option<(i64, u32, u32)> {
    let parts: Vec<&str> = s.split(['-', '/']).collect();
    if parts.len() != 3 || !parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    if parts[0].len() == 4 {
        return Some((parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?));
    }
    let y: i64 = parts[2].parse().ok()?;
    let y = match parts[2].len() {
        2 if y < 70 => 2000 + y,
        2 => 1900 + y,
        4 => y,
        _ => return None,
    };
    Some((y, parts[0].parse().ok()?, parts[1].parse().ok()?))
}

fn split_ampm(s: &str) -> (&str, Option<bool>) {
    let up = s.to_ascii_uppercase();
    if up.ends_with("AM") {
        (&s[..s.len() - 2], Some(false))
    } else if up.ends_with("PM") {
        (&s[..s.len() - 2], Some(true))
    } else {
        (s, None)
    }
}

fn parse_dos(line: &str) -> Option<Listed> {
    let toks = tokens(line);
    if toks.len() < 4 {
        return None;
    }
    let t = |i: usize| toks.get(i).map(|&(a, b)| &line[a..b]);
    let (y, mo, d) = dos_date(t(0)?)?;
    let (clock_text, mut pm) = split_ampm(t(1)?);
    let (mut h, mi, _) = clock(clock_text)?;
    let mut next = 2;
    if pm.is_none() {
        match t(2).map(str::to_ascii_uppercase).as_deref() {
            Some("AM") => {
                pm = Some(false);
                next = 3;
            }
            Some("PM") => {
                pm = Some(true);
                next = 3;
            }
            _ => {}
        }
    }
    match pm {
        Some(true) if h < 12 => h += 12,
        Some(false) if h == 12 => h = 0,
        _ => {}
    }
    let kind_tok = t(next)?;
    let (kind, is_link, size) = if kind_tok.eq_ignore_ascii_case("<DIR>") {
        (EntryKind::Dir, false, 0)
    } else if kind_tok.eq_ignore_ascii_case("<JUNCTION>") || kind_tok.eq_ignore_ascii_case("<SYMLINKD>") {
        (EntryKind::Dir, true, 0)
    } else {
        (EntryKind::File, false, kind_tok.replace(',', "").parse::<u64>().ok()?)
    };
    let name = line[toks[next].1..].trim_start_matches([' ', '\t']);
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    let (name, target) = match (is_link, name.find(" [")) {
        (true, Some(p)) if name.ends_with(']') => (&name[..p], Some(name[p + 2..name.len() - 1].to_string())),
        _ => (name, None),
    };
    let entry = Entry {
        name: name.to_string(),
        kind,
        is_link,
        link_target: target,
        size,
        modified: time::timestamp(y, mo, d, h, mi, 0),
        mode: None,
        owner: None,
        group: None,
    };
    Some(Listed { entry, resolve: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(y: i64, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        time::timestamp(y, mo, d, h, mi, 0).unwrap()
    }

    fn now() -> i64 {
        ts(2026, 12, 22, 12, 0)
    }

    fn unix(line: &str) -> Listed {
        parse_list_line(line, now()).unwrap_or_else(|| panic!("no parse: {line}"))
    }

    #[test]
    fn unix_basic() {
        let l = unix("-rw-r--r--   1 owner   group     123456 Dec 22 11:05 file name.txt");
        assert_eq!(l.entry.name, "file name.txt");
        assert_eq!(l.entry.kind, EntryKind::File);
        assert_eq!(l.entry.size, 123_456);
        assert_eq!(l.entry.mode, Some(0o644));
        assert_eq!(l.entry.owner.as_deref(), Some("owner"));
        assert_eq!(l.entry.group.as_deref(), Some("group"));
        assert_eq!(l.entry.modified, Some(ts(2026, 12, 22, 11, 5)));
        assert!(!l.resolve);
        let l = unix("drwxr-xr-x  2 1000 1000 4096 Jan  1  2020 docs");
        assert_eq!(l.entry.kind, EntryKind::Dir);
        assert_eq!(l.entry.size, 0);
        assert_eq!(l.entry.modified, Some(ts(2020, 1, 1, 0, 0)));
        assert_eq!(l.entry.owner.as_deref(), Some("1000"));
        let l = unix("-rw-r--r-- 1 ftp 77 Mar 3 2019   two  leading spaces kept");
        assert_eq!(l.entry.name, "  two  leading spaces kept");
        assert_eq!(l.entry.owner.as_deref(), Some("ftp"));
        assert_eq!(l.entry.group, None);
        let l = unix("-rw-r--r-- owner group 5 Mar 3 2019 nolinks");
        assert_eq!(l.entry.owner.as_deref(), Some("owner"));
        assert_eq!(l.entry.size, 5);
        let l = unix("-rw-r--r--   1 ftp ftp 10 Dec 22 11:05 пример файл.txt");
        assert_eq!(l.entry.name, "пример файл.txt");
    }

    #[test]
    fn unix_special_bits_and_types() {
        let l = unix("drwxrwxrwt+  9 root root 4096 Dec 22 11:05 tmp");
        assert_eq!(l.entry.mode, Some(0o1777));
        let l = unix("-rwsr-sr-x  1 root root 100 Dec 22 11:05 su");
        assert_eq!(l.entry.mode, Some(0o6755));
        let l = unix("-rwSr-Sr-T  1 root root 100 Dec 22 11:05 odd");
        assert_eq!(l.entry.mode, Some(0o7644));
        let l = unix("crw-rw-rw-   1 root     root       1,   3 Dec 22 11:05 null");
        assert_eq!(l.entry.kind, EntryKind::Other);
        assert_eq!(l.entry.name, "null");
        assert_eq!(l.entry.size, 3);
        assert_eq!(l.entry.group.as_deref(), Some("root"));
        assert!(parse_list_line("total 123", now()).is_none());
        assert!(parse_list_line("drwxr-xr-x 2 a b 4096 Dec 22 11:05 .", now()).is_none());
        assert!(parse_list_line("drwxr-xr-x 2 a b 4096 Dec 22 11:05 ..", now()).is_none());
        assert!(parse_list_line("garbage line here that is long", now()).is_none());
        assert!(parse_list_line("", now()).is_none());
    }

    #[test]
    fn unix_symlinks() {
        let l = unix("lrwxrwxrwx   1 owner group 11 Dec 22 11:05 link name -> target dir/x y");
        assert_eq!(l.entry.name, "link name");
        assert_eq!(l.entry.link_target.as_deref(), Some("target dir/x y"));
        assert!(l.entry.is_link);
        assert!(l.resolve);
        let l = unix("-rw-r--r-- 1 a b 3 Dec 22 11:05 not -> a link");
        assert_eq!(l.entry.name, "not -> a link");
        assert!(!l.entry.is_link);
    }

    #[test]
    fn odd_dates() {
        let l = unix("-rw-r--r-- 1 a b 1 Dec 31 23:59 last-year");
        assert_eq!(l.entry.modified, Some(ts(2025, 12, 31, 23, 59)));
        let l = unix("-rw-r--r-- 1 a b 1 Dec 23 10:00 tomorrow-skew");
        assert_eq!(l.entry.modified, Some(ts(2026, 12, 23, 10, 0)));
        let l = parse_list_line("-rw-r--r-- 1 a b 1 Feb 29 10:00 leap", ts(2025, 3, 10, 0, 0)).unwrap();
        assert_eq!(l.entry.modified, Some(ts(2024, 2, 29, 10, 0)));
        let l = parse_list_line("-rw-r--r-- 1 a b 1 Jan  2 10:00 newyear", ts(2027, 1, 1, 0, 0)).unwrap();
        assert_eq!(l.entry.modified, Some(ts(2027, 1, 2, 10, 0)));
        let l = unix("-rw-r--r-- 1 a b 1 Feb 30  2020 impossible");
        assert_eq!(l.entry.name, "impossible");
        assert_eq!(l.entry.modified, None);
        let l = unix("-rw-r--r-- 1 a b 42 2021-03-04 05:06 iso name");
        assert_eq!(l.entry.name, "iso name");
        assert_eq!(l.entry.modified, Some(ts(2021, 3, 4, 5, 6)));
        let l = unix("-rw-r--r-- 1 a b 42 2021-03-04 05:06:07.123456789 +0200 full");
        assert_eq!(l.entry.name, "full");
        assert_eq!(l.entry.modified, Some(ts(2021, 3, 4, 3, 6) + 7));
        let l = unix("-rw-r--r-- 1 a b 42 4 Mar 2021 dayfirst");
        assert_eq!(l.entry.modified, Some(ts(2021, 3, 4, 0, 0)));
        assert_eq!(l.entry.name, "dayfirst");
        let l = unix("-rw-r--r-- 1 dec 22 42 Mar 3 2021 tricky owner");
        assert_eq!(l.entry.name, "tricky owner");
        assert_eq!(l.entry.size, 42);
    }

    #[test]
    fn dos() {
        let l = unix("12-22-20  11:05AM       <DIR>          My Dir");
        assert_eq!(l.entry.kind, EntryKind::Dir);
        assert_eq!(l.entry.name, "My Dir");
        assert_eq!(l.entry.modified, Some(ts(2020, 12, 22, 11, 5)));
        let l = unix("01-01-2020  01:05PM            123456 file name.txt");
        assert_eq!(l.entry.kind, EntryKind::File);
        assert_eq!(l.entry.size, 123_456);
        assert_eq!(l.entry.modified, Some(ts(2020, 1, 1, 13, 5)));
        let l = unix("04-05-99  12:00AM  1,234 midnight.bin");
        assert_eq!(l.entry.size, 1234);
        assert_eq!(l.entry.modified, Some(ts(1999, 4, 5, 0, 0)));
        let l = unix("2021-03-04  17:30    <DIR>    iso dir");
        assert_eq!(l.entry.modified, Some(ts(2021, 3, 4, 17, 30)));
        let l = unix("03/04/2021 05:30 PM 10 spaced ampm.txt");
        assert_eq!(l.entry.name, "spaced ampm.txt");
        assert_eq!(l.entry.modified, Some(ts(2021, 3, 4, 17, 30)));
        let l = unix("03-04-21  12:30PM  <JUNCTION>  Docs [C:\\Users\\x\\Documents]");
        assert!(l.entry.is_link);
        assert_eq!(l.entry.name, "Docs");
        assert_eq!(l.entry.link_target.as_deref(), Some("C:\\Users\\x\\Documents"));
    }

    #[test]
    fn mlsd_facts() {
        let l =
            parse_mlsx("type=file;size=1234;modify=20201010101010;UNIX.mode=0644;perm=adfrw; my file;x.txt").unwrap();
        assert_eq!(l.entry.name, "my file;x.txt");
        assert_eq!(l.entry.kind, EntryKind::File);
        assert_eq!(l.entry.size, 1234);
        assert_eq!(l.entry.modified, Some(ts(2020, 10, 10, 10, 10) + 10));
        assert_eq!(l.entry.mode, Some(0o644));
        assert!(!l.resolve);
        let l = parse_mlsx("Type=dir;Sizd=4096;Modify=20201010101010.123;unix.uid=1000;unix.gid=100; docs").unwrap();
        assert_eq!(l.entry.kind, EntryKind::Dir);
        assert_eq!(l.entry.size, 0);
        assert_eq!(l.entry.owner.as_deref(), Some("1000"));
        assert_eq!(l.entry.group.as_deref(), Some("100"));
        assert!(parse_mlsx("type=cdir;modify=20201010101010; .").is_none());
        assert!(parse_mlsx("type=pdir;modify=20201010101010; ..").is_none());
        let l = parse_mlsx("type=OS.unix=slink:/real/target;size=10; link").unwrap();
        assert!(l.entry.is_link && l.resolve);
        assert_eq!(l.entry.link_target.as_deref(), Some("/real/target"));
        let l = parse_mlsx("type=OS.unix=symlink;UNIX.owner=bob;UNIX.group=staff; l2").unwrap();
        assert!(l.resolve);
        assert_eq!(l.entry.owner.as_deref(), Some("bob"));
        let l = parse_mlsx(" type=file;size=5; /dir/sub/name with space").unwrap();
        assert_eq!(l.entry.name, "name with space");
        let l = parse_mlsx("size=5; nofacttype").unwrap();
        assert!(l.resolve);
        let l = parse_mlsx("type=OS.unix=chr-1/3; null").unwrap();
        assert_eq!(l.entry.kind, EntryKind::Other);
        assert_eq!(parse_mlsx("type=file;unix.mode=0o600; p").unwrap().entry.mode, Some(0o600));
        assert_eq!(parse_mlsx("type=file;unix.mode=755; p").unwrap().entry.mode, Some(0o755));
        assert_eq!(parse_mlsx("type=file;unix.mode=x; p").unwrap().entry.mode, None);
        let l = parse_mlsx("type=file;modify=bogus; файл").unwrap();
        assert_eq!(l.entry.modified, None);
        assert_eq!(l.entry.name, "файл");
        assert!(parse_mlsx("type=file;size=1;").is_none());
        assert_eq!(parse_mlsx(" type=dir; /").unwrap().entry.name, "/");
    }
}
