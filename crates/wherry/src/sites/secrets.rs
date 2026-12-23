use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use keyring_core::api::CredentialStore;
use wherry_core::{Error, Result};

use super::store::atomic_write;

pub const KEYCHAIN_SERVICE: &str = "Wherry";
pub const PASSWORD_FILE_NAME: &str = "passwords.bin";

const MAGIC: &[u8; 8] = b"WHERRYPW";
const FORMAT_VERSION: u8 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const PREFIX_LEN: usize = 8 + 1 + 3 * 4 + SALT_LEN;
const HEADER_LEN: usize = PREFIX_LEN + NONCE_LEN;
const TAG_LEN: usize = 16;
const MAX_M_KIB: u32 = 1024 * 1024;
const MAX_T: u32 = 16;
const MAX_P: u32 = 16;

const WRONG_PASSWORD: &str = "Wrong master password";
const DAMAGED: &str = "The saved password file is damaged";
const UNREADABLE: &str = "The saved password file could not be read";
const UNWRITABLE: &str = "The saved password file could not be written";
const LOCKED: &str = "the saved password file is locked";

pub trait SecretStore: Send + Sync {
    fn describe(&self) -> String;
    fn set(&self, account: &str, secret: &str) -> Result<()>;
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn delete(&self, account: &str) -> Result<()>;

    fn is_available(&self) -> bool {
        true
    }

    fn password_file(&self) -> Option<&FileSecretStore> {
        None
    }

    fn needs_unlock(&self) -> bool {
        false
    }
}

#[derive(Default)]
pub struct MemorySecretStore {
    items: Mutex<HashMap<String, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains(&self, account: &str) -> bool {
        self.items.lock().unwrap().contains_key(account)
    }

    pub fn accounts(&self) -> Vec<String> {
        let mut v: Vec<String> = self.items.lock().unwrap().keys().cloned().collect();
        v.sort();
        v
    }
}

impl SecretStore for MemorySecretStore {
    fn describe(&self) -> String {
        "memory".to_string()
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        self.items.lock().unwrap().insert(account.to_string(), secret.to_string());
        Ok(())
    }

    fn get(&self, account: &str) -> Result<Option<String>> {
        Ok(self.items.lock().unwrap().get(account).cloned())
    }

    fn delete(&self, account: &str) -> Result<()> {
        self.items.lock().unwrap().remove(account);
        Ok(())
    }
}

pub struct UnavailableSecretStore {
    reason: String,
}

impl UnavailableSecretStore {
    pub fn new(reason: impl Into<String>) -> Self {
        UnavailableSecretStore { reason: reason.into() }
    }
}

impl SecretStore for UnavailableSecretStore {
    fn is_available(&self) -> bool {
        false
    }

    fn describe(&self) -> String {
        format!("unavailable ({})", self.reason)
    }

    fn set(&self, _account: &str, _secret: &str) -> Result<()> {
        Err(Error::Unsupported(self.reason.clone()))
    }

    fn get(&self, _account: &str) -> Result<Option<String>> {
        Err(Error::Unsupported(self.reason.clone()))
    }

    fn delete(&self, _account: &str) -> Result<()> {
        Err(Error::Unsupported(self.reason.clone()))
    }
}

type StoreSlot = std::result::Result<Arc<CredentialStore>, String>;

pub struct KeyringSecretStore {
    service: String,
    store: OnceLock<StoreSlot>,
}

impl KeyringSecretStore {
    pub fn new(service: impl Into<String>) -> Self {
        KeyringSecretStore { service: service.into(), store: OnceLock::new() }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    pub fn available(&self) -> std::result::Result<(), String> {
        self.slot().as_ref().map(|_| ()).map_err(Clone::clone)
    }

    fn slot(&self) -> &StoreSlot {
        self.store.get_or_init(platform_store)
    }

    fn entry(&self, account: &str) -> Result<keyring_core::Entry> {
        let store = self.slot().as_ref().map_err(|e| Error::Unsupported(e.clone()))?;
        keyring_core::Entry::new_in_store(store, &self.service, account).map_err(map_keyring_error)
    }
}

impl SecretStore for KeyringSecretStore {
    fn is_available(&self) -> bool {
        self.available().is_ok()
    }

    fn describe(&self) -> String {
        format!("{} (service {})", platform_store_name(), self.service)
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        self.entry(account)?.set_password(secret).map_err(map_keyring_error)
    }

    fn get(&self, account: &str) -> Result<Option<String>> {
        match self.entry(account)?.get_password() {
            Ok(s) => Ok(Some(s)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_keyring_error(e)),
        }
    }

    fn delete(&self, account: &str) -> Result<()> {
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(e) => Err(map_keyring_error(e)),
        }
    }
}

fn map_keyring_error(e: keyring_core::Error) -> Error {
    let text = match &e {
        keyring_core::Error::BadEncoding(_) => "the stored password is not valid UTF-8",
        keyring_core::Error::BadDataFormat(_, _) => "the stored password is malformed",
        keyring_core::Error::NoStorageAccess(_) => "it is locked or access was refused",
        _ => "it reported an error",
    };
    Error::Other(format!("{}: {text}", platform_store_name()))
}

pub fn platform_store_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS Keychain"
    } else if cfg!(target_os = "windows") {
        "Windows Credential Manager"
    } else {
        "Secret Service"
    }
}

#[cfg(target_os = "macos")]
fn platform_store() -> StoreSlot {
    match apple_native_keyring_store::keychain::Store::new() {
        Ok(s) => Ok(s),
        Err(e) => Err(format!("macOS Keychain is not available: {e}")),
    }
}

#[cfg(target_os = "windows")]
fn platform_store() -> StoreSlot {
    match windows_native_keyring_store::Store::new() {
        Ok(s) => Ok(s),
        Err(e) => Err(format!("Windows Credential Manager is not available: {e}")),
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_store() -> StoreSlot {
    match zbus_secret_service_keyring_store::Store::new() {
        Ok(s) => Ok(s),
        Err(_) => Err("no Secret Service (GNOME Keyring or KWallet) answered on the session bus".to_string()),
    }
}

#[cfg(not(any(unix, windows)))]
fn platform_store() -> StoreSlot {
    Err("this platform has no supported keychain".to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KdfParams {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        KdfParams { m_kib: 64 * 1024, t: 3, p: 1 }
    }
}

struct Unlocked {
    prefix: [u8; PREFIX_LEN],
    cipher: XChaCha20Poly1305,
}

pub struct FileSecretStore {
    path: PathBuf,
    params: KdfParams,
    unlocked: Mutex<Option<Unlocked>>,
}

impl FileSecretStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        FileSecretStore::with_params(path, KdfParams::default())
    }

    pub fn with_params(path: impl Into<PathBuf>, params: KdfParams) -> Self {
        FileSecretStore { path: path.into(), params, unlocked: Mutex::new(None) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    pub fn is_unlocked(&self) -> bool {
        self.unlocked.lock().unwrap().is_some()
    }

    pub fn create(&self, master: &str) -> Result<()> {
        let mut slot = self.unlocked.lock().unwrap();
        if self.exists() {
            return Err(Error::Other("A saved password file already exists; restart Wherry to unlock it".into()));
        }
        let mut salt = [0u8; SALT_LEN];
        getrandom::fill(&mut salt).map_err(|_| Error::Other(UNWRITABLE.into()))?;
        let mut prefix = [0u8; PREFIX_LEN];
        prefix[..8].copy_from_slice(MAGIC);
        prefix[8] = FORMAT_VERSION;
        prefix[9..13].copy_from_slice(&self.params.m_kib.to_le_bytes());
        prefix[13..17].copy_from_slice(&self.params.t.to_le_bytes());
        prefix[17..21].copy_from_slice(&self.params.p.to_le_bytes());
        prefix[21..].copy_from_slice(&salt);
        let unlocked = Unlocked { prefix, cipher: derive(master, self.params, &salt)? };
        self.write(&unlocked, &HashMap::new())?;
        *slot = Some(unlocked);
        Ok(())
    }

    pub fn unlock(&self, master: &str) -> Result<()> {
        let mut slot = self.unlocked.lock().unwrap();
        let data = std::fs::read(&self.path).map_err(|_| Error::Other(UNREADABLE.into()))?;
        let (prefix, params) = parse_prefix(&data)?;
        let unlocked = Unlocked { prefix, cipher: derive(master, params, &prefix[21..])? };
        decrypt(&unlocked, &data)?;
        *slot = Some(unlocked);
        Ok(())
    }

    fn read(&self, unlocked: &Unlocked) -> Result<HashMap<String, String>> {
        let data = match std::fs::read(&self.path) {
            Ok(d) => d,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(HashMap::new()),
            Err(_) => return Err(Error::Other(UNREADABLE.into())),
        };
        let (prefix, _) = parse_prefix(&data)?;
        if prefix != unlocked.prefix {
            return Err(Error::Other("The saved password file was replaced; restart Wherry to unlock it".into()));
        }
        decrypt(unlocked, &data).map_err(|_| Error::Other(DAMAGED.into()))
    }

    fn write(&self, unlocked: &Unlocked, items: &HashMap<String, String>) -> Result<()> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| Error::Other(UNWRITABLE.into()))?;
        let mut out = Vec::with_capacity(HEADER_LEN);
        out.extend_from_slice(&unlocked.prefix);
        out.extend_from_slice(&nonce);
        let plain = serde_json::to_vec(items).map_err(|_| Error::Other(UNWRITABLE.into()))?;
        let sealed = unlocked
            .cipher
            .encrypt(&XNonce::from(nonce), Payload { msg: &plain, aad: &out })
            .map_err(|_| Error::Other(UNWRITABLE.into()))?;
        out.extend_from_slice(&sealed);
        atomic_write(&self.path, &out).map_err(|_| Error::Other(UNWRITABLE.into()))
    }

    fn update(&self, change: impl FnOnce(&mut HashMap<String, String>) -> bool) -> Result<()> {
        let slot = self.unlocked.lock().unwrap();
        let unlocked = slot.as_ref().ok_or_else(|| Error::Unsupported(LOCKED.into()))?;
        let mut items = self.read(unlocked)?;
        if change(&mut items) {
            self.write(unlocked, &items)?;
        }
        Ok(())
    }
}

fn parse_prefix(data: &[u8]) -> Result<([u8; PREFIX_LEN], KdfParams)> {
    let damaged = || Error::Other(DAMAGED.into());
    if data.len() < HEADER_LEN + TAG_LEN || &data[..8] != MAGIC {
        return Err(damaged());
    }
    if data[8] != FORMAT_VERSION {
        return Err(Error::Other("The saved password file was written by a different version of Wherry".into()));
    }
    let word = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let params = KdfParams { m_kib: word(9), t: word(13), p: word(17) };
    if params.m_kib > MAX_M_KIB || params.t > MAX_T || params.p > MAX_P {
        return Err(damaged());
    }
    let mut prefix = [0u8; PREFIX_LEN];
    prefix.copy_from_slice(&data[..PREFIX_LEN]);
    Ok((prefix, params))
}

fn derive(master: &str, params: KdfParams, salt: &[u8]) -> Result<XChaCha20Poly1305> {
    let failed = || Error::Other("The master password could not be processed".into());
    let argon = Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(params.m_kib, params.t, params.p, Some(32)).map_err(|_| Error::Other(DAMAGED.into()))?,
    );
    let mut key = [0u8; 32];
    argon.hash_password_into(master.as_bytes(), salt, &mut key).map_err(|_| failed())?;
    let cipher = XChaCha20Poly1305::new_from_slice(&key).map_err(|_| failed());
    key.fill(0);
    cipher
}

fn decrypt(unlocked: &Unlocked, data: &[u8]) -> Result<HashMap<String, String>> {
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&data[PREFIX_LEN..HEADER_LEN]);
    let plain = unlocked
        .cipher
        .decrypt(&XNonce::from(nonce), Payload { msg: &data[HEADER_LEN..], aad: &data[..HEADER_LEN] })
        .map_err(|_| Error::Other(WRONG_PASSWORD.into()))?;
    serde_json::from_slice(&plain).map_err(|_| Error::Other(DAMAGED.into()))
}

impl SecretStore for FileSecretStore {
    fn describe(&self) -> String {
        "encrypted password file".to_string()
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        self.update(|items| {
            items.insert(account.to_string(), secret.to_string());
            true
        })
    }

    fn get(&self, account: &str) -> Result<Option<String>> {
        let slot = self.unlocked.lock().unwrap();
        let unlocked = slot.as_ref().ok_or_else(|| Error::Unsupported(LOCKED.into()))?;
        Ok(self.read(unlocked)?.remove(account))
    }

    fn delete(&self, account: &str) -> Result<()> {
        self.update(|items| items.remove(account).is_some())
    }
}

pub struct LayeredSecretStore {
    keychain: Arc<dyn SecretStore>,
    file: FileSecretStore,
}

impl LayeredSecretStore {
    pub fn new(keychain: Arc<dyn SecretStore>, file: FileSecretStore) -> Self {
        LayeredSecretStore { keychain, file }
    }

    fn active(&self) -> &dyn SecretStore {
        if self.keychain.is_available() { self.keychain.as_ref() } else { &self.file }
    }
}

impl SecretStore for LayeredSecretStore {
    fn describe(&self) -> String {
        self.active().describe()
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        self.active().set(account, secret)
    }

    fn get(&self, account: &str) -> Result<Option<String>> {
        self.active().get(account)
    }

    fn delete(&self, account: &str) -> Result<()> {
        self.active().delete(account)
    }

    fn password_file(&self) -> Option<&FileSecretStore> {
        (!self.keychain.is_available()).then_some(&self.file)
    }

    fn needs_unlock(&self) -> bool {
        self.file.exists() && !self.file.is_unlocked() && !self.keychain.is_available()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sites::SiteStore;
    use wherry_core::{AuthKind, Protocol, Secret, Site};

    const FAST: KdfParams = KdfParams { m_kib: 64, t: 1, p: 1 };
    const MASTER: &str = "correct horse";
    const SECRET: &str = "s3cr3t-value-that-must-not-leak";

    fn file_in(dir: &Path) -> FileSecretStore {
        FileSecretStore::with_params(dir.join(PASSWORD_FILE_NAME), FAST)
    }

    fn layered(dir: &Path) -> Arc<LayeredSecretStore> {
        let keychain = Arc::new(UnavailableSecretStore::new("no keychain"));
        Arc::new(LayeredSecretStore::new(keychain, file_in(dir)))
    }

    fn site(name: &str) -> Site {
        Site {
            name: name.into(),
            protocol: Protocol::Sftp,
            host: "example.com".into(),
            auth: AuthKind::Password,
            secret: Some(Secret::new(SECRET.to_string())),
            ..Site::default()
        }
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle.as_bytes())
    }

    #[test]
    fn round_trip_across_two_instances() {
        let dir = tempfile::tempdir().unwrap();
        let first = file_in(dir.path());
        first.create(MASTER).unwrap();
        first.set("a", "one").unwrap();
        first.set("b", "two").unwrap();
        let second = file_in(dir.path());
        assert!(second.exists() && !second.is_unlocked());
        assert!(matches!(second.get("a"), Err(Error::Unsupported(_))));
        second.unlock(MASTER).unwrap();
        assert_eq!(second.get("a").unwrap().as_deref(), Some("one"));
        second.delete("a").unwrap();
        second.set("c", "three").unwrap();
        assert_eq!(first.get("a").unwrap(), None);
        assert_eq!(first.get("b").unwrap().as_deref(), Some("two"));
        assert_eq!(first.get("c").unwrap().as_deref(), Some("three"));
    }

    #[test]
    fn wrong_password_is_reported_plainly() {
        let dir = tempfile::tempdir().unwrap();
        file_in(dir.path()).create(MASTER).unwrap();
        let other = file_in(dir.path());
        assert_eq!(other.unlock("nope").unwrap_err().to_string(), WRONG_PASSWORD);
        assert!(!other.is_unlocked());
        other.unlock(MASTER).unwrap();
    }

    #[test]
    fn file_holds_no_plaintext_and_changes_nonce_on_every_write() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_in(dir.path());
        store.create(MASTER).unwrap();
        store.set("site-account", SECRET).unwrap();
        let first = std::fs::read(store.path()).unwrap();
        store.set("site-account", SECRET).unwrap();
        let second = std::fs::read(store.path()).unwrap();
        for data in [&first, &second] {
            assert!(!contains(data, SECRET));
            assert!(!contains(data, MASTER));
            assert!(!contains(data, "site-account"));
        }
        assert_eq!(first[..PREFIX_LEN], second[..PREFIX_LEN]);
        assert_ne!(first[PREFIX_LEN..HEADER_LEN], second[PREFIX_LEN..HEADER_LEN]);
    }

    #[test]
    fn damaged_file_gives_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_in(dir.path());
        store.create(MASTER).unwrap();
        let good = std::fs::read(store.path()).unwrap();
        let mut huge = good.clone();
        huge[9..13].copy_from_slice(&u32::MAX.to_le_bytes());
        for bad in [Vec::new(), b"not a password file".to_vec(), good[..HEADER_LEN].to_vec(), huge] {
            std::fs::write(store.path(), &bad).unwrap();
            assert_eq!(file_in(dir.path()).unlock(MASTER).unwrap_err().to_string(), DAMAGED);
            assert_eq!(store.get("a").unwrap_err().to_string(), DAMAGED);
            assert_eq!(store.set("a", "x").unwrap_err().to_string(), DAMAGED);
            assert_eq!(std::fs::read(store.path()).unwrap(), bad);
        }
    }

    #[test]
    fn writes_leave_no_temp_file_and_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_in(dir.path());
        store.create(MASTER).unwrap();
        store.set("a", "one").unwrap();
        store.delete("a").unwrap();
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from(PASSWORD_FILE_NAME)]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(store.path()).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn create_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        file_in(dir.path()).create(MASTER).unwrap();
        assert!(file_in(dir.path()).create("another").is_err());
        file_in(dir.path()).unlock(MASTER).unwrap();
    }

    #[test]
    fn layered_prefers_an_available_keychain() {
        let dir = tempfile::tempdir().unwrap();
        let keychain = Arc::new(MemorySecretStore::new());
        let store = LayeredSecretStore::new(keychain.clone(), file_in(dir.path()));
        store.set("a", "one").unwrap();
        assert!(keychain.contains("a"));
        assert!(store.password_file().is_none());
        assert!(!store.needs_unlock());
        assert!(!dir.path().join(PASSWORD_FILE_NAME).exists());
    }

    #[test]
    fn layered_falls_back_to_memory_then_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sites.json");
        let mut store = SiteStore::load_with(&path, layered(dir.path()));
        assert!(!store.needs_unlock());
        let id = store.upsert(site("A"));
        assert!(store.take_setup_request());
        assert!(!store.take_setup_request());
        assert!(store.take_warnings().is_empty());
        assert!(store.is_session_only(&id));
        store.save().unwrap();
        assert_eq!(SiteStore::load_with(&path, layered(dir.path())).get(&id).unwrap().auth, AuthKind::Ask);

        store.create_password_file(MASTER).unwrap();
        assert!(!store.is_session_only(&id));

        let next = SiteStore::load_with(&path, layered(dir.path()));
        assert_eq!(next.get(&id).unwrap().auth, AuthKind::Password);
        assert!(next.needs_unlock());
        assert_eq!(next.with_secret(next.get(&id).unwrap()).auth, AuthKind::Ask);
        assert_eq!(next.unlock_password_file("nope").unwrap_err().to_string(), WRONG_PASSWORD);
        next.unlock_password_file(MASTER).unwrap();
        assert!(!next.needs_unlock());
        assert_eq!(next.with_secret(next.get(&id).unwrap()).secret_str(), Some(SECRET));
    }

    #[test]
    fn declining_keeps_the_session_only_and_is_not_offered_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SiteStore::in_memory_with(layered(dir.path()));
        let id = store.upsert(site("A"));
        assert!(store.take_setup_request());
        store.decline_password_file();
        let warnings = store.take_warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("this session only"));
        store.upsert(site("B"));
        assert!(!store.take_setup_request());
        assert!(store.take_warnings().is_empty());
        assert_eq!(store.with_secret(store.get(&id).unwrap()).secret_str(), Some(SECRET));
        assert!(!dir.path().join(PASSWORD_FILE_NAME).exists());
    }

    #[test]
    fn changes_made_while_locked_reach_the_file_after_unlock() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_in(dir.path());
        file.create(MASTER).unwrap();
        file.set("gone", SECRET).unwrap();
        let mut store = SiteStore::in_memory_with(layered(dir.path()));
        store.sites.push(Site { id: "gone".into(), secret: None, ..site("Gone") });
        store.remove("gone");
        let id = store.upsert(site("New"));
        assert!(!store.take_setup_request());
        let warnings = store.take_warnings();
        assert!(warnings.iter().all(|w| w.contains("locked")), "{warnings:?}");
        store.unlock_password_file(MASTER).unwrap();
        assert_eq!(file.get("gone").unwrap(), None);
        assert_eq!(file.get(&id).unwrap().as_deref(), Some(SECRET));
    }
}
