use std::path::{Path, PathBuf};
use std::sync::Arc;

use wherry_app::sites::filezilla::{
    decode_server_path, filezilla_candidate_paths, parse_sitemanager, protocol_from_number,
};
use wherry_app::sites::{MemorySecretStore, SecretStore, SiteStore, import_filezilla_file};
use wherry_core::{AuthKind, FtpMode, Protocol, Site};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/filezilla").join(name)
}

fn memory_store() -> (SiteStore, Arc<MemorySecretStore>) {
    let secrets = Arc::new(MemorySecretStore::new());
    (SiteStore::in_memory_with(secrets.clone()), secrets)
}

fn by_name<'a>(store: &'a SiteStore, name: &str) -> &'a Site {
    store.sites.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("site {name} not imported"))
}

const UNICODE_FOLDER: &str = "Логін \u{2215} ログイン 🚀";

#[test]
fn full_fixture_imports_supported_sites_and_skips_the_rest() {
    let (mut store, secrets) = memory_store();
    let report = import_filezilla_file(&fixture("sitemanager-full.xml"), &mut store).unwrap();
    assert_eq!(report.imported, 15, "{report:#?}");
    assert_eq!(report.updated, 0);
    assert_eq!(report.ids.len(), 15);
    assert_eq!(store.sites.len(), 15);
    assert_eq!(report.skipped.len(), 21, "{:#?}", report.skipped);
    for label in [
        "HTTP",
        "HTTPS",
        "Storj (legacy API key)",
        "Microsoft Azure File Storage",
        "Microsoft Azure Blob Storage",
        "OpenStack Swift",
        "Google Cloud Storage",
        "Google Drive",
        "Dropbox",
        "Microsoft OneDrive",
        "Backblaze B2",
        "Box",
        "Rackspace Cloud Storage",
        "Storj",
        "S3 via IAM Identity Center",
        "Google Cloud Storage with a service account",
        "Cloudflare R2",
    ] {
        let wanted = format!("{label} is not supported by Wherry");
        assert!(
            report.skipped.iter().any(|s| s.starts_with("Cloud services/") && s.ends_with(&wanted)),
            "missing skip for {label}"
        );
    }
    let skip_text = report.skipped.join("\n");
    assert!(skip_text.contains(&format!("{UNICODE_FOLDER}/Unknown logon: unknown logon type 9")));
    assert!(skip_text.contains("Port out of range: invalid port \"70000\""));
    assert!(skip_text.contains("No host: the site has no host"));
    assert!(skip_text.contains("Future protocol: unknown FileZilla protocol number 99"));
    assert_eq!(
        store.folders(),
        vec!["Cloud services", "Empty folder", "Work", "Work/Clients", "Work/Clients/Acme", UNICODE_FOLDER]
    );
    assert_eq!(secrets.len(), 6, "{:?}", secrets.accounts());
}

#[test]
fn every_supported_protocol_number_maps() {
    let expected = [
        (0, Protocol::Ftp),
        (1, Protocol::Sftp),
        (3, Protocol::Ftps),
        (4, Protocol::Ftpes),
        (6, Protocol::Ftp),
        (7, Protocol::S3),
        (9, Protocol::WebDavs),
        (19, Protocol::WebDav),
    ];
    for (n, p) in expected {
        assert_eq!(protocol_from_number(n), Ok(p), "protocol {n}");
    }
    for n in [2, 5, 8, 10, 11, 12, 13, 14, 15, 16, 17, 18, 20, 21, 22, 23, 24] {
        let e = protocol_from_number(n).unwrap_err();
        assert!(e.ends_with("is not supported by Wherry"), "{n}: {e}");
    }
    assert_eq!(protocol_from_number(25).unwrap_err(), "unknown FileZilla protocol number 25");
    assert!(protocol_from_number(-1).is_err());
}

#[test]
fn site_fields_are_mapped() {
    let (mut store, secrets) = memory_store();
    import_filezilla_file(&fixture("sitemanager-full.xml"), &mut store).unwrap();
    let secret_of = |s: &Site| secrets.get(&s.id).unwrap();

    let root = by_name(&store, "Plain FTP at root");
    assert_eq!(root.folder, "");
    assert_eq!(root.protocol, Protocol::Ftp);
    assert_eq!((root.host.as_str(), root.port), ("ftp.root.example", 21));
    assert_eq!(root.user, "alice");
    assert_eq!(root.auth, AuthKind::Password);
    assert_eq!(secret_of(root).as_deref(), Some("alice-pw"));
    assert_eq!(root.ftp_mode, FtpMode::Active);
    assert_eq!(root.comments, "Root level site");
    assert_eq!(root.local_dir, "/home/alice/www");
    assert_eq!(root.remote_dir, "/www");

    let build = by_name(&store, "Build box");
    assert_eq!(build.folder, "Work");
    assert_eq!(build.protocol, Protocol::Sftp);
    assert_eq!(build.port, 2222);
    assert_eq!(build.auth, AuthKind::KeyFile);
    assert_eq!(build.key_file.as_deref(), Some(Path::new("/home/bob/.ssh/id_ed25519")));
    assert_eq!(build.remote_dir, "/home/bob");
    assert_eq!(secret_of(build), None);

    let ftps = by_name(&store, "Acme implicit FTPS");
    assert_eq!(ftps.folder, "Work/Clients/Acme");
    assert_eq!(ftps.protocol, Protocol::Ftps);
    assert_eq!(ftps.port, 990);
    assert_eq!(secret_of(ftps).as_deref(), Some("acme pass with spaces"));
    assert_eq!(ftps.ftp_mode, FtpMode::Passive);
    assert_eq!(ftps.comments, "Two lines\nof comments");
    assert_eq!(ftps.local_dir, "C:\\Users\\acme\\site");
    assert_eq!(ftps.remote_dir, "/public/html");

    let acct = by_name(&store, "Acme explicit FTPS with account");
    assert_eq!(acct.protocol, Protocol::Ftpes);
    assert_eq!(acct.auth, AuthKind::Password);
    assert_eq!(secret_of(acct).as_deref(), Some("acct-pw"));

    let anon = by_name(&store, "Legacy anonymous FTP");
    assert_eq!(anon.folder, "Work/Clients");
    assert_eq!(anon.protocol, Protocol::Ftp);
    assert_eq!(anon.auth, AuthKind::Anonymous);
    assert_eq!(anon.user, "");

    let s3 = by_name(&store, "Work backups");
    assert_eq!(s3.protocol, Protocol::S3);
    assert_eq!(s3.s3_region, "eu-west-1");
    assert_eq!(s3.user, "AKIAFIXTUREKEY0001");
    assert_eq!(secret_of(s3).as_deref(), Some("fixture/secret+key="));
    assert_eq!(s3.remote_dir, "/backups");

    let dav = by_name(&store, "Сервер Київ");
    assert_eq!(dav.folder, UNICODE_FOLDER);
    assert_eq!(dav.protocol, Protocol::WebDavs);
    assert_eq!(dav.auth, AuthKind::Ask);
    assert_eq!(dav.user, "оля");
    assert_eq!(dav.remote_dir, "/Документи/データ/🚀");

    let plain_dav = by_name(&store, "Plain WebDAV interactive");
    assert_eq!(plain_dav.protocol, Protocol::WebDav);
    assert_eq!(plain_dav.port, 8080);
    assert_eq!(plain_dav.auth, AuthKind::Ask);

    let locked = by_name(&store, "Master password site");
    assert_eq!(locked.auth, AuthKind::Ask);
    assert_eq!(secret_of(locked), None);

    let ancient = by_name(&store, "Ancient plain password");
    assert_eq!(ancient.auth, AuthKind::Password);
    assert_eq!(secret_of(ancient).as_deref(), Some("plain & simple"));

    let profile = by_name(&store, "S3 with profile");
    assert_eq!(profile.auth, AuthKind::Ask);
    assert_eq!(profile.s3_region, "us-east-1");

    assert_eq!(by_name(&store, "SFTP with ADC logon").auth, AuthKind::Ask);

    let uni = by_name(&store, "Unicode password");
    assert_eq!(uni.user, "фрося");
    assert_eq!(secret_of(uni).as_deref(), Some("пароль-🔑-パス"));

    let odd = by_name(&store, "Odd encoding");
    assert_eq!(odd.auth, AuthKind::Ask);
    assert_eq!(secret_of(odd), None);

    let bad = by_name(&store, "Bad remote dir");
    assert_eq!(bad.remote_dir, "");
}

#[test]
fn warnings_name_the_sites_and_never_contain_passwords() {
    let (mut store, _) = memory_store();
    let report = import_filezilla_file(&fixture("sitemanager-full.xml"), &mut store).unwrap();
    let all = report.warnings.join("\n");
    assert!(all.contains("1 site has a password protected by a FileZilla master password"), "{all}");
    assert!(all.contains(&format!("{UNICODE_FOLDER}/Master password site")));
    assert!(all.contains("Acme explicit FTPS with account: the FTP account (ACCT) value is not supported"));
    assert!(all.contains("S3 with profile: uses an AWS credentials profile"));
    assert!(all.contains("SFTP with ADC logon: uses Google application default credentials"));
    assert!(all.contains("Odd encoding: the password uses an unknown encoding \"rot13\""));
    assert!(all.contains("Bad remote dir: the default remote directory could not be read"));
    for secret in [
        "alice-pw",
        "acme pass",
        "acct-pw",
        "fixture/secret",
        "plain & simple",
        "пароль",
        "frperg",
        "QXV0aG9yZWRGaXh0dXJl",
    ] {
        assert!(!all.contains(secret), "warning leaks {secret}");
        assert!(!report.skipped.join("\n").contains(secret), "skip list leaks {secret}");
    }
}

#[test]
fn reimport_updates_instead_of_duplicating() {
    let (mut store, secrets) = memory_store();
    let first = import_filezilla_file(&fixture("sitemanager-full.xml"), &mut store).unwrap();
    let ids_before: Vec<String> = store.sites.iter().map(|s| s.id.clone()).collect();
    let mut edited = by_name(&store, "Build box").clone();
    edited.comments = "changed locally".into();
    store.upsert(edited);
    let second = import_filezilla_file(&fixture("sitemanager-full.xml"), &mut store).unwrap();
    assert_eq!(second.imported, first.imported);
    assert_eq!(second.updated, 15);
    assert_eq!(store.sites.len(), 15);
    let ids_after: Vec<String> = store.sites.iter().map(|s| s.id.clone()).collect();
    assert_eq!(ids_before, ids_after);
    assert_eq!(by_name(&store, "Build box").comments, "");
    assert_eq!(secrets.len(), 6);
}

#[test]
fn reimport_keeps_a_known_password_when_the_file_has_only_an_encrypted_one() {
    let (mut store, secrets) = memory_store();
    import_filezilla_file(&fixture("sitemanager-full.xml"), &mut store).unwrap();
    let mut locked = by_name(&store, "Master password site").clone();
    locked.auth = AuthKind::Password;
    locked.secret = Some(wherry_core::Secret::new("typed-by-user"));
    let id = store.upsert(locked);
    import_filezilla_file(&fixture("sitemanager-full.xml"), &mut store).unwrap();
    assert_eq!(store.get(&id).unwrap().auth, AuthKind::Password);
    assert_eq!(secrets.get(&id).unwrap().as_deref(), Some("typed-by-user"));
}

#[test]
fn import_saves_the_store_without_passwords() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sites.json");
    let secrets = Arc::new(MemorySecretStore::new());
    let mut store = SiteStore::load_with(&path, secrets.clone());
    import_filezilla_file(&fixture("sitemanager-full.xml"), &mut store).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("Сервер Київ"));
    for secret in [
        "alice-pw",
        "YWxpY2UtcHc=",
        "acme pass with spaces",
        "acct-pw",
        "fixture/secret+key=",
        "plain & simple",
        "пароль-🔑-パス",
    ] {
        assert!(!raw.contains(secret), "{secret} written to disk");
    }
    let reloaded = SiteStore::load_with(&path, secrets);
    assert_eq!(reloaded.sites.len(), 15);
    let root = reloaded.find("Plain FTP at root").unwrap().clone();
    assert_eq!(reloaded.with_secret(&root).secret_str(), Some("alice-pw"));
}

#[test]
fn old_format_with_plain_passwords_and_names_as_text() {
    let (mut store, secrets) = memory_store();
    let report = import_filezilla_file(&fixture("sitemanager-old.xml"), &mut store).unwrap();
    assert_eq!(report.imported, 2, "{report:#?}");
    assert!(report.skipped.is_empty());
    let a = by_name(&store, "Old style name");
    assert_eq!(a.folder, "");
    assert_eq!(a.remote_dir, "/pub");
    assert_eq!(secrets.get(&a.id).unwrap().as_deref(), Some("legacy-plain"));
    let b = by_name(&store, "Second old site");
    assert_eq!(b.folder, "Nested/Deeper");
    assert_eq!(b.port, 2121);
    assert_eq!(secrets.get(&b.id).unwrap().as_deref(), Some("second"));
}

#[test]
fn broken_and_foreign_files_are_errors() {
    let (mut store, _) = memory_store();
    let e = import_filezilla_file(&fixture("sitemanager-broken.xml"), &mut store).unwrap_err();
    assert!(e.to_string().contains("not a valid FileZilla site manager file"), "{e}");
    let e = import_filezilla_file(&fixture("not-filezilla.xml"), &mut store).unwrap_err();
    assert!(e.to_string().contains("<WinSCPSessions>"), "{e}");
    let e = import_filezilla_file(&fixture("does-not-exist.xml"), &mut store).unwrap_err();
    assert!(e.is_not_found(), "{e}");
    assert!(store.sites.is_empty());
    let report = import_filezilla_file(&fixture("no-servers.xml"), &mut store).unwrap();
    assert_eq!(report.imported, 0);
    assert!(report.warnings[0].contains("no <Servers>"));
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("binary.xml");
    std::fs::write(&bin, [0xff, 0xfe, 0x00, 0x3c]).unwrap();
    assert!(import_filezilla_file(&bin, &mut store).is_err());
}

#[test]
fn byte_order_mark_and_entities_are_handled() {
    let xml = "\u{FEFF}<?xml version=\"1.0\"?><FileZilla3><Servers><Folder>A &amp; B<Server><Host>h.example</Host><Port>22</Port><Protocol>1</Protocol><Logontype>1</Logontype><User>u</User><Pass encoding=\"base64\">\n  cGFzcw==\n</Pass><Name>Tom &lt;3</Name></Server></Folder></Servers></FileZilla3>";
    let parsed = parse_sitemanager(xml).unwrap();
    assert_eq!(parsed.sites.len(), 1);
    let s = &parsed.sites[0].site;
    assert_eq!(s.name, "Tom <3");
    assert_eq!(s.folder, "A & B");
    assert_eq!(s.secret_str(), Some("pass"));
    assert!(!format!("{parsed:?}").contains("pass\""), "debug output shows a password");
}

#[test]
fn server_paths_decode() {
    assert_eq!(decode_server_path("1 0 4 home 3 bob").as_deref(), Some("/home/bob"));
    assert_eq!(decode_server_path("0 0 4 home 3 bob").as_deref(), Some("/home/bob"));
    assert_eq!(decode_server_path("1 0").as_deref(), Some("/"));
    assert_eq!(decode_server_path("1 0 10 with space 1 x").as_deref(), Some("/with space/x"));
    assert_eq!(decode_server_path("1 0 9 Документи").as_deref(), Some("/Документи"));
    assert_eq!(decode_server_path("1 0 1 🚀 1 a").as_deref(), Some("/🚀/a"));
    assert_eq!(decode_server_path("1 0 2 🚀 1 a").as_deref(), Some("/🚀/a"));
    assert_eq!(decode_server_path("1 0 3 a 1").as_deref(), Some("/a 1"));
    assert_eq!(decode_server_path("2 3 C:\\ 5 Users").as_deref(), Some("/C:\\/Users"));
    assert_eq!(decode_server_path(""), None);
    assert_eq!(decode_server_path("1 0 9 short"), None);
    assert_eq!(decode_server_path("x 0 1 a"), None);
    assert_eq!(decode_server_path("1 0 1 ab"), None);
    assert_eq!(decode_server_path("1 3"), None);
    assert_eq!(decode_server_path("1 0 99999999999999999999 a"), None);
}

#[test]
fn default_paths_follow_filezilla() {
    let home = Path::new("/home/me");
    let xdg = Path::new("/home/me/.xdg");
    let appdata = Path::new("C:\\Users\\me\\AppData\\Roaming");
    let got = filezilla_candidate_paths(Some(home), Some(xdg), Some(appdata));
    if cfg!(windows) {
        assert_eq!(got, vec![appdata.join("FileZilla").join("sitemanager.xml")]);
    } else {
        assert_eq!(
            got,
            vec![
                xdg.join("filezilla/sitemanager.xml"),
                home.join(".config/filezilla/sitemanager.xml"),
                home.join(".filezilla/sitemanager.xml"),
            ]
        );
        let same = filezilla_candidate_paths(Some(home), Some(&home.join(".config")), None);
        assert_eq!(same.len(), 2);
    }
    assert!(filezilla_candidate_paths(None, None, None).is_empty());
    for p in wherry_app::sites::filezilla_default_paths() {
        assert!(p.is_file());
    }
}
