use std::cmp::Ordering;
use std::collections::HashSet;
use std::hash::Hash;
use std::path::{Path, PathBuf};

use eframe::egui::{Pos2, Rect};
use wherry_core::{Entry, EntryKind, Site, path as rpath};
use wherry_xfer::{ConflictAction, Direction, TransferRequest};

use crate::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Local,
    Remote,
}

impl Side {
    pub fn other(self) -> Side {
        match self {
            Side::Local => Side::Remote,
            Side::Remote => Side::Local,
        }
    }
}

pub trait PathKey: Clone + Eq + Hash + Send + Sync + std::fmt::Debug + 'static {
    fn join_name(&self, name: &str) -> Self;
    fn parent_dir(&self) -> Option<Self>;
    fn display(&self) -> String;
    fn leaf(&self) -> String;
    fn root_of(&self) -> Self;
    fn parse(text: &str, base: &Self) -> Option<Self>;
    fn to_dir_ref(&self) -> DirRef;

    fn ancestors_inclusive(&self) -> Vec<Self> {
        let mut out = vec![self.clone()];
        let mut cur = self.clone();
        while let Some(p) = cur.parent_dir() {
            out.push(p.clone());
            cur = p;
        }
        out.reverse();
        out
    }
}

impl PathKey for String {
    fn join_name(&self, name: &str) -> Self {
        rpath::join(self, name)
    }

    fn parent_dir(&self) -> Option<Self> {
        rpath::parent(self)
    }

    fn display(&self) -> String {
        self.clone()
    }

    fn leaf(&self) -> String {
        if self == "/" { "/".to_string() } else { rpath::file_name(self).to_string() }
    }

    fn root_of(&self) -> Self {
        "/".to_string()
    }

    fn parse(text: &str, base: &Self) -> Option<Self> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        Some(if t.starts_with('/') { rpath::normalize(t) } else { rpath::join(base, t) })
    }

    fn to_dir_ref(&self) -> DirRef {
        DirRef::Remote(self.clone())
    }
}

impl PathKey for PathBuf {
    fn join_name(&self, name: &str) -> Self {
        self.join(name)
    }

    fn parent_dir(&self) -> Option<Self> {
        self.parent().map(Path::to_path_buf)
    }

    fn display(&self) -> String {
        Path::display(self).to_string()
    }

    fn leaf(&self) -> String {
        match self.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => Path::display(self).to_string(),
        }
    }

    fn root_of(&self) -> Self {
        self.ancestors().last().map(Path::to_path_buf).unwrap_or_else(|| self.clone())
    }

    fn parse(text: &str, base: &Self) -> Option<Self> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        let p = PathBuf::from(t);
        let p = if p.is_absolute() { p } else { base.join(p) };
        Some(normalize_local(&p))
    }

    fn to_dir_ref(&self) -> DirRef {
        DirRef::Local(self.clone())
    }
}

pub fn normalize_local(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if out.parent().is_some() {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() { p.to_path_buf() } else { out }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortColumn {
    Name,
    Size,
    Type,
    Modified,
    Permissions,
    Owner,
}

impl SortColumn {
    pub fn label(self) -> &'static str {
        match self {
            SortColumn::Name => "Filename",
            SortColumn::Size => "Filesize",
            SortColumn::Type => "Filetype",
            SortColumn::Modified => "Last modified",
            SortColumn::Permissions => "Permissions",
            SortColumn::Owner => "Owner/Group",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortSpec {
    pub column: SortColumn,
    pub ascending: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        SortSpec { column: SortColumn::Name, ascending: true }
    }
}

impl SortSpec {
    pub fn clicked(self, column: SortColumn) -> SortSpec {
        if self.column == column {
            SortSpec { column, ascending: !self.ascending }
        } else {
            SortSpec { column, ascending: true }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub entry: Entry,
    pub size_text: String,
    pub type_text: String,
    pub modified_text: String,
    pub perms_text: String,
    pub owner_text: String,
}

impl Row {
    pub fn new(entry: Entry) -> Row {
        let size_text = if entry.is_dir() { String::new() } else { fmt::thousands(entry.size) };
        let type_text = file_type(&entry);
        let modified_text = fmt::local_datetime(entry.modified);
        let perms_text = entry.mode_string();
        let owner_text = match (&entry.owner, &entry.group) {
            (Some(o), Some(g)) => format!("{o} {g}"),
            (Some(o), None) => o.clone(),
            (None, Some(g)) => g.clone(),
            (None, None) => String::new(),
        };
        Row { entry, size_text, type_text, modified_text, perms_text, owner_text }
    }

    pub fn is_dir(&self) -> bool {
        self.entry.is_dir()
    }
}

pub fn file_type(entry: &Entry) -> String {
    match entry.kind {
        EntryKind::Dir => "Directory".to_string(),
        EntryKind::Other => "Special".to_string(),
        EntryKind::File => match extension(&entry.name) {
            Some(ext) => format!("{} file", ext.to_ascii_uppercase()),
            None => "File".to_string(),
        },
    }
}

fn extension(name: &str) -> Option<&str> {
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 == name.len() {
        return None;
    }
    Some(&name[dot + 1..])
}

pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut left = a.chars().peekable();
    let mut right = b.chars().peekable();
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = left.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    left.next();
                }
                let mut nb = String::new();
                while let Some(c) = right.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    right.next();
                }
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let lx = x.to_lowercase().next().unwrap_or(x);
                let ly = y.to_lowercase().next().unwrap_or(y);
                if lx != ly {
                    return lx.cmp(&ly);
                }
                left.next();
                right.next();
            }
        }
    }
    a.cmp(b)
}

pub fn sort_rows(rows: &mut [Row], spec: SortSpec) {
    rows.sort_by(|a, b| {
        let dirs = b.is_dir().cmp(&a.is_dir());
        if dirs != Ordering::Equal {
            return dirs;
        }
        let by_name = natural_cmp(&a.entry.name, &b.entry.name);
        let primary = match spec.column {
            SortColumn::Name => by_name,
            SortColumn::Size => a.entry.size.cmp(&b.entry.size),
            SortColumn::Type => a.type_text.to_lowercase().cmp(&b.type_text.to_lowercase()),
            SortColumn::Modified => a.entry.modified.cmp(&b.entry.modified),
            SortColumn::Permissions => a.perms_text.cmp(&b.perms_text),
            SortColumn::Owner => a.owner_text.cmp(&b.owner_text),
        };
        let primary = if spec.ascending { primary } else { primary.reverse() };
        primary.then(by_name)
    });
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
}

#[derive(Clone, Debug)]
pub struct Selection<K: Clone + Eq + Hash> {
    selected: HashSet<K>,
    anchor: Option<K>,
    cursor: Option<K>,
}

impl<K: Clone + Eq + Hash> Default for Selection<K> {
    fn default() -> Self {
        Selection { selected: HashSet::new(), anchor: None, cursor: None }
    }
}

impl<K: Clone + Eq + Hash> Selection<K> {
    pub fn is_selected(&self, k: &K) -> bool {
        self.selected.contains(k)
    }

    pub fn len(&self) -> usize {
        self.selected.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    pub fn cursor(&self) -> Option<&K> {
        self.cursor.as_ref()
    }

    pub fn clear(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
    }

    fn index_of(order: &[K], k: &Option<K>) -> Option<usize> {
        let k = k.as_ref()?;
        order.iter().position(|x| x == k)
    }

    pub fn cursor_index(&self, order: &[K]) -> Option<usize> {
        Self::index_of(order, &self.cursor)
    }

    pub fn select_only(&mut self, order: &[K], idx: usize) {
        let Some(k) = order.get(idx) else { return };
        self.selected.clear();
        self.selected.insert(k.clone());
        self.anchor = Some(k.clone());
        self.cursor = Some(k.clone());
    }

    pub fn click(&mut self, order: &[K], idx: usize, mods: Mods) {
        let Some(k) = order.get(idx).cloned() else { return };
        if mods.shift {
            let anchor = Self::index_of(order, &self.anchor).unwrap_or(idx);
            let (lo, hi) = if anchor <= idx { (anchor, idx) } else { (idx, anchor) };
            if !mods.ctrl {
                self.selected.clear();
            }
            for item in &order[lo..=hi] {
                self.selected.insert(item.clone());
            }
            if self.anchor.is_none() {
                self.anchor = Some(k.clone());
            }
            self.cursor = Some(k);
        } else if mods.ctrl {
            if !self.selected.remove(&k) {
                self.selected.insert(k.clone());
            }
            self.anchor = Some(k.clone());
            self.cursor = Some(k);
        } else {
            self.select_only(order, idx);
        }
    }

    pub fn press(&mut self, order: &[K], idx: usize) {
        if let Some(k) = order.get(idx) {
            if !self.selected.contains(k) {
                self.select_only(order, idx);
            } else {
                self.cursor = Some(k.clone());
            }
        }
    }

    pub fn move_cursor(&mut self, order: &[K], delta: isize, shift: bool) -> Option<usize> {
        if order.is_empty() {
            return None;
        }
        let next = match self.cursor_index(order) {
            None => 0,
            Some(i) => (i as isize + delta).clamp(0, order.len() as isize - 1) as usize,
        };
        self.jump(order, next, shift)
    }

    pub fn jump(&mut self, order: &[K], index: usize, shift: bool) -> Option<usize> {
        if order.is_empty() {
            return None;
        }
        let i = index.min(order.len() - 1);
        self.click(order, i, Mods { ctrl: false, shift });
        Some(i)
    }

    pub fn select_all(&mut self, order: &[K]) {
        self.selected = order.iter().cloned().collect();
        if self.cursor.is_none() {
            self.cursor = order.first().cloned();
        }
        if self.anchor.is_none() {
            self.anchor = order.first().cloned();
        }
    }

    pub fn retain_present(&mut self, order: &[K]) {
        let present: HashSet<&K> = order.iter().collect();
        self.selected.retain(|k| present.contains(k));
        if self.anchor.as_ref().is_some_and(|k| !present.contains(k)) {
            self.anchor = None;
        }
        if self.cursor.as_ref().is_some_and(|k| !present.contains(k)) {
            self.cursor = None;
        }
    }

    pub fn selected_in_order(&self, order: &[K]) -> Vec<K> {
        order.iter().filter(|k| self.selected.contains(*k)).cloned().collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirRef {
    Local(PathBuf),
    Remote(String),
}

impl DirRef {
    pub fn side(&self) -> Side {
        match self {
            DirRef::Local(_) => Side::Local,
            DirRef::Remote(_) => Side::Remote,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ZoneKind {
    Pane,
    Tree,
    Row,
}

#[derive(Clone, Debug)]
pub struct DropZone {
    pub rect: Rect,
    pub kind: ZoneKind,
    pub dir: DirRef,
}

pub fn resolve_drop(zones: &[DropZone], pos: Pos2, from: Option<Side>) -> Option<usize> {
    let wanted = match from {
        Some(side) => side.other(),
        None => Side::Remote,
    };
    let mut best: Option<usize> = None;
    for (i, z) in zones.iter().enumerate() {
        if z.dir.side() != wanted || !z.rect.contains(pos) {
            continue;
        }
        match best {
            Some(b) if zones[b].kind > z.kind => {}
            _ => best = Some(i),
        }
    }
    best
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XferItem {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<i64>,
}

impl XferItem {
    pub fn from_entry(e: &Entry) -> XferItem {
        XferItem { name: e.name.clone(), is_dir: e.is_dir(), size: e.size, modified: e.modified }
    }
}

pub fn build_requests(
    site: &Site,
    direction: Direction,
    local_dir: &Path,
    remote_dir: &str,
    items: &[XferItem],
    conflict: Option<ConflictAction>,
) -> Vec<TransferRequest> {
    items
        .iter()
        .filter(|i| i.name != ".." && i.name != "." && !i.name.is_empty())
        .map(|i| TransferRequest {
            site: site.clone(),
            direction,
            local: local_dir.join(&i.name),
            remote: rpath::join(remote_dir, &i.name),
            is_dir: i.is_dir,
            size: if i.is_dir { None } else { Some(i.size) },
            modified: i.modified,
            conflict,
        })
        .collect()
}

pub fn summarize<'a>(rows: impl Iterator<Item = &'a Row>) -> (usize, usize, u64) {
    let mut files = 0;
    let mut dirs = 0;
    let mut bytes = 0u64;
    for r in rows {
        if r.is_dir() {
            dirs += 1;
        } else {
            files += 1;
            bytes += r.entry.size;
        }
    }
    (files, dirs, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    fn row(name: &str, dir: bool, size: u64, modified: i64) -> Row {
        let mut e = Entry::new(name, if dir { EntryKind::Dir } else { EntryKind::File }, size);
        e.modified = Some(modified);
        Row::new(e)
    }

    fn names(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.entry.name.as_str()).collect()
    }

    #[test]
    fn sort_dirs_first_and_natural() {
        let mut rows = vec![
            row("b.txt", false, 30, 3),
            row("file10.txt", false, 10, 1),
            row("Zeta", true, 0, 5),
            row("file2.txt", false, 20, 2),
            row("alpha", true, 0, 9),
            row("A.md", false, 5, 4),
        ];
        sort_rows(&mut rows, SortSpec::default());
        assert_eq!(names(&rows), ["alpha", "Zeta", "A.md", "b.txt", "file2.txt", "file10.txt"]);
        sort_rows(&mut rows, SortSpec { column: SortColumn::Name, ascending: false });
        assert_eq!(names(&rows), ["Zeta", "alpha", "file10.txt", "file2.txt", "b.txt", "A.md"]);
        sort_rows(&mut rows, SortSpec { column: SortColumn::Size, ascending: true });
        assert_eq!(names(&rows), ["alpha", "Zeta", "A.md", "file10.txt", "file2.txt", "b.txt"]);
        sort_rows(&mut rows, SortSpec { column: SortColumn::Modified, ascending: false });
        assert_eq!(names(&rows), ["alpha", "Zeta", "A.md", "b.txt", "file2.txt", "file10.txt"]);
        sort_rows(&mut rows, SortSpec { column: SortColumn::Type, ascending: true });
        assert_eq!(names(&rows), ["alpha", "Zeta", "A.md", "b.txt", "file2.txt", "file10.txt"]);
    }

    #[test]
    fn sort_toggle() {
        let s = SortSpec::default();
        let s = s.clicked(SortColumn::Name);
        assert_eq!(s, SortSpec { column: SortColumn::Name, ascending: false });
        let s = s.clicked(SortColumn::Size);
        assert_eq!(s, SortSpec { column: SortColumn::Size, ascending: true });
    }

    #[test]
    fn types() {
        assert_eq!(file_type(&Entry::new("x.tar.gz", EntryKind::File, 1)), "GZ file");
        assert_eq!(file_type(&Entry::new(".bashrc", EntryKind::File, 1)), "File");
        assert_eq!(file_type(&Entry::new("README", EntryKind::File, 1)), "File");
        assert_eq!(file_type(&Entry::new("d", EntryKind::Dir, 0)), "Directory");
        assert_eq!(Row::new(Entry::new("d", EntryKind::Dir, 0)).size_text, "");
        assert_eq!(Row::new(Entry::new("f", EntryKind::File, 1234)).size_text, "1,234");
    }

    #[test]
    fn selection_click_ctrl_shift() {
        let order: Vec<String> = ["a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
        let mut s = Selection::default();
        s.click(&order, 1, Mods::default());
        assert_eq!(s.selected_in_order(&order), ["b"]);
        s.click(&order, 3, Mods { ctrl: true, shift: false });
        assert_eq!(s.selected_in_order(&order), ["b", "d"]);
        s.click(&order, 1, Mods { ctrl: true, shift: false });
        assert_eq!(s.selected_in_order(&order), ["d"]);
        s.click(&order, 0, Mods { ctrl: false, shift: true });
        assert_eq!(s.selected_in_order(&order), ["a", "b"]);
        s.click(&order, 4, Mods { ctrl: false, shift: true });
        assert_eq!(s.selected_in_order(&order), ["b", "c", "d", "e"]);
        s.click(&order, 2, Mods::default());
        s.click(&order, 4, Mods { ctrl: true, shift: true });
        assert_eq!(s.selected_in_order(&order), ["c", "d", "e"]);
        s.select_all(&order);
        assert_eq!(s.len(), 5);
        let fewer: Vec<String> = ["a", "e"].iter().map(|s| s.to_string()).collect();
        s.retain_present(&fewer);
        assert_eq!(s.selected_in_order(&fewer), ["a", "e"]);
    }

    #[test]
    fn selection_keyboard_and_press() {
        let order: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let mut s = Selection::default();
        assert_eq!(s.move_cursor(&order, 1, false), Some(0));
        assert_eq!(s.move_cursor(&order, 1, false), Some(1));
        assert_eq!(s.move_cursor(&order, 1, true), Some(2));
        assert_eq!(s.selected_in_order(&order), ["b", "c"]);
        assert_eq!(s.move_cursor(&order, 5, false), Some(2));
        assert_eq!(s.selected_in_order(&order), ["c"]);
        assert_eq!(s.move_cursor(&order, -9, false), Some(0));
        s.click(&order, 0, Mods::default());
        s.click(&order, 1, Mods { ctrl: true, shift: false });
        s.press(&order, 1);
        assert_eq!(s.selected_in_order(&order), ["a", "b"]);
        s.press(&order, 2);
        assert_eq!(s.selected_in_order(&order), ["c"]);
        assert_eq!(s.cursor_index(&order), Some(2));
        let mut fresh = Selection::default();
        assert_eq!(fresh.move_cursor(&order, -1, false), Some(0));
        let mut fresh = Selection::<String>::default();
        assert_eq!(fresh.jump(&order, 0, false), Some(0));
        assert_eq!(fresh.jump(&order, 99, true), Some(2));
        assert_eq!(fresh.selected_in_order(&order), ["a", "b", "c"]);
        assert_eq!(Selection::<String>::default().jump(&[], 0, false), None);
    }

    #[test]
    fn drop_resolution() {
        let pane_r = DropZone {
            rect: Rect::from_min_size(pos2(500.0, 0.0), vec2(500.0, 600.0)),
            kind: ZoneKind::Pane,
            dir: DirRef::Remote("/home".into()),
        };
        let row_r = DropZone {
            rect: Rect::from_min_size(pos2(500.0, 100.0), vec2(500.0, 18.0)),
            kind: ZoneKind::Row,
            dir: DirRef::Remote("/home/sub".into()),
        };
        let tree_r = DropZone {
            rect: Rect::from_min_size(pos2(500.0, 0.0), vec2(500.0, 18.0)),
            kind: ZoneKind::Tree,
            dir: DirRef::Remote("/".into()),
        };
        let pane_l = DropZone {
            rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 600.0)),
            kind: ZoneKind::Pane,
            dir: DirRef::Local(PathBuf::from("/tmp")),
        };
        let zones = vec![row_r.clone(), pane_r.clone(), tree_r.clone(), pane_l.clone()];
        assert_eq!(resolve_drop(&zones, pos2(600.0, 105.0), Some(Side::Local)), Some(0));
        assert_eq!(resolve_drop(&zones, pos2(600.0, 300.0), Some(Side::Local)), Some(1));
        assert_eq!(resolve_drop(&zones, pos2(600.0, 5.0), Some(Side::Local)), Some(2));
        assert_eq!(resolve_drop(&zones, pos2(600.0, 300.0), Some(Side::Remote)), None);
        assert_eq!(resolve_drop(&zones, pos2(100.0, 300.0), Some(Side::Remote)), Some(3));
        assert_eq!(resolve_drop(&zones, pos2(100.0, 300.0), Some(Side::Local)), None);
        assert_eq!(resolve_drop(&zones, pos2(600.0, 105.0), None), Some(0));
        assert_eq!(resolve_drop(&zones, pos2(100.0, 300.0), None), None);
        assert_eq!(resolve_drop(&zones, pos2(2000.0, 300.0), Some(Side::Local)), None);
    }

    #[test]
    fn requests() {
        let site = Site::from_url("sftp://bob@example.com").unwrap();
        let items = vec![
            XferItem { name: "..".into(), is_dir: true, size: 0, modified: None },
            XferItem { name: "a.txt".into(), is_dir: false, size: 7, modified: Some(5) },
            XferItem { name: "dir".into(), is_dir: true, size: 0, modified: None },
        ];
        let reqs =
            build_requests(&site, Direction::Upload, Path::new("/home/me"), "/srv", &items, Some(ConflictAction::Skip));
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].local, PathBuf::from("/home/me/a.txt"));
        assert_eq!(reqs[0].remote, "/srv/a.txt");
        assert_eq!(reqs[0].size, Some(7));
        assert!(!reqs[0].is_dir);
        assert_eq!(reqs[0].conflict, Some(ConflictAction::Skip));
        assert_eq!(reqs[1].remote, "/srv/dir");
        assert!(reqs[1].is_dir);
        assert_eq!(reqs[1].size, None);
        assert_eq!(reqs[1].direction, Direction::Upload);
    }

    #[test]
    fn path_keys() {
        let r = "/a/b".to_string();
        assert_eq!(r.parent_dir(), Some("/a".to_string()));
        assert_eq!(r.join_name("c"), "/a/b/c");
        assert_eq!(r.ancestors_inclusive(), vec!["/".to_string(), "/a".to_string(), "/a/b".to_string()]);
        assert_eq!(<String as PathKey>::parse("../x", &r), Some("/a/x".to_string()));
        assert_eq!(<String as PathKey>::parse("/q//r/", &r), Some("/q/r".to_string()));
        assert_eq!("/".to_string().leaf(), "/");
        let l = PathBuf::from("/tmp/x");
        assert_eq!(l.root_of(), PathBuf::from("/"));
        assert_eq!(<PathBuf as PathKey>::parse("../y/./z", &l), Some(PathBuf::from("/tmp/y/z")));
        assert_eq!(l.leaf(), "x");
    }

    #[test]
    fn summary() {
        let rows = [row("a", true, 0, 0), row("b", false, 10, 0), row("c", false, 5, 0)];
        assert_eq!(summarize(rows.iter()), (2, 1, 15));
    }
}
