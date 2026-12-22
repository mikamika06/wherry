pub const SEGMENT_SLASH: char = '\u{2215}';

pub fn normalize(path: &str) -> String {
    path.split('/').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/")
}

pub fn segment(name: &str) -> String {
    name.trim().replace('/', &SEGMENT_SLASH.to_string())
}

pub fn join(parent: &str, name: &str) -> String {
    let name = segment(name);
    if parent.is_empty() {
        name
    } else if name.is_empty() {
        parent.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

pub fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[..i],
        None => "",
    }
}

pub fn name(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[i + 1..],
        None => path,
    }
}

pub fn is_within(path: &str, ancestor: &str) -> bool {
    if ancestor.is_empty() {
        return true;
    }
    path == ancestor
        || (path.len() > ancestor.len() && path.starts_with(ancestor) && path.as_bytes()[ancestor.len()] == b'/')
}

pub fn reparent(path: &str, from: &str, to: &str) -> Option<String> {
    if !is_within(path, from) || from.is_empty() {
        return None;
    }
    let rest = &path[from.len()..];
    let rest = rest.trim_start_matches('/');
    Some(if to.is_empty() {
        rest.to_string()
    } else if rest.is_empty() {
        to.to_string()
    } else {
        format!("{to}/{rest}")
    })
}

pub fn ancestors(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for part in path.split('/').filter(|s| !s.is_empty()) {
        if !cur.is_empty() {
            cur.push('/');
        }
        cur.push_str(part);
        out.push(cur.clone());
    }
    out
}
