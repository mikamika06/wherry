use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EntryKind {
    File,
    Dir,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub is_link: bool,
    pub link_target: Option<String>,
    pub size: u64,
    pub modified: Option<i64>,
    pub mode: Option<u32>,
    pub owner: Option<String>,
    pub group: Option<String>,
}

impl Entry {
    pub fn new(name: impl Into<String>, kind: EntryKind, size: u64) -> Self {
        Entry {
            name: name.into(),
            kind,
            is_link: false,
            link_target: None,
            size,
            modified: None,
            mode: None,
            owner: None,
            group: None,
        }
    }

    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }

    pub fn is_file(&self) -> bool {
        self.kind == EntryKind::File
    }

    pub fn mode_string(&self) -> String {
        let Some(mode) = self.mode else { return String::new() };
        let mut s = String::with_capacity(10);
        s.push(match (self.is_link, self.kind) {
            (true, _) => 'l',
            (false, EntryKind::Dir) => 'd',
            _ => '-',
        });
        for shift in [6u32, 3, 0] {
            let bits = (mode >> shift) & 7;
            s.push(if bits & 4 != 0 { 'r' } else { '-' });
            s.push(if bits & 2 != 0 { 'w' } else { '-' });
            s.push(if bits & 1 != 0 { 'x' } else { '-' });
        }
        s
    }
}
