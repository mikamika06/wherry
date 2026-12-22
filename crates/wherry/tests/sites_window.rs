use std::path::Path;
use std::sync::Arc;

use eframe::egui;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use wherry_app::sites::{
    ManagerSession, MemorySecretStore, SecretStore, Selection, SiteManagerAction, SiteManagerWindow, SiteStore,
};
use wherry_core::{AuthKind, Protocol, Secret, Site};

fn demo_store() -> (SiteStore, Arc<MemorySecretStore>) {
    let secrets = Arc::new(MemorySecretStore::new());
    let mut store = SiteStore::in_memory_with(secrets.clone());
    let mk = |name: &str, folder: &str, host: &str, secret: Option<&str>| Site {
        name: name.into(),
        folder: folder.into(),
        protocol: Protocol::Sftp,
        host: host.into(),
        user: "bob".into(),
        auth: AuthKind::Password,
        secret: secret.map(Secret::new),
        ..Site::default()
    };
    store.upsert(mk("alpha", "Work/Acme", "alpha.example", Some("alpha-secret")));
    store.upsert(mk("beta", "Work", "beta.example", None));
    store.upsert(mk("gamma", "", "gamma.example", Some("gamma-secret")));
    store.add_folder("Empty");
    (store, secrets)
}

fn id_of(store: &SiteStore, name: &str) -> String {
    store.find(name).unwrap().id.clone()
}

#[test]
fn session_starts_on_the_first_site_in_tree_order() {
    let (store, _) = demo_store();
    let s = ManagerSession::from_store(&store);
    assert_eq!(s.selection, Selection::Site(id_of(&store, "alpha")));
    assert_eq!(s.child_folders(""), vec!["Empty", "Work"]);
    assert_eq!(s.child_folders("Work"), vec!["Work/Acme"]);
    assert_eq!(s.sites_in("").iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), vec!["gamma"]);
    assert!(s.sites.iter().all(|x| x.secret.is_none()));
    let empty = ManagerSession::from_store(&SiteStore::in_memory());
    assert_eq!(empty.selection, Selection::Folder(String::new()));
}

#[test]
fn new_site_and_folder_get_unique_names_in_the_current_folder() {
    let (mut store, _) = demo_store();
    let mut s = ManagerSession::from_store(&store);
    assert!(s.select(Selection::Folder("Work".into())));
    let f = s.new_folder().unwrap();
    assert_eq!(f, "Work/New folder");
    assert!(s.rename.is_some());
    s.commit_rename().unwrap();
    let f2 = s.new_folder().unwrap();
    assert_eq!(f2, "Work/New folder/New folder");
    s.rename = None;
    s.select(Selection::Folder("Work".into()));
    assert_eq!(s.new_folder().unwrap(), "Work/New folder 2");
    s.rename = None;
    let id = s.new_site().unwrap();
    assert_eq!(s.site(&id).unwrap().folder, "Work/New folder 2");
    assert_eq!(s.site(&id).unwrap().name, "New site");
    s.rename.as_mut().unwrap().1 = "Fresh".into();
    s.commit_rename().unwrap();
    assert_eq!(s.site(&id).unwrap().name, "Fresh");
    s.site_mut(&id).unwrap().host = "fresh.example".into();
    s.commit(&mut store).unwrap();
    assert_eq!(store.get(&id).unwrap().folder, "Work/New folder 2");
    assert!(store.folders().contains(&"Work/New folder/New folder".to_string()));
}

#[test]
fn renaming_a_folder_moves_everything_inside_and_refuses_clashes() {
    let (mut store, _) = demo_store();
    let mut s = ManagerSession::from_store(&store);
    let alpha = id_of(&store, "alpha");
    let err = s.rename_to(&Selection::Folder("Work/Acme".into()), "").unwrap_err();
    assert!(err.contains("needs a name"));
    s.folders.insert("Other".into());
    let err = s.rename_to(&Selection::Folder("Work".into()), "Other").unwrap_err();
    assert!(err.contains("already exists"));
    s.select(Selection::Folder("Work/Acme".into()));
    s.rename_to(&Selection::Folder("Work".into()), "Job / Projects").unwrap();
    assert_eq!(s.site(&alpha).unwrap().folder, "Job \u{2215} Projects/Acme");
    assert_eq!(s.selection, Selection::Folder("Job \u{2215} Projects/Acme".into()));
    assert!(s.rename_to(&Selection::Folder(String::new()), "x").is_err());
    s.commit(&mut store).unwrap();
    assert_eq!(store.get(&alpha).unwrap().folder, "Job \u{2215} Projects/Acme");
}

#[test]
fn invalid_sites_block_leaving_and_committing() {
    let (mut store, _) = demo_store();
    let mut s = ManagerSession::from_store(&store);
    let id = s.new_site().unwrap();
    s.rename = None;
    assert!(!s.select(Selection::Site(id_of(&store, "gamma"))));
    assert!(s.error.as_ref().unwrap().contains("Enter a host"));
    assert_eq!(s.selection, Selection::Site(id.clone()));
    s.site_mut(&id).unwrap().host = "  spaced.example  ".into();
    s.port_text = "70000".into();
    assert!(s.commit(&mut store).unwrap_err().contains("1 to 65535"));
    assert!(store.get(&id).is_none());
    s.port_text = "2022".into();
    s.site_mut(&id).unwrap().auth = AuthKind::KeyFile;
    assert!(s.commit(&mut store).unwrap_err().contains("key file"));
    s.site_mut(&id).unwrap().key_file = Some("/k".into());
    s.commit(&mut store).unwrap();
    let saved = store.get(&id).unwrap();
    assert_eq!(saved.host, "spaced.example");
    assert_eq!(saved.port, 2022);
}

#[test]
fn passwords_typed_in_the_editor_go_to_the_secret_store() {
    let (mut store, secrets) = demo_store();
    let beta = id_of(&store, "beta");
    let gamma = id_of(&store, "gamma");
    let mut s = ManagerSession::from_store(&store);
    assert!(s.has_stored_secret(&gamma));
    s.passwords.insert(beta.clone(), "typed-beta".into());
    s.passwords.insert(gamma.clone(), String::new());
    s.commit(&mut store).unwrap();
    assert_eq!(secrets.get(&beta).unwrap().as_deref(), Some("typed-beta"));
    assert_eq!(secrets.get(&gamma).unwrap().as_deref(), Some("gamma-secret"));
    assert!(s.passwords.is_empty());
}

#[test]
fn duplicate_copies_settings_and_password() {
    let (mut store, secrets) = demo_store();
    let alpha = id_of(&store, "alpha");
    let mut s = ManagerSession::from_store(&store);
    let copy = s.duplicate(&alpha).unwrap();
    let copy2 = s.duplicate(&copy).unwrap();
    assert_eq!(s.site(&copy).unwrap().name, "Copy of alpha");
    assert_eq!(s.site(&copy2).unwrap().name, "Copy of Copy of alpha");
    assert_eq!(s.site(&copy).unwrap().folder, "Work/Acme");
    s.delete(&Selection::Site(alpha.clone()));
    s.commit(&mut store).unwrap();
    assert!(store.get(&alpha).is_none());
    assert!(!secrets.contains(&alpha));
    assert_eq!(secrets.get(&copy).unwrap().as_deref(), Some("alpha-secret"));
    assert_eq!(secrets.get(&copy2).unwrap().as_deref(), Some("alpha-secret"));
    assert_eq!(store.get(&copy).unwrap().host, "alpha.example");
}

#[test]
fn deleting_a_folder_removes_its_sites_and_secrets_on_commit() {
    let (mut store, secrets) = demo_store();
    let alpha = id_of(&store, "alpha");
    let beta = id_of(&store, "beta");
    let mut s = ManagerSession::from_store(&store);
    assert_eq!(s.count_sites_within("Work"), 2);
    s.delete(&Selection::Folder("Work".into()));
    assert_eq!(s.selection, Selection::Folder(String::new()));
    assert_eq!(store.sites.len(), 3);
    s.commit(&mut store).unwrap();
    assert!(store.get(&alpha).is_none());
    assert!(store.get(&beta).is_none());
    assert!(!secrets.contains(&alpha));
    assert_eq!(store.folders(), vec!["Empty"]);
}

#[test]
fn moving_and_protocol_changes() {
    let (mut store, _) = demo_store();
    let gamma = id_of(&store, "gamma");
    let mut s = ManagerSession::from_store(&store);
    s.move_site(&gamma, "Empty");
    s.select(Selection::Site(gamma.clone()));
    s.port_text = "22".into();
    s.set_protocol(Protocol::Ftp);
    assert_eq!(s.port_text, "");
    assert_eq!(s.site(&gamma).unwrap().auth, AuthKind::Password);
    s.site_mut(&gamma).unwrap().auth = AuthKind::Anonymous;
    s.set_protocol(Protocol::S3);
    assert_eq!(s.site(&gamma).unwrap().auth, AuthKind::Password);
    assert_eq!(s.site(&gamma).unwrap().s3_region, "us-east-1");
    s.site_mut(&gamma).unwrap().auth = AuthKind::Ask;
    s.set_protocol(Protocol::Sftp);
    assert_eq!(s.site(&gamma).unwrap().auth, AuthKind::Ask);
    s.commit(&mut store).unwrap();
    assert_eq!(store.get(&gamma).unwrap().folder, "Empty");
    assert_eq!(store.get(&gamma).unwrap().port, 0);
}

#[test]
fn import_inside_the_session_merges_new_sites() {
    let (mut store, _) = demo_store();
    let mut s = ManagerSession::from_store(&store);
    s.open_import();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/filezilla/sitemanager-full.xml");
    s.run_import(&mut store, &fixture);
    let dialog = s.import.as_ref().unwrap();
    assert!(!dialog.failed);
    assert!(dialog.result.as_ref().unwrap().starts_with("Imported 15 sites"));
    assert!(dialog.details.iter().any(|d| d.starts_with("Skipped: Cloud services/")));
    assert_eq!(s.sites.len(), 18);
    assert!(s.child_folders("").contains(&"Cloud services".to_string()));
    s.run_import(&mut store, Path::new("/definitely/not/here.xml"));
    assert!(s.import.as_ref().unwrap().failed);
}

struct Ui {
    window: SiteManagerWindow,
    store: SiteStore,
    actions: Vec<SiteManagerAction>,
}

fn harness(store: SiteStore) -> Harness<'static, Ui> {
    let mut window = SiteManagerWindow::default();
    window.open = true;
    Harness::builder().with_size([1000.0, 700.0]).allow_missing_glyphs().build_ui_state(
        |ui, state: &mut Ui| {
            if let Some(a) = state.window.show(ui.ctx(), &mut state.store) {
                state.actions.push(a);
            }
        },
        Ui { window, store, actions: Vec::new() },
    )
}

fn click_button(h: &mut Harness<'_, Ui>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.run();
}

fn type_into(h: &mut Harness<'_, Ui>, label: &str, text: &str) {
    let role = if label == "Password:" { Role::PasswordInput } else { Role::TextInput };
    h.get_by_role_and_label(role, label).focus();
    h.run();
    h.get_by_role_and_label(role, label).type_text(text);
    h.run();
}

#[test]
fn ui_new_site_ok_saves_site_and_password() {
    let (store, secrets) = demo_store();
    let mut h = harness(store);
    h.get_by_role_and_label(Role::TreeItem, "My Sites").click();
    h.run();
    click_button(&mut h, "New site");
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Name").value().as_deref(), Some("New site"));
    h.get_by_role_and_label(Role::TextInput, "Name").type_text("Box 9");
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    type_into(&mut h, "Host:", "box9.example");
    type_into(&mut h, "Port:", "2200");
    type_into(&mut h, "User:", "root");
    type_into(&mut h, "Password:", "box9-secret");
    click_button(&mut h, "OK");
    let st = h.state();
    assert!(!st.window.open);
    let site = st.store.find("Box 9").expect("site saved");
    assert_eq!(site.folder, "");
    assert_eq!(site.host, "box9.example");
    assert_eq!(site.port, 2200);
    assert_eq!(site.user, "root");
    assert_eq!(secrets.get(&site.id).unwrap().as_deref(), Some("box9-secret"));
}

#[test]
fn ui_connect_returns_the_site_with_its_password() {
    let (store, _) = demo_store();
    let mut h = harness(store);
    h.get_by_role_and_label(Role::TreeItem, "gamma").click();
    h.run();
    click_button(&mut h, "Connect");
    let st = h.state();
    assert!(!st.window.open);
    assert_eq!(st.actions.len(), 1);
    let SiteManagerAction::Connect(site) = &st.actions[0];
    assert_eq!(site.name, "gamma");
    assert_eq!(site.secret_str(), Some("gamma-secret"));
}

#[test]
fn ui_validation_keeps_the_window_open() {
    let (store, _) = demo_store();
    let mut h = harness(store);
    click_button(&mut h, "New site");
    h.key_press(egui::Key::Enter);
    h.run();
    click_button(&mut h, "OK");
    assert!(h.state().window.open);
    assert!(h.query_by_label_contains("Enter a host for \"New site\"").is_some());
    click_button(&mut h, "Cancel");
    assert!(!h.state().window.open);
    assert!(h.state().store.find("New site").is_none());
}

#[test]
fn ui_delete_asks_first() {
    let (store, secrets) = demo_store();
    let beta = id_of(&store, "beta");
    let mut h = harness(store);
    h.get_by_role_and_label(Role::TreeItem, "beta").click();
    h.run();
    click_button(&mut h, "Delete");
    assert!(h.query_by_label_contains("Delete the site \"beta\"?").is_some());
    let buttons = h.get_all_by_role_and_label(Role::Button, "Delete").collect::<Vec<_>>();
    buttons.last().unwrap().click();
    h.run();
    assert!(h.query_by_role_and_label(Role::TreeItem, "beta").is_none());
    click_button(&mut h, "OK");
    assert!(h.state().store.get(&beta).is_none());
    assert!(!secrets.contains(&beta));
}

#[test]
fn ui_import_dialog_imports_a_file() {
    let (store, _) = demo_store();
    let mut h = harness(store);
    click_button(&mut h, "Import...");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/filezilla/sitemanager-full.xml");
    h.get_by_role_and_label(Role::TextInput, "File:").focus();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run();
    h.get_by_role_and_label(Role::TextInput, "File:").type_text(&fixture.display().to_string());
    h.run();
    click_button(&mut h, "Import");
    assert!(h.query_all_by_label_contains("Imported 15 sites").next().is_some());
    click_button(&mut h, "Close");
    assert!(h.query_by_role_and_label(Role::TreeItem, "Cloud services").is_some());
    assert_eq!(h.state().store.sites.len(), 18);
}

#[test]
fn ui_drag_site_into_folder() {
    let (store, _) = demo_store();
    let gamma = id_of(&store, "gamma");
    let mut h = harness(store);
    let from = h.get_by_role_and_label(Role::TreeItem, "gamma").rect().center();
    let to = h.get_by_role_and_label(Role::TreeItem, "Empty").rect().center();
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    for i in 1..=10 {
        let t = i as f32 / 10.0;
        h.hover_at(from + (to - from) * t);
        h.run();
    }
    h.event(egui::Event::PointerButton {
        pos: to,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run();
    assert_eq!(h.state().window.session().unwrap().site(&gamma).unwrap().folder, "Empty");
    click_button(&mut h, "OK");
    assert_eq!(h.state().store.get(&gamma).unwrap().folder, "Empty");
}
