use std::path::{Path, PathBuf};
use std::sync::Arc;

use wherry_core::Entry;
use wherry_core::local::{entry_from_metadata, list_dir};

use crate::model::XferItem;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalOp {
    List(PathBuf),
    Mkdir(PathBuf),
    Rename { from: PathBuf, to: PathBuf },
    Delete(Vec<PathBuf>),
    StatForUpload { paths: Vec<PathBuf>, remote_dir: String },
}

impl LocalOp {
    pub fn affected_dirs(&self) -> Vec<PathBuf> {
        let parent = |p: &Path| p.parent().map(Path::to_path_buf).unwrap_or_else(|| p.to_path_buf());
        let mut dirs: Vec<PathBuf> = match self {
            LocalOp::List(_) | LocalOp::StatForUpload { .. } => Vec::new(),
            LocalOp::Mkdir(p) => vec![parent(p)],
            LocalOp::Rename { from, to } => vec![parent(from), parent(to)],
            LocalOp::Delete(items) => items.iter().map(|p| parent(p)).collect(),
        };
        dirs.sort();
        dirs.dedup();
        dirs
    }
}

#[derive(Clone, Debug)]
pub enum LocalOutput {
    Listed(Vec<Entry>),
    Stated(Vec<(PathBuf, XferItem)>),
    Done,
}

#[derive(Clone, Debug)]
pub struct LocalEvent {
    pub op: LocalOp,
    pub result: Result<LocalOutput, String>,
}

pub type LocalSink = Arc<dyn Fn(LocalEvent) + Send + Sync>;

pub fn spawn(rt: &tokio::runtime::Handle, op: LocalOp, sink: LocalSink) {
    rt.spawn_blocking(move || {
        let result = execute(&op);
        sink(LocalEvent { op, result });
    });
}

pub fn execute(op: &LocalOp) -> Result<LocalOutput, String> {
    let err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    match op {
        LocalOp::List(p) => list_dir(p).map(LocalOutput::Listed).map_err(|e| err(p, e)),
        LocalOp::Mkdir(p) => std::fs::create_dir(p).map(|_| LocalOutput::Done).map_err(|e| err(p, e)),
        LocalOp::Rename { from, to } => {
            if to.exists() {
                return Err(format!("{}: already exists", to.display()));
            }
            std::fs::rename(from, to).map(|_| LocalOutput::Done).map_err(|e| err(from, e))
        }
        LocalOp::Delete(items) => {
            for p in items {
                let meta = std::fs::symlink_metadata(p).map_err(|e| err(p, e))?;
                let r = if meta.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
                r.map_err(|e| err(p, e))?;
            }
            Ok(LocalOutput::Done)
        }
        LocalOp::StatForUpload { paths, .. } => {
            let mut out = Vec::new();
            for p in paths {
                let meta = std::fs::metadata(p).map_err(|e| err(p, e))?;
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let e = entry_from_metadata(name, &meta, false);
                let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
                out.push((dir, XferItem::from_entry(&e)));
            }
            Ok(LocalOutput::Stated(out))
        }
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_operations() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        assert!(matches!(execute(&LocalOp::Mkdir(root.join("a"))), Ok(LocalOutput::Done)));
        std::fs::write(root.join("a/f.txt"), b"12345").unwrap();
        std::fs::write(root.join("g.txt"), b"1").unwrap();
        match execute(&LocalOp::List(root.clone())).unwrap() {
            LocalOutput::Listed(mut e) => {
                e.sort_by(|a, b| a.name.cmp(&b.name));
                assert_eq!(e.len(), 2);
                assert!(e[0].is_dir());
                assert_eq!(e[1].size, 1);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(execute(&LocalOp::Rename { from: root.join("g.txt"), to: root.join("a") }).is_err());
        assert!(execute(&LocalOp::Rename { from: root.join("g.txt"), to: root.join("h.txt") }).is_ok());
        match execute(&LocalOp::StatForUpload {
            paths: vec![root.join("a"), root.join("h.txt")],
            remote_dir: "/".into(),
        })
        .unwrap()
        {
            LocalOutput::Stated(items) => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].0, root);
                assert!(items[0].1.is_dir);
                assert_eq!(items[1].1.name, "h.txt");
                assert_eq!(items[1].1.size, 1);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(execute(&LocalOp::Delete(vec![root.join("a"), root.join("h.txt")])).is_ok());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        assert!(execute(&LocalOp::List(root.join("missing"))).is_err());
        let op = LocalOp::Delete(vec![root.join("x/1"), root.join("x/2"), root.join("y")]);
        assert_eq!(op.affected_dirs(), vec![root.clone(), root.join("x")]);
    }
}
