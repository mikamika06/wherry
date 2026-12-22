use std::collections::{HashMap, HashSet};

use wherry_core::Entry;

use crate::app::WherryApp;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    Lonely,
    Newer,
    Differs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum CompareMode {
    #[default]
    Size,
    Modified,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Comparison {
    pub local: HashMap<String, Mark>,
    pub remote: HashMap<String, Mark>,
    pub identical: HashSet<String>,
}

impl Comparison {
    pub fn counts(&self) -> (usize, usize, usize) {
        let all = self.local.values().chain(self.remote.values());
        let mut lonely = 0;
        let mut newer = 0;
        let mut differs = 0;
        for m in all {
            match m {
                Mark::Lonely => lonely += 1,
                Mark::Newer => newer += 1,
                Mark::Differs => differs += 1,
            }
        }
        (lonely, newer, differs / 2)
    }
}

fn visible(e: &Entry) -> bool {
    e.name != "." && e.name != ".."
}

pub fn compare(local: &[Entry], remote: &[Entry], mode: CompareMode, tolerance_secs: i64) -> Comparison {
    let mut out = Comparison::default();
    let remote_by: HashMap<&str, &Entry> = remote.iter().filter(|e| visible(e)).map(|e| (e.name.as_str(), e)).collect();
    let local_by: HashMap<&str, &Entry> = local.iter().filter(|e| visible(e)).map(|e| (e.name.as_str(), e)).collect();
    for (name, l) in &local_by {
        let Some(r) = remote_by.get(name) else {
            out.local.insert(name.to_string(), Mark::Lonely);
            continue;
        };
        if l.is_dir() != r.is_dir() {
            out.local.insert(name.to_string(), Mark::Differs);
            out.remote.insert(name.to_string(), Mark::Differs);
            continue;
        }
        if l.is_dir() {
            out.identical.insert(name.to_string());
            continue;
        }
        match mode {
            CompareMode::Size => {
                if l.size == r.size {
                    out.identical.insert(name.to_string());
                } else {
                    out.local.insert(name.to_string(), Mark::Differs);
                    out.remote.insert(name.to_string(), Mark::Differs);
                }
            }
            CompareMode::Modified => match (l.modified, r.modified) {
                (Some(a), Some(b)) if a - b > tolerance_secs => {
                    out.local.insert(name.to_string(), Mark::Newer);
                }
                (Some(a), Some(b)) if b - a > tolerance_secs => {
                    out.remote.insert(name.to_string(), Mark::Newer);
                }
                (Some(_), Some(_)) => {
                    out.identical.insert(name.to_string());
                }
                _ if l.size == r.size => {
                    out.identical.insert(name.to_string());
                }
                _ => {
                    out.local.insert(name.to_string(), Mark::Differs);
                    out.remote.insert(name.to_string(), Mark::Differs);
                }
            },
        }
    }
    for name in remote_by.keys() {
        if !local_by.contains_key(name) {
            out.remote.insert(name.to_string(), Mark::Lonely);
        }
    }
    out
}

impl WherryApp {
    pub(crate) fn toggle_compare(&mut self) {
        self.comparing = !self.comparing;
        self.compare_seen = None;
        if !self.comparing {
            self.clear_comparison();
        }
    }

    fn clear_comparison(&mut self) {
        self.comparison = None;
        self.local.set_comparison(HashMap::new(), HashSet::new());
        self.remote.set_comparison(HashMap::new(), HashSet::new());
    }

    pub(crate) fn update_comparison(&mut self) {
        if !self.comparing {
            if self.comparison.is_some() || !self.local.marks.is_empty() || !self.remote.marks.is_empty() {
                self.clear_comparison();
            }
            return;
        }
        let key = (
            self.local.listing_gen,
            self.remote.listing_gen,
            self.settings.compare_mode,
            self.settings.compare_hide_identical,
        );
        if self.compare_seen == Some(key) {
            return;
        }
        self.compare_seen = Some(key);
        let (Some(l), Some(r)) = (self.local.current_entries(), self.remote.current_entries()) else {
            self.comparison = None;
            self.local.set_comparison(HashMap::new(), HashSet::new());
            self.remote.set_comparison(HashMap::new(), HashSet::new());
            return;
        };
        let tolerance = match self.conn.site.as_ref().map(|s| s.protocol) {
            Some(p) if p.is_ftp() => 60,
            _ => 1,
        };
        let c = compare(l, r, self.settings.compare_mode, tolerance);
        let hidden = if self.settings.compare_hide_identical { c.identical.clone() } else { HashSet::new() };
        self.local.set_comparison(c.local.clone(), hidden.clone());
        self.remote.set_comparison(c.remote.clone(), hidden);
        self.comparison = Some(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wherry_core::EntryKind;

    fn file(name: &str, size: u64, modified: i64) -> Entry {
        let mut e = Entry::new(name, EntryKind::File, size);
        e.modified = Some(modified);
        e
    }

    fn dir(name: &str) -> Entry {
        Entry::new(name, EntryKind::Dir, 0)
    }

    #[test]
    fn size_mode_marks_lonely_and_different_sizes() {
        let local = vec![file("a.txt", 10, 100), file("b.txt", 10, 100), file("only-local", 1, 1), dir("css")];
        let remote = vec![file("a.txt", 10, 999), file("b.txt", 11, 100), file("only-remote", 1, 1), dir("css")];
        let c = compare(&local, &remote, CompareMode::Size, 1);
        assert_eq!(c.local.get("only-local"), Some(&Mark::Lonely));
        assert_eq!(c.remote.get("only-remote"), Some(&Mark::Lonely));
        assert_eq!(c.local.get("b.txt"), Some(&Mark::Differs));
        assert_eq!(c.remote.get("b.txt"), Some(&Mark::Differs));
        assert!(c.identical.contains("a.txt"));
        assert!(c.identical.contains("css"));
        assert_eq!(c.counts(), (2, 0, 1));
    }

    #[test]
    fn modified_mode_marks_the_newer_side_within_tolerance() {
        let local = vec![file("new-here", 5, 2_000), file("same", 5, 1_000), file("new-there", 5, 1_000)];
        let remote = vec![file("new-here", 5, 1_000), file("same", 9, 1_030), file("new-there", 5, 2_000)];
        let c = compare(&local, &remote, CompareMode::Modified, 60);
        assert_eq!(c.local.get("new-here"), Some(&Mark::Newer));
        assert_eq!(c.remote.get("new-here"), None);
        assert_eq!(c.remote.get("new-there"), Some(&Mark::Newer));
        assert!(c.identical.contains("same"));
        let strict = compare(&local, &remote, CompareMode::Modified, 1);
        assert_eq!(strict.remote.get("same"), Some(&Mark::Newer));
    }

    #[test]
    fn missing_times_fall_back_to_size_and_kinds_must_match() {
        let mut a = file("x", 5, 0);
        a.modified = None;
        let local = vec![a.clone(), dir("thing")];
        let remote = vec![a, file("thing", 3, 0)];
        let c = compare(&local, &remote, CompareMode::Modified, 1);
        assert!(c.identical.contains("x"));
        assert_eq!(c.local.get("thing"), Some(&Mark::Differs));
        assert_eq!(c.remote.get("thing"), Some(&Mark::Differs));
    }

    #[test]
    fn dot_entries_are_ignored_and_names_are_case_sensitive() {
        let local = vec![dir("."), dir(".."), file("Readme", 1, 0)];
        let remote = vec![file("readme", 1, 0)];
        let c = compare(&local, &remote, CompareMode::Size, 1);
        assert_eq!(c.local.len(), 1);
        assert_eq!(c.local.get("Readme"), Some(&Mark::Lonely));
        assert_eq!(c.remote.get("readme"), Some(&Mark::Lonely));
    }
}
