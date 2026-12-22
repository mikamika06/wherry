use std::path::PathBuf;

use eframe::egui;
use wherry_app::sites::{SiteManagerAction, SiteManagerWindow, SiteStore, import_filezilla_file};
use wherry_core::{AuthKind, FtpMode, Protocol, Secret, Site};

struct Demo {
    store: SiteStore,
    window: SiteManagerWindow,
    log: Vec<String>,
}

impl eframe::App for Demo {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Site Manager...").clicked() {
                    self.window.open = true;
                }
                ui.label(format!("{} saved sites", self.store.sites.len()));
            });
            for line in &self.log {
                ui.label(line);
            }
        });
        if let Some(SiteManagerAction::Connect(site)) = self.window.show(ui.ctx(), &mut self.store) {
            self.log.push(format!(
                "Connect: {} {}://{}:{} user \"{}\" logon {:?} password {}",
                site.name,
                site.protocol.scheme(),
                site.host,
                site.effective_port(),
                site.user,
                site.auth,
                if site.secret.is_some() { "loaded" } else { "none" }
            ));
        }
        for w in self.store.take_warnings() {
            self.log.push(format!("Warning: {w}"));
        }
    }
}

fn demo_sites(store: &mut SiteStore) {
    let mk = |name: &str, folder: &str, protocol: Protocol, host: &str, user: &str, auth: AuthKind| Site {
        name: name.to_string(),
        folder: folder.to_string(),
        protocol,
        host: host.to_string(),
        user: user.to_string(),
        auth,
        ..Site::default()
    };
    let mut prod =
        mk("prod-web-01", "Work/Clients/Acme", Protocol::Sftp, "web01.acme.example", "deploy", AuthKind::KeyFile);
    prod.key_file = Some(PathBuf::from("~/.ssh/id_ed25519"));
    prod.remote_dir = "/var/www/acme".to_string();
    prod.comments = "Production web server. Deploys go through CI; use this only for logs.".to_string();
    store.upsert(prod);
    let mut staging =
        mk("staging", "Work/Clients/Acme", Protocol::Sftp, "staging.acme.example", "deploy", AuthKind::Password);
    staging.secret = Some(Secret::new("demo-password"));
    staging.port = 2222;
    store.upsert(staging);
    let mut ftp = mk("Old shared hosting", "Work", Protocol::Ftpes, "ftp.hosting.example", "acme", AuthKind::Password);
    ftp.ftp_mode = FtpMode::Passive;
    ftp.secret = Some(Secret::new("demo-password"));
    store.upsert(ftp);
    let mut s3 =
        mk("Backups bucket", "Work", Protocol::S3, "s3.eu-central-1.amazonaws.com", "AKIAEXAMPLE", AuthKind::Password);
    s3.s3_region = "eu-central-1".to_string();
    s3.secret = Some(Secret::new("demo-secret-key"));
    store.upsert(s3);
    store.upsert(mk("NAS (WebDAV)", "Home", Protocol::WebDavs, "nas.local", "me", AuthKind::Ask));
    store.upsert(mk("Дача Raspberry Pi", "Home", Protocol::Sftp, "192.168.1.20", "pi", AuthKind::Agent));
    store.upsert(mk("Mirror (anonymous)", "", Protocol::Ftp, "ftp.mirror.example", "", AuthKind::Anonymous));
    store.add_folder("Archive");
}

fn main() -> eframe::Result {
    let mut args = std::env::args().skip(1);
    let mut store = SiteStore::in_memory();
    let mut select: Option<String> = None;
    let mut tab_advanced = false;
    let mut background = false;
    let mut log = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--demo" => demo_sites(&mut store),
            "--import" => {
                let p = PathBuf::from(args.next().expect("--import needs a path"));
                match import_filezilla_file(&p, &mut store) {
                    Ok(r) => log.push(r.summary()),
                    Err(e) => log.push(format!("Import failed: {e}")),
                }
            }
            "--store" => {
                let p = PathBuf::from(args.next().expect("--store needs a path"));
                store = SiteStore::load(&p);
                log.extend(store.take_warnings());
            }
            "--select" => select = args.next(),
            "--advanced" => tab_advanced = true,
            "--background" => background = true,
            other => panic!("unknown argument {other}"),
        }
    }
    let mut window = SiteManagerWindow::default();
    window.open = true;
    if let Some(name) = select
        && let Some(id) = store.find(&name).map(|s| s.id.clone())
    {
        window.open_and_select(&store, &id);
    }
    if tab_advanced {
        if window.session().is_none() {
            let first = store.sites.first().map(|s| s.id.clone()).unwrap_or_default();
            window.open_and_select(&store, &first);
        }
        if let Some(s) = window.session_mut() {
            s.tab = wherry_app::sites::EditorTab::Advanced;
        }
    }
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Wherry site manager example")
            .with_inner_size([960.0, 600.0])
            .with_active(!background),
        ..Default::default()
    };
    if background {
        stay_in_background(&mut options);
    }
    eframe::run_native(
        "Wherry site manager example",
        options,
        Box::new(move |_cc| Ok(Box::new(Demo { store, window, log }))),
    )
}

#[cfg(target_os = "macos")]
fn stay_in_background(options: &mut eframe::NativeOptions) {
    options.event_loop_builder = Some(Box::new(|builder| {
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        builder.with_activate_ignoring_other_apps(false);
    }));
}

#[cfg(not(target_os = "macos"))]
fn stay_in_background(_options: &mut eframe::NativeOptions) {}
