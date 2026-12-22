use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use keyring_core::api::CredentialStore;
use wherry_core::{Error, Result};

pub const KEYCHAIN_SERVICE: &str = "Wherry";

pub trait SecretStore: Send + Sync {
    fn describe(&self) -> String;
    fn set(&self, account: &str, secret: &str) -> Result<()>;
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn delete(&self, account: &str) -> Result<()>;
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
        keyring_core::Error::BadEncoding(_) => "the stored password is not valid UTF-8".to_string(),
        keyring_core::Error::BadDataFormat(_, _) => "the stored password is malformed".to_string(),
        keyring_core::Error::NoStorageAccess(err) => format!("no access to the keychain: {err}"),
        other => other.to_string(),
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
        Err(e) => Err(format!("no Secret Service (GNOME Keyring or KWallet) on the session bus: {e}")),
    }
}

#[cfg(not(any(unix, windows)))]
fn platform_store() -> StoreSlot {
    Err("this platform has no supported keychain".to_string())
}
