use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use wherry_core::{AuthKind, Error, Result, Secret, Site};

use super::folders;
use super::secrets::{KEYCHAIN_SERVICE, KeyringSecretStore, MemorySecretStore, SecretStore};

pub const FILE_VERSION: u32 = 1;
pub const SECRET_STORE_ENV: &str = "WHERRY_SECRET_STORE";

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SitesFile {
    version: u32,
    folders: Vec<String>,
    sites: Vec<Site>,
}

#[derive(Default)]
struct SecretState {
    cache: HashMap<String, Secret>,
    session_only: HashSet<String>,
    warnings: Vec<String>,
    unavailable_warned: bool,
}

pub struct SiteStore {
    pub path: Option<PathBuf>,
    pub sites: Vec<Site>,
    folders: BTreeSet<String>,
    secrets: Arc<dyn SecretStore>,
    state: Mutex<SecretState>,
    save_blocked: Option<String>,
}

impl std::fmt::Debug for SiteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SiteStore")
            .field("path", &self.path)
            .field("sites", &self.sites)
            .field("folders", &self.folders)
            .field("secrets", &self.secrets.describe())
            .finish()
    }
}

impl Default for SiteStore {
    fn default() -> Self {
        SiteStore::in_memory_with(Arc::new(MemorySecretStore::new()))
    }
}

pub fn uses_secret(auth: AuthKind) -> bool {
    matches!(auth, AuthKind::Password | AuthKind::KeyFile)
}

pub fn new_site_id() -> String {
    let mut buf = [0u8; 16];
    if getrandom::fill(&mut buf).is_err() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mixed = nanos ^ ((std::process::id() as u128) << 64) ^ ((n as u128) << 96);
        buf = mixed.to_le_bytes();
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn default_secret_store() -> Arc<dyn SecretStore> {
    match std::env::var(SECRET_STORE_ENV) {
        Ok(v) if v.eq_ignore_ascii_case("memory") => Arc::new(MemorySecretStore::new()),
        _ => Arc::new(KeyringSecretStore::new(KEYCHAIN_SERVICE)),
    }
}

impl SiteStore {
    pub fn load(path: &Path) -> SiteStore {
        SiteStore::load_with(path, default_secret_store())
    }

    pub fn in_memory() -> SiteStore {
        SiteStore::default()
    }

    pub fn in_memory_with(secrets: Arc<dyn SecretStore>) -> SiteStore {
        SiteStore {
            path: None,
            sites: Vec::new(),
            folders: BTreeSet::new(),
            secrets,
            state: Mutex::new(SecretState::default()),
            save_blocked: None,
        }
    }

    pub fn load_with(path: &Path, secrets: Arc<dyn SecretStore>) -> SiteStore {
        let mut store = SiteStore::in_memory_with(secrets);
        store.path = Some(path.to_path_buf());
        match std::fs::read(path) {
            Ok(bytes) => match parse_file(&bytes) {
                Ok(file) => {
                    store.folders =
                        file.folders.iter().map(|f| folders::normalize(f)).filter(|f| !f.is_empty()).collect();
                    let mut seen = HashSet::new();
                    for mut site in file.sites {
                        site.secret = None;
                        site.folder = folders::normalize(&site.folder);
                        if site.id.trim().is_empty() || !seen.insert(site.id.clone()) {
                            site.id = new_site_id();
                            seen.insert(site.id.clone());
                        }
                        store.sites.push(site);
                    }
                }
                Err(e) => {
                    let aside = broken_copy_path(path);
                    let moved = std::fs::rename(path, &aside).is_ok();
                    let msg = if moved {
                        format!(
                            "The site list {} could not be read ({e}); it was moved to {} and Wherry started with an empty list",
                            path.display(),
                            aside.display()
                        )
                    } else {
                        format!(
                            "The site list {} could not be read ({e}); Wherry started with an empty list",
                            path.display()
                        )
                    };
                    store.warn(msg);
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                let msg = format!(
                    "The site list {} could not be read ({e}); changes in this session will not be saved so the file is not overwritten",
                    path.display()
                );
                store.save_blocked = Some(format!("{} could not be read when Wherry started ({e})", path.display()));
                store.warn(msg);
            }
        }
        store
    }

    pub fn save(&self) -> Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(reason) = &self.save_blocked {
            return Err(Error::Other(format!("the site list was not saved: {reason}")));
        }
        let session_only = self.state.lock().unwrap().session_only.clone();
        let sites = self
            .sites
            .iter()
            .map(|s| {
                let mut c = s.clone();
                c.secret = None;
                if session_only.contains(&c.id) && c.auth == AuthKind::Password {
                    c.auth = AuthKind::Ask;
                }
                c
            })
            .collect();
        let file = SitesFile { version: FILE_VERSION, folders: self.folders.iter().cloned().collect(), sites };
        let json =
            serde_json::to_vec_pretty(&file).map_err(|e| Error::Other(format!("encoding the site list: {e}")))?;
        atomic_write(path, &json)
    }

    pub fn find(&self, id_or_name: &str) -> Option<&Site> {
        self.sites.iter().find(|s| s.id == id_or_name).or_else(|| self.sites.iter().find(|s| s.name == id_or_name))
    }

    pub fn get(&self, id: &str) -> Option<&Site> {
        self.sites.iter().find(|s| s.id == id)
    }

    pub fn upsert(&mut self, site: Site) -> String {
        let mut site = site;
        if site.id.trim().is_empty() {
            site.id = new_site_id();
        }
        site.folder = folders::normalize(&site.folder);
        let secret = site.secret.take();
        let had_secret = self.sites.iter().find(|s| s.id == site.id).is_some_and(|s| uses_secret(s.auth))
            || self.state.lock().unwrap().cache.contains_key(&site.id);
        self.apply_secret(&site, secret, had_secret);
        let id = site.id.clone();
        match self.sites.iter_mut().find(|s| s.id == id) {
            Some(slot) => *slot = site,
            None => self.sites.push(site),
        }
        id
    }

    pub fn remove(&mut self, id: &str) {
        let had_secret = self.sites.iter().find(|s| s.id == id).is_some_and(|s| uses_secret(s.auth))
            || self.state.lock().unwrap().cache.contains_key(id);
        self.sites.retain(|s| s.id != id);
        if had_secret {
            self.forget_secret(id);
        }
    }

    pub fn with_secret(&self, site: &Site) -> Site {
        let mut out = site.clone();
        if out.secret.is_some() || !uses_secret(out.auth) || out.id.is_empty() {
            return out;
        }
        if let Some(s) = self.state.lock().unwrap().cache.get(&out.id) {
            out.secret = Some(s.clone());
            return out;
        }
        match self.secrets.get(&out.id) {
            Ok(Some(s)) => {
                let secret = Secret::new(s);
                self.state.lock().unwrap().cache.insert(out.id.clone(), secret.clone());
                out.secret = Some(secret);
            }
            Ok(None) => {
                if out.auth == AuthKind::Password {
                    out.auth = AuthKind::Ask;
                }
            }
            Err(e) => {
                self.note_store_error(&out.display_name(), "read", &e);
                if out.auth == AuthKind::Password {
                    out.auth = AuthKind::Ask;
                }
            }
        }
        out
    }

    pub fn take_warnings(&self) -> Vec<String> {
        std::mem::take(&mut self.state.lock().unwrap().warnings)
    }

    pub fn warn(&self, msg: impl Into<String>) {
        self.state.lock().unwrap().warnings.push(msg.into());
    }

    pub fn secret_store_description(&self) -> String {
        self.secrets.describe()
    }

    pub fn is_session_only(&self, id: &str) -> bool {
        self.state.lock().unwrap().session_only.contains(id)
    }

    pub fn has_cached_secret(&self, id: &str) -> bool {
        self.state.lock().unwrap().cache.contains_key(id)
    }

    pub fn folders(&self) -> Vec<String> {
        let mut all: BTreeSet<String> = BTreeSet::new();
        for f in self.folders.iter().chain(self.sites.iter().map(|s| &s.folder)) {
            for a in folders::ancestors(f) {
                all.insert(a);
            }
        }
        all.into_iter().collect()
    }

    pub fn explicit_folders(&self) -> Vec<String> {
        self.folders.iter().cloned().collect()
    }

    pub fn set_explicit_folders(&mut self, list: impl IntoIterator<Item = String>) {
        self.folders = list.into_iter().map(|f| folders::normalize(&f)).filter(|f| !f.is_empty()).collect();
    }

    pub fn add_folder(&mut self, path: &str) -> String {
        let path = folders::normalize(path);
        if !path.is_empty() {
            self.folders.insert(path.clone());
        }
        path
    }

    pub fn rename_folder(&mut self, from: &str, to: &str) {
        let from = folders::normalize(from);
        let to = folders::normalize(to);
        if from.is_empty() || from == to {
            return;
        }
        self.folders =
            self.folders.iter().map(|f| folders::reparent(f, &from, &to).unwrap_or_else(|| f.clone())).collect();
        if !to.is_empty() {
            self.folders.insert(to.clone());
        }
        for s in &mut self.sites {
            if let Some(p) = folders::reparent(&s.folder, &from, &to) {
                s.folder = p;
            }
        }
    }

    pub fn remove_folder(&mut self, path: &str) -> usize {
        let path = folders::normalize(path);
        if path.is_empty() {
            return 0;
        }
        self.folders.retain(|f| !folders::is_within(f, &path));
        let doomed: Vec<String> =
            self.sites.iter().filter(|s| folders::is_within(&s.folder, &path)).map(|s| s.id.clone()).collect();
        for id in &doomed {
            self.remove(id);
        }
        doomed.len()
    }

    pub fn move_site(&mut self, id: &str, folder: &str) -> bool {
        let folder = folders::normalize(folder);
        match self.sites.iter_mut().find(|s| s.id == id) {
            Some(s) => {
                s.folder = folder;
                true
            }
            None => false,
        }
    }

    fn apply_secret(&self, site: &Site, secret: Option<Secret>, had_secret: bool) {
        if !uses_secret(site.auth) {
            if had_secret {
                self.forget_secret(&site.id);
            }
            return;
        }
        match secret {
            Some(s) if !s.expose().is_empty() => self.store_secret(&site.id, &site.display_name(), s),
            Some(_) if had_secret => self.forget_secret(&site.id),
            _ => {}
        }
    }

    fn store_secret(&self, id: &str, name: &str, secret: Secret) {
        let result = self.secrets.set(id, secret.expose());
        let failed = result.is_err();
        {
            let mut st = self.state.lock().unwrap();
            st.cache.insert(id.to_string(), secret);
            if failed {
                st.session_only.insert(id.to_string());
            } else {
                st.session_only.remove(id);
            }
        }
        if let Err(e) = result {
            self.note_store_error(name, "save", &e);
        }
    }

    fn forget_secret(&self, id: &str) {
        {
            let mut st = self.state.lock().unwrap();
            st.cache.remove(id);
            st.session_only.remove(id);
        }
        if let Err(e) = self.secrets.delete(id) {
            self.note_store_error(id, "delete", &e);
        }
    }

    fn note_store_error(&self, name: &str, action: &str, e: &Error) {
        let mut st = self.state.lock().unwrap();
        if let Error::Unsupported(reason) = e {
            if !st.unavailable_warned {
                st.unavailable_warned = true;
                st.warnings.push(format!(
                    "The system keychain is not available ({reason}). Passwords are kept in memory for this session only and Wherry will ask for them next time."
                ));
            }
            return;
        }
        let msg = match action {
            "save" => format!(
                "The password for \"{name}\" could not be saved in the system keychain ({e}). It is kept in memory for this session only and Wherry will ask for it next time."
            ),
            "read" => {
                format!(
                    "The password for \"{name}\" could not be read from the system keychain ({e}); Wherry will ask for it."
                )
            }
            _ => format!("A stored password could not be deleted from the system keychain ({e})."),
        };
        st.warnings.push(msg);
    }
}

fn parse_file(bytes: &[u8]) -> std::result::Result<SitesFile, String> {
    match serde_json::from_slice::<SitesFile>(bytes) {
        Ok(f) => Ok(f),
        Err(e) => match serde_json::from_slice::<Vec<Site>>(bytes) {
            Ok(sites) => Ok(SitesFile { version: FILE_VERSION, folders: Vec::new(), sites }),
            Err(_) => Err(e.to_string()),
        },
    }
}

fn broken_copy_path(path: &Path) -> PathBuf {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "sites.json".into());
    path.with_file_name(format!("{name}.broken-{secs}"))
}

pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&dir)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "sites.json".into());
    let tmp = dir.join(format!(".{name}.{}.tmp", &new_site_id()[..12]));
    let result = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        #[cfg(unix)]
        {
            if let Ok(d) = std::fs::File::open(&dir) {
                let _ = d.sync_all();
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(Error::from)
}
