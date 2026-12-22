use std::path::{Component, Path, PathBuf};

use wherry_core::path as rpath;

use crate::app::{ConnState, WherryApp};
use crate::dialogs::Dialog;
use crate::model::{PathKey, Side};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncBase {
    pub local: PathBuf,
    pub remote: String,
}

impl SyncBase {
    pub fn remote_for(&self, local: &Path) -> Option<String> {
        let rel = local.strip_prefix(&self.local).ok()?;
        let mut out = rpath::normalize(&self.remote);
        for c in rel.components() {
            match c {
                Component::Normal(s) => out = rpath::join(&out, &s.to_string_lossy()),
                Component::CurDir => {}
                _ => return None,
            }
        }
        Some(out)
    }

    pub fn local_for(&self, remote: &str) -> Option<PathBuf> {
        let base = rpath::normalize(&self.remote);
        let target = rpath::normalize(remote);
        let rel = if target == base {
            ""
        } else if base == "/" {
            target.strip_prefix('/')?
        } else {
            target.strip_prefix(&base)?.strip_prefix('/')?
        };
        let mut out = self.local.clone();
        for part in rel.split('/').filter(|p| !p.is_empty()) {
            out.push(part);
        }
        Some(out)
    }
}

impl WherryApp {
    pub(crate) fn sync_available(&self) -> bool {
        self.conn.state == ConnState::Connected && self.local.cwd.is_some() && self.remote.cwd.is_some()
    }

    pub(crate) fn toggle_sync(&mut self) {
        if self.sync.take().is_some() {
            self.log.status("app", "Synchronized browsing is off");
            return;
        }
        let (Some(local), Some(remote)) = (self.local.cwd.clone(), self.remote.cwd.clone()) else { return };
        if self.conn.state != ConnState::Connected {
            return;
        }
        self.log.status("app", format!("Synchronized browsing: {} and {}", local.display(), remote));
        self.sync = Some(SyncBase { local, remote });
    }

    fn sync_off(&mut self, why: &str) {
        if self.sync.take().is_some() {
            self.log.status("app", format!("Synchronized browsing is off: {why}"));
        }
    }

    pub(crate) fn user_nav_local(&mut self, p: PathBuf) {
        self.local_navigate(p.clone());
        let Some(base) = self.sync.clone() else { return };
        match base.remote_for(&p) {
            Some(r) => self.sync_follow_remote(r),
            None => self.sync_off("the local folder is outside the synchronized folders"),
        }
    }

    pub(crate) fn user_nav_remote(&mut self, p: String) {
        self.remote_navigate(p.clone());
        let Some(base) = self.sync.clone() else { return };
        match base.local_for(&p) {
            Some(l) => self.sync_follow_local(l),
            None => self.sync_off("the remote folder is outside the synchronized folders"),
        }
    }

    fn sync_follow_remote(&mut self, target: String) {
        let missing = target.parent_dir().and_then(|parent| {
            let name = rpath::file_name(&target).to_string();
            self.remote.cache.get(&parent).map(|e| !e.iter().any(|x| x.is_dir() && x.name == name))
        });
        if missing == Some(true) {
            self.dialogs.push_back(Dialog::SyncMissing { side: Side::Remote, path: target });
        } else {
            self.remote_navigate(target);
        }
    }

    fn sync_follow_local(&mut self, target: PathBuf) {
        if target.is_dir() {
            self.local_navigate(target);
        } else {
            self.dialogs.push_back(Dialog::SyncMissing { side: Side::Local, path: target.display().to_string() });
        }
    }

    pub(crate) fn sync_create_missing(&mut self, side: Side, path: String) {
        match side {
            Side::Remote => {
                self.remote_op(crate::browse::BrowseOp::Mkdir(path.clone()));
                self.remote_navigate(path);
            }
            Side::Local => {
                let p = PathBuf::from(&path);
                match std::fs::create_dir_all(&p) {
                    Ok(()) => self.local_navigate(p),
                    Err(e) => self.error("Create directory", format!("Could not create {path}: {e}")),
                }
            }
        }
    }

    pub(crate) fn sync_missing_declined(&mut self) {
        self.sync_off("the matching folder does not exist");
    }

    pub(crate) fn sync_label(&self) -> Option<String> {
        self.sync.as_ref().map(|b| format!("Synchronized browsing: {} and {}", b.local.display(), b.remote))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> SyncBase {
        SyncBase { local: PathBuf::from("/home/sam/site"), remote: "/var/www/site".into() }
    }

    #[test]
    fn maps_both_ways_inside_the_base() {
        let b = base();
        assert_eq!(b.remote_for(Path::new("/home/sam/site")).as_deref(), Some("/var/www/site"));
        assert_eq!(b.remote_for(Path::new("/home/sam/site/assets/css")).as_deref(), Some("/var/www/site/assets/css"));
        assert_eq!(b.local_for("/var/www/site/blog"), Some(PathBuf::from("/home/sam/site/blog")));
        assert_eq!(b.local_for("/var/www/site"), Some(PathBuf::from("/home/sam/site")));
    }

    #[test]
    fn outside_the_base_is_none() {
        let b = base();
        assert_eq!(b.remote_for(Path::new("/home/sam")), None);
        assert_eq!(b.remote_for(Path::new("/home/sam/site2")), None);
        assert_eq!(b.local_for("/var/www"), None);
        assert_eq!(b.local_for("/var/www/site2"), None);
    }

    #[test]
    fn root_remote_base() {
        let b = SyncBase { local: PathBuf::from("/data"), remote: "/".into() };
        assert_eq!(b.local_for("/a/b"), Some(PathBuf::from("/data/a/b")));
        assert_eq!(b.remote_for(Path::new("/data/a")).as_deref(), Some("/a"));
    }
}
