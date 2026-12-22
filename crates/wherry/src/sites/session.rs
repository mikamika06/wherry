use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use wherry_core::{AuthKind, Protocol, Secret, Site};

use super::store::{new_site_id, uses_secret};
use super::{ImportReport, SiteStore, auth_kinds, filezilla_default_paths, folders, import_filezilla_file};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    None,
    Site(String),
    Folder(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditorTab {
    #[default]
    General,
    Advanced,
}

#[derive(Debug, Default)]
pub struct ImportDialog {
    pub path: String,
    pub candidates: Vec<PathBuf>,
    pub result: Option<String>,
    pub failed: bool,
    pub details: Vec<String>,
    pub focus_path: bool,
}

#[derive(Debug)]
pub struct ManagerSession {
    pub sites: Vec<Site>,
    pub folders: BTreeSet<String>,
    pub selection: Selection,
    pub tab: EditorTab,
    pub port_text: String,
    pub passwords: HashMap<String, String>,
    pub deleted: Vec<String>,
    pub rename: Option<(Selection, String)>,
    pub confirm_delete: Option<Selection>,
    pub import: Option<ImportDialog>,
    pub error: Option<String>,
    pub status: Option<String>,
    pub(crate) copy_secret_from: HashMap<String, String>,
    pub(crate) stored_ids: HashSet<String>,
    pub(crate) focus_rename: bool,
    pub(crate) expand: HashSet<String>,
}

fn sort_key(s: &str) -> (String, String) {
    (s.to_lowercase(), s.to_string())
}

pub fn parse_port(text: &str) -> Result<u16, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(0);
    }
    match t.parse::<u32>() {
        Ok(p) if (1..=65535).contains(&p) => Ok(p as u16),
        _ => Err("The port must be a number from 1 to 65535.".to_string()),
    }
}

impl ManagerSession {
    pub fn from_store(store: &SiteStore) -> ManagerSession {
        let sites: Vec<Site> = store
            .sites
            .iter()
            .map(|s| {
                let mut c = s.clone();
                c.secret = None;
                c
            })
            .collect();
        let stored_ids = sites.iter().map(|s| s.id.clone()).collect();
        let mut s = ManagerSession {
            sites,
            folders: store.explicit_folders().into_iter().collect(),
            selection: Selection::Folder(String::new()),
            tab: EditorTab::General,
            port_text: String::new(),
            passwords: HashMap::new(),
            deleted: Vec::new(),
            rename: None,
            confirm_delete: None,
            import: None,
            error: None,
            status: None,
            copy_secret_from: HashMap::new(),
            stored_ids,
            focus_rename: false,
            expand: HashSet::new(),
        };
        if let Some(first) = s.first_site_in_tree_order() {
            s.selection = Selection::Site(first);
            s.reveal_selection();
        }
        s.load_port_text();
        s
    }

    fn first_site_in_tree_order(&self) -> Option<String> {
        fn visit(s: &ManagerSession, folder: &str) -> Option<String> {
            for f in s.child_folders(folder) {
                if let Some(id) = visit(s, &f) {
                    return Some(id);
                }
            }
            s.sites_in(folder).first().map(|x| x.id.clone())
        }
        visit(self, "")
    }

    pub fn all_folders(&self) -> BTreeSet<String> {
        let mut all = BTreeSet::new();
        for f in self.folders.iter().chain(self.sites.iter().map(|s| &s.folder)) {
            for a in folders::ancestors(f) {
                all.insert(a);
            }
        }
        all
    }

    pub fn child_folders(&self, parent: &str) -> Vec<String> {
        let mut v: Vec<String> = self.all_folders().into_iter().filter(|f| folders::parent(f) == parent).collect();
        v.sort_by_key(|f| sort_key(folders::name(f)));
        v
    }

    pub fn sites_in(&self, folder: &str) -> Vec<&Site> {
        let mut v: Vec<&Site> = self.sites.iter().filter(|s| s.folder == folder).collect();
        v.sort_by_key(|s| sort_key(&s.name));
        v
    }

    pub fn site(&self, id: &str) -> Option<&Site> {
        self.sites.iter().find(|s| s.id == id)
    }

    pub fn site_mut(&mut self, id: &str) -> Option<&mut Site> {
        self.sites.iter_mut().find(|s| s.id == id)
    }

    pub fn selected_site(&self) -> Option<&Site> {
        match &self.selection {
            Selection::Site(id) => self.site(id),
            _ => None,
        }
    }

    pub fn selected_site_id(&self) -> Option<String> {
        self.selected_site().map(|s| s.id.clone())
    }

    pub fn current_folder(&self) -> String {
        match &self.selection {
            Selection::Site(id) => self.site(id).map(|s| s.folder.clone()).unwrap_or_default(),
            Selection::Folder(f) => f.clone(),
            Selection::None => String::new(),
        }
    }

    pub fn count_sites_within(&self, folder: &str) -> usize {
        self.sites.iter().filter(|s| folders::is_within(&s.folder, folder)).count()
    }

    pub fn has_stored_secret(&self, id: &str) -> bool {
        self.stored_ids.contains(id) || self.copy_secret_from.contains_key(id)
    }

    fn reveal_selection(&mut self) {
        let folder = self.current_folder();
        let folder = match &self.selection {
            Selection::Folder(f) => folders::parent(f).to_string(),
            _ => folder,
        };
        for a in folders::ancestors(&folder) {
            self.expand.insert(a);
        }
    }

    fn load_port_text(&mut self) {
        self.port_text = match self.selected_site() {
            Some(s) if s.port != 0 => s.port.to_string(),
            _ => String::new(),
        };
    }

    pub fn check_selected(&mut self) -> Result<(), String> {
        let Selection::Site(id) = self.selection.clone() else { return Ok(()) };
        let port = parse_port(&self.port_text);
        let Some(site) = self.site_mut(&id) else { return Ok(()) };
        site.port = port?;
        site.host = site.host.trim().to_string();
        if site.host.is_empty() {
            return Err(format!("Enter a host for \"{}\".", site.name));
        }
        if site.protocol == Protocol::Sftp
            && site.auth == AuthKind::KeyFile
            && site.key_file.as_ref().is_none_or(|p| p.as_os_str().is_empty())
        {
            return Err(format!("Enter the key file for \"{}\".", site.name));
        }
        if site.protocol == Protocol::S3 && site.s3_region.trim().is_empty() {
            site.s3_region = "us-east-1".to_string();
        }
        Ok(())
    }

    pub fn select(&mut self, sel: Selection) -> bool {
        if sel == self.selection {
            return true;
        }
        if self.site_was_removed() {
            self.selection = Selection::None;
        }
        if let Err(e) = self.check_selected() {
            self.error = Some(e);
            return false;
        }
        self.error = None;
        self.selection = sel;
        self.reveal_selection();
        self.load_port_text();
        true
    }

    fn site_was_removed(&self) -> bool {
        matches!(&self.selection, Selection::Site(id) if self.site(id).is_none())
    }

    fn unique_site_name(&self, folder: &str, base: &str) -> String {
        let taken: HashSet<&str> = self.sites.iter().filter(|s| s.folder == folder).map(|s| s.name.as_str()).collect();
        if !taken.contains(base) {
            return base.to_string();
        }
        (2..).map(|n| format!("{base} {n}")).find(|n| !taken.contains(n.as_str())).unwrap()
    }

    fn unique_folder_path(&self, parent: &str, base: &str) -> String {
        let all = self.all_folders();
        let first = folders::join(parent, base);
        if !all.contains(&first) {
            return first;
        }
        (2..).map(|n| folders::join(parent, &format!("{base} {n}"))).find(|p| !all.contains(p)).unwrap()
    }

    pub fn new_site(&mut self) -> Option<String> {
        if let Err(e) = self.check_selected() {
            self.error = Some(e);
            return None;
        }
        let folder = self.current_folder();
        let name = self.unique_site_name(&folder, "New site");
        let site = Site { id: new_site_id(), name: name.clone(), folder, ..Site::default() };
        let id = site.id.clone();
        self.sites.push(site);
        self.selection = Selection::Site(id.clone());
        self.reveal_selection();
        self.load_port_text();
        self.tab = EditorTab::General;
        self.rename = Some((Selection::Site(id.clone()), name));
        self.focus_rename = true;
        self.error = None;
        Some(id)
    }

    pub fn new_folder(&mut self) -> Option<String> {
        if let Err(e) = self.check_selected() {
            self.error = Some(e);
            return None;
        }
        let parent = self.current_folder();
        let path = self.unique_folder_path(&parent, "New folder");
        self.folders.insert(path.clone());
        self.selection = Selection::Folder(path.clone());
        self.reveal_selection();
        self.rename = Some((Selection::Folder(path.clone()), folders::name(&path).to_string()));
        self.focus_rename = true;
        self.error = None;
        Some(path)
    }

    pub fn start_rename(&mut self, target: Selection) {
        let text = match &target {
            Selection::Site(id) => match self.site(id) {
                Some(s) => s.name.clone(),
                None => return,
            },
            Selection::Folder(f) if !f.is_empty() => folders::name(f).to_string(),
            _ => return,
        };
        self.rename = Some((target, text));
        self.focus_rename = true;
    }

    pub fn commit_rename(&mut self) -> Result<(), String> {
        let Some((target, text)) = self.rename.take() else { return Ok(()) };
        let r = self.rename_to(&target, &text);
        if let Err(e) = &r {
            self.error = Some(e.clone());
        }
        r
    }

    pub fn rename_to(&mut self, target: &Selection, new_name: &str) -> Result<(), String> {
        let new_name = new_name.trim();
        match target {
            Selection::Site(id) => {
                if new_name.is_empty() {
                    return Err("A site needs a name.".to_string());
                }
                if let Some(s) = self.site_mut(id) {
                    s.name = new_name.to_string();
                }
                Ok(())
            }
            Selection::Folder(path) if !path.is_empty() => {
                let seg = folders::segment(new_name);
                if seg.is_empty() {
                    return Err("A folder needs a name.".to_string());
                }
                let new_path = folders::join(folders::parent(path), &seg);
                if &new_path == path {
                    return Ok(());
                }
                if self.all_folders().contains(&new_path) {
                    return Err(format!("A folder named \"{seg}\" already exists here."));
                }
                self.folders = self
                    .folders
                    .iter()
                    .map(|f| folders::reparent(f, path, &new_path).unwrap_or_else(|| f.clone()))
                    .collect();
                self.folders.insert(new_path.clone());
                for s in &mut self.sites {
                    if let Some(p) = folders::reparent(&s.folder, path, &new_path) {
                        s.folder = p;
                    }
                }
                if let Selection::Folder(sel) = &self.selection
                    && let Some(p) = folders::reparent(sel, path, &new_path)
                {
                    self.selection = Selection::Folder(p);
                }
                self.expand = self
                    .expand
                    .iter()
                    .map(|f| folders::reparent(f, path, &new_path).unwrap_or_else(|| f.clone()))
                    .collect();
                Ok(())
            }
            _ => Err("This entry cannot be renamed.".to_string()),
        }
    }

    pub fn delete(&mut self, target: &Selection) {
        match target {
            Selection::Site(id) => {
                let folder = self.site(id).map(|s| s.folder.clone()).unwrap_or_default();
                self.drop_site(id);
                if self.selection == *target {
                    self.selection = Selection::Folder(folder);
                }
            }
            Selection::Folder(path) if !path.is_empty() => {
                let doomed: Vec<String> =
                    self.sites.iter().filter(|s| folders::is_within(&s.folder, path)).map(|s| s.id.clone()).collect();
                for id in doomed {
                    self.drop_site(&id);
                }
                self.folders.retain(|f| !folders::is_within(f, path));
                let inside = match &self.selection {
                    Selection::Folder(f) => folders::is_within(f, path),
                    Selection::Site(id) => self.site(id).is_none(),
                    Selection::None => false,
                };
                if inside {
                    self.selection = Selection::Folder(folders::parent(path).to_string());
                }
            }
            _ => {}
        }
        self.error = None;
        self.load_port_text();
    }

    fn drop_site(&mut self, id: &str) {
        self.sites.retain(|s| s.id != id);
        self.passwords.remove(id);
        self.copy_secret_from.remove(id);
        if self.stored_ids.contains(id) && !self.deleted.iter().any(|d| d == id) {
            self.deleted.push(id.to_string());
        }
    }

    pub fn duplicate(&mut self, id: &str) -> Option<String> {
        if let Err(e) = self.check_selected() {
            self.error = Some(e);
            return None;
        }
        let src = self.site(id)?.clone();
        let mut copy = src.clone();
        copy.id = new_site_id();
        copy.name = self.unique_site_name(&src.folder, &format!("Copy of {}", src.name));
        let new_id = copy.id.clone();
        match self.passwords.get(id).filter(|p| !p.is_empty()) {
            Some(p) => {
                self.passwords.insert(new_id.clone(), p.clone());
            }
            None if uses_secret(src.auth) => {
                if let Some(root) = self.copy_secret_from.get(id).cloned() {
                    self.copy_secret_from.insert(new_id.clone(), root);
                } else if self.stored_ids.contains(id) {
                    self.copy_secret_from.insert(new_id.clone(), id.to_string());
                }
            }
            None => {}
        }
        self.sites.push(copy);
        self.selection = Selection::Site(new_id.clone());
        self.load_port_text();
        Some(new_id)
    }

    pub fn move_site(&mut self, id: &str, folder: &str) {
        let folder = folders::normalize(folder);
        if let Some(s) = self.site_mut(id) {
            s.folder = folder.clone();
        }
        for a in folders::ancestors(&folder) {
            self.expand.insert(a);
        }
    }

    pub fn set_protocol(&mut self, protocol: Protocol) {
        let Some(id) = self.selected_site_id() else { return };
        let port_text = self.port_text.clone();
        let Some(site) = self.site_mut(&id) else { return };
        let old = site.protocol;
        if old == protocol {
            return;
        }
        site.protocol = protocol;
        let mut clear_port = false;
        if site.port == old.default_port() || port_text.trim() == old.default_port().to_string() {
            site.port = 0;
            clear_port = true;
        }
        let kinds = auth_kinds(protocol);
        if !kinds.contains(&site.auth) {
            site.auth = if kinds.contains(&AuthKind::Password) { AuthKind::Password } else { kinds[0] };
        }
        if protocol == Protocol::S3 && site.s3_region.trim().is_empty() {
            site.s3_region = "us-east-1".to_string();
        }
        if clear_port {
            self.port_text.clear();
        }
    }

    pub fn commit(&mut self, store: &mut SiteStore) -> Result<(), String> {
        if let Some((target, text)) = self.rename.take() {
            self.rename_to(&target, &text)?;
        }
        if let Err(e) = self.check_selected() {
            self.error = Some(e.clone());
            return Err(e);
        }
        store.set_explicit_folders(self.folders.iter().cloned());
        for site in &self.sites {
            let mut s = site.clone();
            if uses_secret(s.auth) {
                if let Some(pw) = self.passwords.get(&s.id).filter(|p| !p.is_empty()) {
                    s.secret = Some(Secret::new(pw.clone()));
                } else if let Some(src) = self.copy_secret_from.get(&s.id)
                    && let Some(src_site) = store.get(src).cloned()
                {
                    s.secret = store.with_secret(&src_site).secret;
                }
            }
            if s.secret.is_none() && store.get(&s.id) == Some(site) {
                continue;
            }
            store.upsert(s);
        }
        for id in self.deleted.drain(..) {
            store.remove(&id);
        }
        self.passwords.clear();
        self.copy_secret_from.clear();
        self.stored_ids = self.sites.iter().map(|s| s.id.clone()).collect();
        store.save().map_err(|e| {
            let msg = format!("The site list could not be saved: {e}");
            self.error = Some(msg.clone());
            msg
        })
    }

    pub fn merge_import(&mut self, store: &SiteStore, report: &ImportReport) {
        for id in &report.ids {
            let Some(s) = store.get(id) else { continue };
            let mut c = s.clone();
            c.secret = None;
            match self.sites.iter_mut().find(|x| x.id == c.id) {
                Some(slot) => *slot = c,
                None => self.sites.push(c),
            }
            self.stored_ids.insert(id.clone());
            self.deleted.retain(|d| d != id);
        }
        for f in store.explicit_folders() {
            self.folders.insert(f);
        }
        if let Selection::Site(id) = &self.selection {
            let id = id.clone();
            if report.ids.contains(&id) {
                self.load_port_text();
            }
        }
    }

    pub fn open_import(&mut self) {
        let candidates = filezilla_default_paths();
        let path = candidates.first().map(|p| p.display().to_string()).unwrap_or_default();
        self.import = Some(ImportDialog { path, candidates, focus_path: true, ..ImportDialog::default() });
    }

    pub fn run_import(&mut self, store: &mut SiteStore, path: &Path) {
        let result = import_filezilla_file(path, store);
        let Some(dialog) = self.import.as_mut() else { return };
        match result {
            Ok(report) => {
                let summary = report.summary();
                dialog.result = Some(summary.clone());
                dialog.failed = false;
                dialog.details = report
                    .warnings
                    .iter()
                    .cloned()
                    .chain(report.skipped.iter().map(|s| format!("Skipped: {s}")))
                    .collect();
                self.status = Some(summary);
                self.merge_import(store, &report);
            }
            Err(e) => {
                dialog.result = Some(format!("Import failed: {e}"));
                dialog.failed = true;
                dialog.details.clear();
            }
        }
    }
}
