use std::sync::Arc;

use wherry_app::sites::store::{SECRET_STORE_ENV, atomic_write, uses_secret};
use wherry_app::sites::{MemorySecretStore, SecretStore, SiteStore, UnavailableSecretStore, new_site_id};
use wherry_core::{AuthKind, Protocol, S3UrlStyle, Secret, Site};

const SECRET: &str = "Pa55-w0rd-NEVER-ON-DISK";

fn site(name: &str, folder: &str, secret: Option<&str>) -> Site {
    Site {
        name: name.to_string(),
        folder: folder.to_string(),
        protocol: Protocol::Sftp,
        host: format!("{}.example", name.to_lowercase().replace(' ', "-")),
        user: "bob".to_string(),
        auth: AuthKind::Password,
        secret: secret.map(Secret::new),
        ..Site::default()
    }
}

fn mem_store(path: &std::path::Path) -> (SiteStore, Arc<MemorySecretStore>) {
    let secrets = Arc::new(MemorySecretStore::new());
    (SiteStore::load_with(path, secrets.clone()), secrets)
}

#[test]
fn upsert_assigns_random_ids_and_keeps_existing_ones() {
    let mut store = SiteStore::in_memory();
    let a = store.upsert(site("A", "", None));
    let b = store.upsert(site("B", "", None));
    assert_eq!(a.len(), 32);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
    let mut again = store.get(&a).unwrap().clone();
    again.host = "changed.example".into();
    assert_eq!(store.upsert(again), a);
    assert_eq!(store.sites.len(), 2);
    assert_eq!(store.get(&a).unwrap().host, "changed.example");
    let ids: std::collections::HashSet<String> = (0..1000).map(|_| new_site_id()).collect();
    assert_eq!(ids.len(), 1000);
}

#[test]
fn secrets_go_to_the_secret_store_and_never_to_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cfg").join("sites.json");
    let (mut store, secrets) = mem_store(&path);
    let id = store.upsert(site("Prod", "Work", Some(SECRET)));
    let mut s3 = site("Bucket", "Work/Cloud", Some("s3-secret-key-ALSO-SECRET"));
    s3.protocol = Protocol::S3;
    s3.s3_region = "eu-central-1".into();
    s3.s3_url_style = S3UrlStyle::Path;
    let s3_id = store.upsert(s3);
    store.save().unwrap();
    assert!(store.sites.iter().all(|s| s.secret.is_none()));
    assert_eq!(secrets.get(&id).unwrap().as_deref(), Some(SECRET));
    assert_eq!(secrets.get(&s3_id).unwrap().as_deref(), Some("s3-secret-key-ALSO-SECRET"));
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains(SECRET), "secret leaked into {raw}");
    assert!(!raw.contains("ALSO-SECRET"));
    assert!(!raw.to_lowercase().contains("secret\""), "no secret field expected: {raw}");
    for entry in std::fs::read_dir(path.parent().unwrap()).unwrap() {
        let p = entry.unwrap().path();
        let bytes = std::fs::read(&p).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(SECRET), "secret found in {}", p.display());
    }
    let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["sites.json".to_string()], "temporary files left behind");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn reload_round_trips_every_field() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sites.json");
    let (mut store, secrets) = mem_store(&path);
    let mut s = site("Everything", "Work/Clients/Acme", Some(SECRET));
    s.port = 2222;
    s.remote_dir = "/var/www".into();
    s.local_dir = "/home/me/www".into();
    s.comments = "Line one\nLine two, «юнікод»".into();
    s.key_file = Some("/home/me/.ssh/id_ed25519".into());
    let id = store.upsert(s);
    store.add_folder("Empty/Nested");
    store.save().unwrap();
    let again = SiteStore::load_with(&path, secrets.clone());
    assert!(again.take_warnings().is_empty());
    let loaded = again.get(&id).unwrap().clone();
    let mut expected = store.get(&id).unwrap().clone();
    expected.secret = None;
    assert_eq!(loaded, expected);
    assert_eq!(again.folders(), vec!["Empty", "Empty/Nested", "Work", "Work/Clients", "Work/Clients/Acme"]);
    let with = again.with_secret(&loaded);
    assert_eq!(with.secret_str(), Some(SECRET));
    assert_eq!(with.auth, AuthKind::Password);
}

#[test]
fn with_secret_returns_a_clone_and_asks_when_nothing_is_stored() {
    let mut store = SiteStore::in_memory();
    let id = store.upsert(site("NoPw", "", None));
    let stored = store.get(&id).unwrap().clone();
    let loaded = store.with_secret(&stored);
    assert!(loaded.secret.is_none());
    assert_eq!(loaded.auth, AuthKind::Ask);
    assert_eq!(store.get(&id).unwrap().auth, AuthKind::Password);
    let mut anon = site("Anon", "", None);
    anon.protocol = Protocol::Ftp;
    anon.auth = AuthKind::Anonymous;
    let anon_id = store.upsert(anon);
    let a = store.with_secret(store.get(&anon_id).unwrap());
    assert_eq!(a.auth, AuthKind::Anonymous);
    let explicit = Site { secret: Some(Secret::new("given")), ..stored.clone() };
    assert_eq!(store.with_secret(&explicit).secret_str(), Some("given"));
}

#[test]
fn updating_without_a_secret_keeps_the_stored_one_and_auth_changes_drop_it() {
    let secrets = Arc::new(MemorySecretStore::new());
    let mut store = SiteStore::in_memory_with(secrets.clone());
    let id = store.upsert(site("Keep", "", Some(SECRET)));
    let mut edit = store.get(&id).unwrap().clone();
    edit.host = "other.example".into();
    store.upsert(edit.clone());
    assert_eq!(secrets.get(&id).unwrap().as_deref(), Some(SECRET));
    edit.secret = Some(Secret::new("new-one"));
    store.upsert(edit.clone());
    assert_eq!(secrets.get(&id).unwrap().as_deref(), Some("new-one"));
    edit.secret = None;
    edit.auth = AuthKind::Ask;
    store.upsert(edit.clone());
    assert!(!secrets.contains(&id));
    let fresh = store.with_secret(store.get(&id).unwrap());
    assert!(fresh.secret.is_none());
    edit.auth = AuthKind::Password;
    edit.secret = Some(Secret::new("back"));
    store.upsert(edit.clone());
    edit.secret = Some(Secret::new(""));
    store.upsert(edit);
    assert!(!secrets.contains(&id));
}

#[test]
fn remove_deletes_the_secret() {
    let secrets = Arc::new(MemorySecretStore::new());
    let mut store = SiteStore::in_memory_with(secrets.clone());
    let a = store.upsert(site("A", "", Some("a-secret")));
    let b = store.upsert(site("B", "", Some("b-secret")));
    assert_eq!(secrets.len(), 2);
    store.remove(&a);
    assert!(store.get(&a).is_none());
    assert!(!secrets.contains(&a));
    assert!(secrets.contains(&b));
    store.remove("no-such-id");
    assert_eq!(store.sites.len(), 1);
}

#[test]
fn unavailable_keychain_keeps_secrets_in_memory_and_asks_next_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sites.json");
    let mut store =
        SiteStore::load_with(&path, Arc::new(UnavailableSecretStore::new("no Secret Service on the session bus")));
    let a = store.upsert(site("A", "", Some(SECRET)));
    let b = store.upsert(site("B", "", Some("second-secret")));
    let warnings = store.take_warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("not available"));
    assert!(warnings[0].contains("no Secret Service"));
    assert!(!warnings[0].contains(SECRET));
    assert!(store.take_warnings().is_empty());
    assert!(store.is_session_only(&a));
    let live = store.with_secret(store.get(&a).unwrap());
    assert_eq!(live.secret_str(), Some(SECRET));
    assert_eq!(live.auth, AuthKind::Password);
    assert_eq!(store.get(&b).unwrap().auth, AuthKind::Password);
    store.save().unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains(SECRET));
    assert!(!raw.contains("second-secret"));
    let next = SiteStore::load_with(&path, Arc::new(UnavailableSecretStore::new("still none")));
    assert_eq!(next.get(&a).unwrap().auth, AuthKind::Ask);
    assert_eq!(next.get(&b).unwrap().auth, AuthKind::Ask);
    let loaded = next.with_secret(next.get(&a).unwrap());
    assert!(loaded.secret.is_none());
    assert_eq!(loaded.auth, AuthKind::Ask);
}

struct FlakyStore {
    inner: MemorySecretStore,
}

impl SecretStore for FlakyStore {
    fn describe(&self) -> String {
        "flaky".into()
    }
    fn set(&self, account: &str, secret: &str) -> wherry_core::Result<()> {
        if secret.contains("reject") {
            return Err(wherry_core::Error::Other("user denied keychain access".into()));
        }
        self.inner.set(account, secret)
    }
    fn get(&self, account: &str) -> wherry_core::Result<Option<String>> {
        if account.starts_with("locked") {
            return Err(wherry_core::Error::Other("keychain locked".into()));
        }
        self.inner.get(account)
    }
    fn delete(&self, account: &str) -> wherry_core::Result<()> {
        self.inner.delete(account)
    }
}

#[test]
fn keychain_errors_become_warnings_per_site() {
    let mut store = SiteStore::in_memory_with(Arc::new(FlakyStore { inner: MemorySecretStore::new() }));
    let ok = store.upsert(site("Fine", "", Some("fine-secret")));
    let bad = store.upsert(site("Denied", "", Some("please-reject-me")));
    let warnings = store.take_warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("\"Denied\""));
    assert!(warnings[0].contains("user denied keychain access"));
    assert!(!warnings[0].contains("please-reject-me"));
    assert!(!store.is_session_only(&ok));
    assert!(store.is_session_only(&bad));
    let mut locked = site("Locked", "", None);
    locked.id = "locked-1".into();
    store.upsert(locked);
    let l = store.with_secret(store.get("locked-1").unwrap());
    assert_eq!(l.auth, AuthKind::Ask);
    let w = store.take_warnings();
    assert_eq!(w.len(), 1);
    assert!(w[0].contains("keychain locked"));
}

#[test]
fn broken_site_file_is_moved_aside_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sites.json");
    std::fs::write(&path, "{ this is not json").unwrap();
    let (mut store, _) = mem_store(&path);
    let w = store.take_warnings();
    assert_eq!(w.len(), 1);
    assert!(w[0].contains("could not be read"));
    assert!(store.sites.is_empty());
    let aside: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("sites.json.broken-"))
        .collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(std::fs::read_to_string(dir.path().join(&aside[0])).unwrap(), "{ this is not json");
    store.upsert(site("New", "", None));
    store.save().unwrap();
    assert!(SiteStore::load_with(&path, Arc::new(MemorySecretStore::new())).find("New").is_some());
}

#[test]
fn unreadable_site_file_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sites.json");
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("keep"), "x").unwrap();
    let (mut store, _) = mem_store(&path);
    let w = store.take_warnings();
    assert_eq!(w.len(), 1);
    assert!(w[0].contains("will not be saved"));
    store.upsert(site("New", "", None));
    let err = store.save().unwrap_err().to_string();
    assert!(err.contains("not saved"), "{err}");
    assert!(path.is_dir());
    assert_eq!(std::fs::read_to_string(path.join("keep")).unwrap(), "x");
}

#[test]
fn missing_file_is_an_empty_store_and_legacy_array_loads() {
    let dir = tempfile::tempdir().unwrap();
    let (store, _) = mem_store(&dir.path().join("none.json"));
    assert!(store.sites.is_empty());
    assert!(store.take_warnings().is_empty());
    let legacy = dir.path().join("legacy.json");
    std::fs::write(&legacy, r#"[{"name":"Old","host":"old.example","protocol":"Ftp","folder":"/A//B/"},{"id":"x","name":"Dup1"},{"id":"x","name":"Dup2"}]"#).unwrap();
    let (store, _) = mem_store(&legacy);
    assert_eq!(store.sites.len(), 3);
    let old = store.find("Old").unwrap();
    assert_eq!(old.folder, "A/B");
    assert_eq!(old.protocol, Protocol::Ftp);
    assert_eq!(old.id.len(), 32);
    assert_ne!(store.find("Dup1").unwrap().id, store.find("Dup2").unwrap().id);
}

#[test]
fn folders_rename_move_and_remove() {
    let secrets = Arc::new(MemorySecretStore::new());
    let mut store = SiteStore::in_memory_with(secrets.clone());
    let a = store.upsert(site("A", "Work/Clients/Acme", Some("sa")));
    let b = store.upsert(site("B", "Work", None));
    let c = store.upsert(site("C", "", None));
    store.add_folder("/Work//Empty/");
    assert_eq!(store.folders(), vec!["Work", "Work/Clients", "Work/Clients/Acme", "Work/Empty"]);
    store.rename_folder("Work/Clients", "Work/Customers");
    assert_eq!(store.get(&a).unwrap().folder, "Work/Customers/Acme");
    assert_eq!(store.get(&b).unwrap().folder, "Work");
    store.rename_folder("Work", "Job");
    assert_eq!(store.folders(), vec!["Job", "Job/Customers", "Job/Customers/Acme", "Job/Empty"]);
    assert!(store.move_site(&c, "Job/Empty"));
    assert_eq!(store.get(&c).unwrap().folder, "Job/Empty");
    assert_eq!(store.remove_folder("Job/Customers"), 1);
    assert!(store.get(&a).is_none());
    assert!(!secrets.contains(&a));
    assert_eq!(store.folders(), vec!["Job", "Job/Empty"]);
    assert_eq!(store.remove_folder(""), 0);
}

#[test]
fn find_prefers_ids_over_names() {
    let mut store = SiteStore::in_memory();
    let mut a = site("first", "", None);
    a.id = "second".into();
    store.upsert(a);
    let mut b = site("second", "", None);
    b.id = "other".into();
    store.upsert(b);
    assert_eq!(store.find("second").unwrap().name, "first");
    assert_eq!(store.find("first").unwrap().id, "second");
    assert!(store.find("nope").is_none());
}

#[test]
fn atomic_write_replaces_whole_files() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("deep").join("file.json");
    atomic_write(&p, b"first version, long content").unwrap();
    atomic_write(&p, b"second").unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"second");
    assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn memory_env_switch_and_auth_helpers() {
    assert_eq!(SECRET_STORE_ENV, "WHERRY_SECRET_STORE");
    assert!(uses_secret(AuthKind::Password));
    assert!(uses_secret(AuthKind::KeyFile));
    assert!(!uses_secret(AuthKind::Ask));
    assert!(!uses_secret(AuthKind::Agent));
    assert!(!uses_secret(AuthKind::Anonymous));
    let store = SiteStore::in_memory();
    assert_eq!(store.secret_store_description(), "memory");
    assert!(format!("{store:?}").contains("SiteStore"));
}
