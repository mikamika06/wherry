use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use wherry_core::site::AppPaths;
use wherry_core::{AuthKind, Caps, ConnectCtx, Connector, Log, Protocol, Secret, Site, TrustStore, path as rpath};
use wherry_xfer::{Direction, Engine, JobState, QueueSnapshot};

use crate::args::Args;
use crate::bench::Bench;
use crate::browse::{BrowseEvent, BrowseOp, Browser, OpOutput};
use crate::connect::ProtocolConnector;
use crate::dialogs::{ConflictUi, Dialog, PromptUi};
use crate::localfs::{self, LocalEvent, LocalOp, LocalOutput};
use crate::logview::LogUi;
use crate::model::{DirRef, PathKey, Side, XferItem, build_requests};
use crate::pane::{Pane, PaneAction};
use crate::prompt::{GuiPrompter, PromptRequest};
use crate::queue::QueueUi;
use crate::settings::{HistoryEntry, Settings};
use crate::sites::{SiteManagerWindow, SiteStore};
use crate::{dev, theme};

pub const SNAPSHOT_LIMIT: usize = 1000;

pub enum AppMsg {
    Browse(u64, BrowseEvent),
    Local(u64, LocalEvent),
    Prompt(PromptRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnState {
    Disconnected,
    Connecting,
    Connected,
    Lost,
}

pub struct Conn {
    pub site: Option<Site>,
    pub session: u64,
    pub state: ConnState,
    pub caps: Caps,
    pub busy: usize,
    pub last_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Local,
    Remote,
    Log,
    Queue,
}

pub struct QuickConnect {
    pub protocol: Protocol,
    pub host: String,
    pub user: String,
    pub pass: String,
    pub port: String,
}

#[derive(Clone, Debug)]
pub struct DragPayload {
    pub from: Side,
    pub src: DirRef,
    pub items: Vec<XferItem>,
}

pub struct WherryApp {
    pub(crate) rt: Option<tokio::runtime::Runtime>,
    pub(crate) paths: AppPaths,
    pub(crate) log: Log,
    pub(crate) prompter: Arc<GuiPrompter>,
    pub(crate) engine: Engine,
    pub(crate) browser: Browser,
    pub(crate) rx: mpsc::Receiver<AppMsg>,
    pub(crate) tx: Arc<Mutex<mpsc::Sender<AppMsg>>>,
    pub(crate) egui_ctx: egui::Context,
    pub(crate) settings: Settings,
    pub(crate) store: SiteStore,
    pub(crate) site_manager: SiteManagerWindow,
    pub(crate) conn: Conn,
    pub(crate) local: Pane<PathBuf>,
    pub(crate) remote: Pane<String>,
    pub(crate) qc: QuickConnect,
    pub(crate) queue: QueueUi,
    pub(crate) snapshot: Arc<QueueSnapshot>,
    pub(crate) logui: LogUi,
    pub(crate) prompts: VecDeque<PromptUi>,
    pub(crate) dialogs: VecDeque<Dialog>,
    pub(crate) conflict: Option<ConflictUi>,
    pub(crate) answered_conflicts: HashSet<u64>,
    pub(crate) drop_zones: Vec<crate::model::DropZone>,
    pub(crate) focus: Focus,
    pub(crate) bench: Option<Bench>,
    pub(crate) pending_site: Option<String>,
    pub(crate) deferred_site: Option<String>,
    pub(crate) window_title: String,
    pub(crate) about_texture: Option<egui::TextureHandle>,
    pub(crate) splits: crate::ui::Splits,
    pub(crate) tabs: crate::tabs::Tabs,
    pub(crate) sync: Option<crate::sync::SyncBase>,
    pub(crate) compare_seen: Option<(u64, u64, crate::compare::CompareMode, bool)>,
    pub(crate) comparison: Option<crate::compare::Comparison>,
    pub(crate) comparing: bool,
    pub(crate) edits: crate::edit::Edits,
    pub(crate) quit_confirmed: bool,
    pub(crate) import_offer: Option<crate::firstrun::ImportOffer>,
}

impl WherryApp {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Args, bench: Option<Bench>) -> WherryApp {
        let egui_ctx = cc.egui_ctx.clone();
        theme::apply(&egui_ctx);
        let paths = crate::settings::app_paths(args.config_dir.as_deref());
        let settings = Settings::load(&paths.settings);
        let log = Log::new(10_000);
        {
            let c = egui_ctx.clone();
            log.set_notify(Arc::new(move || c.request_repaint_after(Duration::from_millis(60))));
        }
        let trust = Arc::new(TrustStore::load(&paths.trusted_certs));
        let (tx, rx) = mpsc::channel::<AppMsg>();
        let tx = Arc::new(Mutex::new(tx));
        let send = {
            let tx = tx.clone();
            let c = egui_ctx.clone();
            move |m: AppMsg| {
                let _ = tx.lock().unwrap().send(m);
                c.request_repaint();
            }
        };
        let send = Arc::new(send);
        let prompter = {
            let send = send.clone();
            Arc::new(GuiPrompter::new(Arc::new(move |r| send(AppMsg::Prompt(r))), trust.clone()))
        };
        let mut base_ctx = ConnectCtx::new(prompter.clone(), trust.clone(), log.clone());
        base_ctx.known_hosts_read =
            paths.user_known_hosts.iter().cloned().chain(std::iter::once(paths.known_hosts.clone())).collect();
        base_ctx.known_hosts_write = Some(paths.known_hosts.clone());
        let dev_connector = dev::DevLocalConnector::from_env();
        let dev_mode = dev_connector.is_some();
        let connector: Arc<dyn Connector> = match dev_connector {
            Some(c) => c,
            None => Arc::new(ProtocolConnector),
        };
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(std::thread::available_parallelism().map(|n| n.get().clamp(2, 8)).unwrap_or(4))
            .thread_name("wherry-io")
            .enable_all()
            .build()
            .expect("tokio runtime");
        let engine = Engine::new(
            rt.handle().clone(),
            connector.clone(),
            base_ctx.with_source("transfer"),
            settings.engine_config(Some(paths.transfer_log.clone())),
        );
        engine.set_snapshot_limit(SNAPSHOT_LIMIT);
        {
            let c = egui_ctx.clone();
            engine.set_notify(Arc::new(move || c.request_repaint_after(Duration::from_millis(80))));
        }
        let browse_ctx = base_ctx.with_source("browse");
        let browser = {
            let send = send.clone();
            Browser::spawn(
                rt.handle(),
                connector.clone(),
                browse_ctx.clone(),
                Arc::new(move |e| send(AppMsg::Browse(1, e))),
            )
        };
        let store = SiteStore::load(&paths.sites);
        let mut app = WherryApp {
            rt: Some(rt),
            paths,
            log,
            prompter,
            engine,
            browser,
            rx,
            tx,
            egui_ctx,
            settings,
            store,
            site_manager: SiteManagerWindow::default(),
            conn: Conn {
                site: None,
                session: 0,
                state: ConnState::Disconnected,
                caps: Caps::default(),
                busy: 0,
                last_error: None,
            },
            local: Pane::new(Side::Local),
            remote: Pane::new(Side::Remote),
            qc: QuickConnect {
                protocol: Protocol::Sftp,
                host: String::new(),
                user: String::new(),
                pass: String::new(),
                port: String::new(),
            },
            queue: QueueUi::default(),
            snapshot: Arc::new(QueueSnapshot::default()),
            logui: LogUi::default(),
            prompts: VecDeque::new(),
            dialogs: VecDeque::new(),
            conflict: None,
            answered_conflicts: HashSet::new(),
            drop_zones: Vec::new(),
            focus: Focus::Local,
            bench,
            pending_site: None,
            deferred_site: None,
            window_title: "Wherry".to_string(),
            about_texture: None,
            splits: Default::default(),
            tabs: crate::tabs::Tabs::new(connector.clone(), browse_ctx),
            sync: None,
            compare_seen: None,
            comparison: None,
            comparing: false,
            edits: crate::edit::Edits::new(std::env::temp_dir().join(format!("wherry-edit-{}", std::process::id()))),
            quit_confirmed: false,
            import_offer: None,
        };
        if app.store.sites.is_empty() && !app.settings.import_offer_dismissed && !dev_mode {
            app.import_offer = crate::firstrun::find_offer(&crate::sites::filezilla_default_paths());
        }
        let start_dir = args
            .local
            .clone()
            .map(|p| if p.is_absolute() { p } else { std::env::current_dir().unwrap_or_default().join(p) })
            .or_else(|| app.settings.last_local_dir.clone())
            .filter(|p| p.is_dir())
            .unwrap_or_else(localfs::home_dir);
        app.local_navigate(crate::model::normalize_local(&start_dir));
        app.log.status("app", format!("Wherry {} ready", env!("CARGO_PKG_VERSION")));
        if dev_mode {
            app.log.status("app", "Development mode: every site opens the local test root");
        }
        if app.store.needs_unlock() {
            app.dialogs.push_back(Dialog::unlock_passwords());
        }
        if let Some(url) = &args.url {
            app.qc.host = url.clone();
            app.quickconnect();
        } else if let Some(name) = &args.site {
            app.pending_site = Some(name.clone());
            if app.store.needs_unlock() {
                app.deferred_site = Some(name.clone());
            } else {
                app.connect_saved(name);
            }
        }
        app
    }

    pub(crate) fn modal_open(&self) -> bool {
        !self.prompts.is_empty() || self.conflict.is_some() || !self.dialogs.is_empty()
    }

    pub(crate) fn rt(&self) -> &tokio::runtime::Handle {
        self.rt.as_ref().expect("runtime").handle()
    }

    fn local_sink(&self) -> localfs::LocalSink {
        let tx = self.tx.clone();
        let c = self.egui_ctx.clone();
        let tab = self.tabs.active;
        Arc::new(move |e| {
            let _ = tx.lock().unwrap().send(AppMsg::Local(tab, e));
            c.request_repaint();
        })
    }

    pub(crate) fn local_op(&self, op: LocalOp) {
        localfs::spawn(self.rt(), op, self.local_sink());
    }

    pub(crate) fn remote_op(&mut self, op: BrowseOp) {
        if let BrowseOp::List(p) = &op
            && !self.remote.pending.insert(p.clone())
        {
            return;
        }
        self.conn.busy += 1;
        self.browser.op(self.conn.session, op);
    }

    pub(crate) fn save_settings(&self) {
        if let Err(e) = self.settings.save(&self.paths.settings) {
            self.log.error("app", format!("Could not save settings: {e}"));
        }
    }

    pub(crate) fn error(&mut self, title: &str, message: impl Into<String>) {
        self.dialogs.push_back(Dialog::Error { title: title.to_string(), message: message.into() });
    }

    pub fn pump(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppMsg::Browse(tab, e) => {
                    self.with_tab(tab, |a| a.on_browse(e));
                }
                AppMsg::Local(tab, e) => {
                    self.with_tab(tab, |a| a.on_local(e));
                }
                AppMsg::Prompt(r) => self.prompts.push_back(PromptUi::new(r)),
            }
        }
        if self.engine.version() != self.snapshot.version {
            self.snapshot = self.engine.snapshot_shared();
            self.queue.retain(&self.snapshot);
        }
        if self.store.take_setup_request() {
            self.dialogs.push_back(Dialog::save_passwords());
        }
        for w in self.store.take_warnings() {
            self.log.status("sites", format!("Site list: {w}"));
        }
        let finished = self.engine.take_finished();
        if !finished.is_empty() {
            let ev = self.edits.on_finished(&finished);
            self.edit_events(ev);
        }
        let ev = self.edits.poll();
        self.edit_events(ev);
        if !finished.is_empty() {
            for tab in self.tab_ids() {
                self.with_tab(tab, |a| a.after_transfers(&finished));
            }
        }
        self.logui.pull(&self.log);
    }

    pub(crate) fn apply_settings(&mut self, new: Settings) {
        self.settings = new;
        self.engine.set_config(self.settings.engine_config(Some(self.paths.transfer_log.clone())));
        self.log.status("app", "Transfer settings applied");
        self.save_settings();
    }

    fn after_transfers(&mut self, jobs: &[wherry_xfer::JobView]) {
        let mut remote_dirs: Vec<String> = Vec::new();
        let mut local_dirs: Vec<PathBuf> = Vec::new();
        let site_name = self.conn.site.as_ref().map(|s| s.display_name());
        for j in jobs {
            if j.state != JobState::Done {
                continue;
            }
            if j.direction == Direction::Upload && site_name.as_deref() != Some(j.site_name.as_str()) {
                continue;
            }
            match j.direction {
                Direction::Upload => remote_dirs.push(rpath::parent(&j.remote).unwrap_or_else(|| "/".into())),
                Direction::Download => local_dirs.push(j.local.parent().map(|p| p.to_path_buf()).unwrap_or_default()),
            }
        }
        remote_dirs.sort();
        remote_dirs.dedup();
        local_dirs.sort();
        local_dirs.dedup();
        for d in remote_dirs {
            self.refresh_remote_dir(&d);
        }
        for d in local_dirs {
            if self.local.cache.contains_key(&d) {
                self.local_op(LocalOp::List(d));
            }
        }
    }

    fn refresh_remote_dir(&mut self, d: &String) {
        if !self.remote.cache.contains_key(d) {
            return;
        }
        let visible =
            self.remote.cwd.as_ref() == Some(d) || (self.settings.show_remote_tree && self.remote.expanded.contains(d));
        if visible && self.conn.state != ConnState::Disconnected {
            self.remote.pending.remove(d);
            self.remote_op(BrowseOp::List(d.clone()));
        } else {
            self.remote.invalidate(d);
        }
    }

    fn on_browse(&mut self, e: BrowseEvent) {
        let session = match &e {
            BrowseEvent::Connected { session, .. }
            | BrowseEvent::ConnectFailed { session, .. }
            | BrowseEvent::Lost { session, .. }
            | BrowseEvent::Reconnected { session, .. }
            | BrowseEvent::Done { session, .. }
            | BrowseEvent::Disconnected { session } => *session,
        };
        if let BrowseEvent::Done { .. } = &e {
            self.conn.busy = self.conn.busy.saturating_sub(1);
        }
        if session != self.conn.session {
            return;
        }
        match e {
            BrowseEvent::Connected { home, caps, .. } => {
                self.conn.state = ConnState::Connected;
                self.conn.caps = caps;
                self.conn.last_error = None;
                let site = self.conn.site.clone().unwrap_or_default();
                let start = if site.remote_dir.trim().is_empty() { home } else { rpath::normalize(&site.remote_dir) };
                self.remote_navigate(start);
                if !site.local_dir.trim().is_empty() {
                    let p = PathBuf::from(site.local_dir.trim());
                    if p.is_dir() {
                        self.local_navigate(p);
                    }
                }
                if self.focus != Focus::Log && self.focus != Focus::Queue {
                    self.focus = Focus::Remote;
                }
            }
            BrowseEvent::ConnectFailed { message, auth, cancelled, .. } => {
                self.conn.state = ConnState::Disconnected;
                self.conn.last_error = Some(message.clone());
                if auth && let Some(s) = &self.conn.site {
                    self.prompter.forget_secrets(&s.display_name());
                }
                if !cancelled && !(auth && message.contains("no password given")) {
                    self.error("Connection failed", connect_failure_text(&message));
                }
            }
            BrowseEvent::Lost { message, .. } => {
                self.conn.state = ConnState::Lost;
                self.conn.last_error = Some(message);
            }
            BrowseEvent::Reconnected { caps, .. } => {
                self.conn.state = ConnState::Connected;
                self.conn.caps = caps;
            }
            BrowseEvent::Disconnected { .. } => {
                self.conn.state = ConnState::Disconnected;
            }
            BrowseEvent::Done { op, result, .. } => match (op, result) {
                (BrowseOp::List(p), Ok(OpOutput::Listed(entries))) => self.remote.set_listing(p, entries),
                (BrowseOp::List(p), Ok(OpOutput::Done)) => self.remote.set_listing(p, Vec::new()),
                (BrowseOp::List(p), Err(err)) => {
                    let msg = if err.cancelled { "Listing cancelled".to_string() } else { err.message };
                    self.remote.set_error(p, msg);
                }
                (op, Ok(_)) => {
                    for d in op.affected_dirs() {
                        if self.remote.cwd.as_ref() == Some(&d) || self.remote.cache.contains_key(&d) {
                            self.remote.pending.remove(&d);
                            self.remote.invalidate(&d);
                            if self.remote.cwd.as_ref() == Some(&d) || self.remote.expanded.contains(&d) {
                                self.remote_op(BrowseOp::List(d));
                            }
                        }
                    }
                }
                (op, Err(err)) => {
                    if !err.cancelled {
                        self.error("Operation failed", format!("{} failed:\n\n{}", op.describe(), err.message));
                    }
                    for d in op.affected_dirs() {
                        if self.remote.cwd.as_ref() == Some(&d) {
                            self.remote.pending.remove(&d);
                            self.remote_op(BrowseOp::List(d));
                        }
                    }
                }
            },
        }
    }

    fn on_local(&mut self, e: LocalEvent) {
        match (e.op, e.result) {
            (LocalOp::List(p), Ok(LocalOutput::Listed(entries))) => self.local.set_listing(p, entries),
            (LocalOp::List(p), Err(msg)) => {
                self.log.error("local", format!("Could not list {}: {msg}", p.display()));
                self.local.set_error(p, msg);
            }
            (LocalOp::StatForUpload { remote_dir, .. }, Ok(LocalOutput::Stated(items))) => {
                let mut by_dir: Vec<(PathBuf, Vec<XferItem>)> = Vec::new();
                for (dir, item) in items {
                    match by_dir.iter_mut().find(|(d, _)| *d == dir) {
                        Some((_, v)) => v.push(item),
                        None => by_dir.push((dir, vec![item])),
                    }
                }
                for (dir, items) in by_dir {
                    self.enqueue(Direction::Upload, &items, dir, remote_dir.clone(), true);
                }
            }
            (op, Ok(_)) => {
                for d in op.affected_dirs() {
                    self.local.invalidate(&d);
                    if self.local.cwd.as_ref() == Some(&d) || self.local.expanded.contains(&d) {
                        self.local_op(LocalOp::List(d));
                    }
                }
            }
            (op, Err(msg)) => {
                self.log.error("local", msg.clone());
                self.error("Operation failed", msg);
                for d in op.affected_dirs() {
                    if self.local.cwd.as_ref() == Some(&d) {
                        self.local_op(LocalOp::List(d));
                    }
                }
            }
        }
    }

    pub(crate) fn local_navigate(&mut self, p: PathBuf) {
        self.local.navigate(p.clone());
        self.local.pending.insert(p.clone());
        self.local_op(LocalOp::List(p.clone()));
        if self.settings.show_local_tree {
            for a in p.ancestors_inclusive() {
                if !self.local.cache.contains_key(&a) && a != p && self.local.pending.insert(a.clone()) {
                    self.local_op(LocalOp::List(a));
                }
            }
        }
        self.settings.last_local_dir = Some(p);
    }

    pub(crate) fn remote_navigate(&mut self, p: String) {
        if self.conn.site.is_none() {
            return;
        }
        let needs = self.remote.navigate(p.clone());
        if needs {
            self.remote_op(BrowseOp::List(p.clone()));
        }
        if self.settings.show_remote_tree {
            for a in p.ancestors_inclusive() {
                if a != p && !self.remote.cache.contains_key(&a) {
                    self.remote_op(BrowseOp::List(a));
                }
            }
        }
    }

    pub(crate) fn refresh_local(&mut self) {
        if let Some(c) = self.local.cwd.clone() {
            self.local_op(LocalOp::List(c));
        }
    }

    pub(crate) fn refresh_remote(&mut self) {
        if let Some(c) = self.remote.cwd.clone() {
            self.remote.pending.remove(&c);
            self.remote_op(BrowseOp::List(c));
        }
    }

    pub(crate) fn connect(&mut self, mut site: Site) {
        if site.protocol == Protocol::S3 && site.s3_region.is_empty() {
            site.s3_region = "us-east-1".into();
        }
        if self.conn.site.is_some() && self.conn.state != ConnState::Disconnected {
            self.log.status("app", "Disconnecting from the previous server");
        }
        self.conn.session += 1;
        self.conn.state = ConnState::Connecting;
        self.conn.busy = 0;
        self.conn.last_error = None;
        self.conn.caps = Caps::default();
        self.conn.site = Some(site.clone());
        self.remote.reset();
        self.browser.connect(self.conn.session, site);
    }

    pub(crate) fn connect_saved(&mut self, name: &str) {
        match self.store.find(name).cloned() {
            Some(site) => {
                let site = self.store.with_secret(&site);
                self.connect(site);
            }
            None => self.error("Unknown site", format!("No saved site is called \"{name}\".")),
        }
    }

    pub(crate) fn connect_deferred(&mut self) {
        if let Some(name) = self.deferred_site.take() {
            self.connect_saved(&name);
        }
    }

    pub(crate) fn disconnect(&mut self) {
        if self.conn.site.is_none() {
            return;
        }
        self.conn.session += 1;
        self.conn.state = ConnState::Disconnected;
        self.conn.busy = 0;
        self.browser.disconnect(self.conn.session);
        self.remote.reset();
    }

    pub(crate) fn reconnect(&mut self) {
        if let Some(site) = self.conn.site.clone() {
            self.connect(site);
        } else if let Some(h) = self.settings.history.first().cloned() {
            self.connect(h.to_site());
        }
    }

    pub(crate) fn cancel_current(&mut self) {
        self.browser.cancel();
        if self.conn.state == ConnState::Connecting {
            self.conn.state = ConnState::Disconnected;
        }
        self.remote.pending.clear();
    }

    pub(crate) fn quickconnect(&mut self) {
        let host = self.qc.host.trim().to_string();
        if host.is_empty() {
            self.error("Quickconnect", "Enter a host name or a URL such as sftp://user@host:22/path.");
            return;
        }
        let mut site = if host.contains("://") {
            match Site::from_url(&host) {
                Ok(s) => s,
                Err(e) => {
                    self.error("Quickconnect", format!("Could not read the address: {e}"));
                    return;
                }
            }
        } else {
            let mut s = Site { protocol: self.qc.protocol, host: host.clone(), ..Site::default() };
            if let Ok(parsed) = Site::from_url(&format!("{}://{}", self.qc.protocol.scheme(), host)) {
                s.host = parsed.host;
                s.port = parsed.port;
                s.remote_dir = parsed.remote_dir;
                if !parsed.user.is_empty() {
                    s.user = parsed.user;
                }
                s.secret = parsed.secret;
            }
            s
        };
        if host.contains("://") {
            self.qc.protocol = site.protocol;
            self.qc.host = site.host.clone();
            if site.port != 0 {
                self.qc.port = site.port.to_string();
            }
            if !site.user.is_empty() {
                self.qc.user = site.user.clone();
            }
            if let Some(s) = &site.secret {
                self.qc.pass = s.expose().to_string();
            }
        }
        if site.user.is_empty() {
            site.user = self.qc.user.trim().to_string();
        }
        if site.secret.is_none() && !self.qc.pass.is_empty() {
            site.secret = Some(Secret::new(self.qc.pass.clone()));
        }
        if site.port == 0 {
            if let Ok(p) = self.qc.port.trim().parse::<u16>() {
                site.port = p;
            } else if !self.qc.port.trim().is_empty() {
                self.error("Quickconnect", format!("\"{}\" is not a valid port.", self.qc.port.trim()));
                return;
            }
        }
        site.auth = if site.secret.is_some() {
            AuthKind::Password
        } else if site.protocol.is_ftp() && site.user.is_empty() {
            AuthKind::Anonymous
        } else {
            AuthKind::Ask
        };
        if site.protocol == Protocol::S3 && site.s3_region.is_empty() {
            site.s3_region = "us-east-1".into();
        }
        self.settings.push_history(HistoryEntry::from_site(&site));
        self.save_settings();
        self.connect(site);
    }

    pub(crate) fn engine_site(&self) -> Option<Site> {
        self.conn.site.clone()
    }

    pub(crate) fn enqueue(
        &mut self,
        direction: Direction,
        items: &[XferItem],
        local_dir: PathBuf,
        remote_dir: String,
        start: bool,
    ) {
        let Some(site) = self.engine_site() else {
            self.error("Not connected", "Connect to a server before transferring files.");
            return;
        };
        if items.is_empty() {
            return;
        }
        let reqs = build_requests(
            &site,
            direction,
            &local_dir,
            &remote_dir,
            items,
            self.settings.default_overwrite.request_conflict(),
        );
        if start {
            self.engine.set_paused(false);
        } else if self.engine.is_idle() {
            self.engine.set_paused(true);
        }
        let n = reqs.len();
        self.engine.enqueue_many(reqs);
        let verb = if direction == Direction::Upload { "upload" } else { "download" };
        self.log.status("app", format!("Queued {n} item(s) for {verb}"));
        self.snapshot = self.engine.snapshot_shared();
        self.settings.show_queue = true;
    }

    pub(crate) fn transfer_from(&mut self, side: Side, names: Vec<String>, target: Option<DirRef>, start: bool) {
        match side {
            Side::Local => {
                let names = if names.is_empty() { self.local.selected_names() } else { names };
                let items = self.local.items(&names);
                let Some(local_dir) = self.local.cwd.clone() else { return };
                let remote_dir = match target {
                    Some(DirRef::Remote(d)) => d,
                    _ => match self.remote.cwd.clone() {
                        Some(d) => d,
                        None => {
                            self.error("Not connected", "Connect to a server before uploading files.");
                            return;
                        }
                    },
                };
                self.enqueue(Direction::Upload, &items, local_dir, remote_dir, start);
            }
            Side::Remote => {
                let names = if names.is_empty() { self.remote.selected_names() } else { names };
                let items = self.remote.items(&names);
                let Some(remote_dir) = self.remote.cwd.clone() else { return };
                let local_dir = match target {
                    Some(DirRef::Local(d)) => d,
                    _ => match self.local.cwd.clone() {
                        Some(d) => d,
                        None => return,
                    },
                };
                self.enqueue(Direction::Download, &items, local_dir, remote_dir, start);
            }
        }
    }

    pub(crate) fn handle_local_actions(&mut self, actions: Vec<PaneAction<PathBuf>>) {
        for a in actions {
            match a {
                PaneAction::Focus => self.focus = Focus::Local,
                PaneAction::Navigate(p) => self.user_nav_local(p),
                PaneAction::Load(p) => {
                    if self.local.pending.insert(p.clone()) {
                        self.local_op(LocalOp::List(p));
                    }
                }
                PaneAction::Up => {
                    if let Some(p) = self.local.cwd.as_ref().and_then(|c| c.parent_dir()) {
                        self.user_nav_local(p);
                    }
                }
                PaneAction::Refresh => self.refresh_local(),
                PaneAction::Transfer { names, start } => self.transfer_from(Side::Local, names, None, start),
                PaneAction::Mkdir { enter } => {
                    if let Some(c) = self.local.cwd.clone() {
                        self.dialogs.push_back(Dialog::Mkdir {
                            dir: c.to_dir_ref(),
                            name: "New directory".into(),
                            enter,
                        });
                    }
                }
                PaneAction::NewFile => {
                    if let Some(c) = self.local.cwd.clone() {
                        self.dialogs.push_back(Dialog::NewFile { dir: c.to_dir_ref(), name: "new file.txt".into() });
                    }
                }
                PaneAction::Edit(name) => {
                    if let Some(c) = self.local.cwd.clone() {
                        self.open_local(&c.join(&name), true);
                    }
                }
                PaneAction::Open(name) => {
                    if let Some(c) = self.local.cwd.clone() {
                        self.open_local(&c.join(&name), false);
                    }
                }
                PaneAction::Rename(name) => {
                    if let Some(c) = self.local.cwd.clone() {
                        self.dialogs.push_back(Dialog::Rename { dir: c.to_dir_ref(), old: name.clone(), new: name });
                    }
                }
                PaneAction::Delete(names) => {
                    let names = if names.is_empty() { self.local.selected_names() } else { names };
                    self.confirm_delete(Side::Local, names);
                }
                PaneAction::CopyPath(names) => {
                    let names = if names.is_empty() { self.local.selected_names() } else { names };
                    if let Some(c) = &self.local.cwd {
                        let text: Vec<String> = names.iter().map(|n| c.join(n).display().to_string()).collect();
                        self.egui_ctx.copy_text(text.join("\n"));
                    }
                }
                PaneAction::Chmod(_) => {}
                PaneAction::DragStart(names) => self.start_drag(Side::Local, names),
            }
        }
    }

    pub(crate) fn handle_remote_actions(&mut self, actions: Vec<PaneAction<String>>) {
        for a in actions {
            match a {
                PaneAction::Focus => self.focus = Focus::Remote,
                PaneAction::Navigate(p) => self.user_nav_remote(p),
                PaneAction::Load(p) => {
                    if !self.remote.pending.contains(&p) {
                        self.remote_op(BrowseOp::List(p));
                    }
                }
                PaneAction::Up => {
                    if let Some(p) = self.remote.cwd.as_ref().and_then(|c| c.parent_dir()) {
                        self.user_nav_remote(p);
                    }
                }
                PaneAction::Refresh => self.refresh_remote(),
                PaneAction::Transfer { names, start } => self.transfer_from(Side::Remote, names, None, start),
                PaneAction::Mkdir { enter } => {
                    if let Some(c) = self.remote.cwd.clone() {
                        self.dialogs.push_back(Dialog::Mkdir {
                            dir: c.to_dir_ref(),
                            name: "New directory".into(),
                            enter,
                        });
                    }
                }
                PaneAction::NewFile => {
                    if let Some(c) = self.remote.cwd.clone() {
                        self.dialogs.push_back(Dialog::NewFile { dir: c.to_dir_ref(), name: "new file.txt".into() });
                    }
                }
                PaneAction::Edit(name) | PaneAction::Open(name) => self.edit_remote(&name),
                PaneAction::Rename(name) => {
                    if let Some(c) = self.remote.cwd.clone() {
                        self.dialogs.push_back(Dialog::Rename { dir: c.to_dir_ref(), old: name.clone(), new: name });
                    }
                }
                PaneAction::Delete(names) => {
                    let names = if names.is_empty() { self.remote.selected_names() } else { names };
                    self.confirm_delete(Side::Remote, names);
                }
                PaneAction::CopyPath(names) => {
                    let names = if names.is_empty() { self.remote.selected_names() } else { names };
                    if let (Some(c), Some(site)) = (&self.remote.cwd, &self.conn.site) {
                        let base = HistoryEntry::from_site(site).label();
                        let text: Vec<String> = names.iter().map(|n| format!("{base}{}", rpath::join(c, n))).collect();
                        self.egui_ctx.copy_text(text.join("\n"));
                    }
                }
                PaneAction::Chmod(names) => {
                    let names = if names.is_empty() { self.remote.selected_names() } else { names };
                    if names.is_empty() || !self.conn.caps.chmod {
                        continue;
                    }
                    let Some(c) = self.remote.cwd.clone() else { continue };
                    let mode = self.remote.row(&names[0]).and_then(|r| r.entry.mode).unwrap_or(0o644);
                    let paths = names.iter().map(|n| rpath::join(&c, n)).collect();
                    self.dialogs.push_back(Dialog::chmod(paths, names, mode));
                }
                PaneAction::DragStart(names) => self.start_drag(Side::Remote, names),
            }
        }
    }

    fn confirm_delete(&mut self, side: Side, names: Vec<String>) {
        if names.is_empty() {
            return;
        }
        let (dir, dirs) = match side {
            Side::Local => {
                let Some(c) = self.local.cwd.clone() else { return };
                let dirs: Vec<bool> = names.iter().map(|n| self.local.row(n).is_some_and(|r| r.is_dir())).collect();
                (c.to_dir_ref(), dirs)
            }
            Side::Remote => {
                let Some(c) = self.remote.cwd.clone() else { return };
                let dirs: Vec<bool> = names.iter().map(|n| self.remote.row(n).is_some_and(|r| r.is_dir())).collect();
                (c.to_dir_ref(), dirs)
            }
        };
        self.dialogs.push_back(Dialog::ConfirmDelete { dir, items: names.into_iter().zip(dirs).collect() });
    }

    fn start_drag(&mut self, side: Side, names: Vec<String>) {
        let (src, items) = match side {
            Side::Local => match &self.local.cwd {
                Some(c) => (c.to_dir_ref(), self.local.items(&names)),
                None => return,
            },
            Side::Remote => match &self.remote.cwd {
                Some(c) => (c.to_dir_ref(), self.remote.items(&names)),
                None => return,
            },
        };
        if items.is_empty() {
            return;
        }
        egui::DragAndDrop::set_payload(&self.egui_ctx, DragPayload { from: side, src, items });
    }

    pub(crate) fn drop_payload(&mut self, p: &DragPayload, target: DirRef) {
        match (p.from, &p.src, target) {
            (Side::Local, DirRef::Local(src), DirRef::Remote(dst)) => {
                self.enqueue(Direction::Upload, &p.items, src.clone(), dst, true);
            }
            (Side::Remote, DirRef::Remote(src), DirRef::Local(dst)) => {
                self.enqueue(Direction::Download, &p.items, dst, src.clone(), true);
            }
            _ => {}
        }
    }

    pub(crate) fn os_drop(&mut self, paths: Vec<PathBuf>, target: Option<String>) {
        if self.conn.site.is_none() || self.remote.cwd.is_none() {
            self.error("Not connected", "Connect to a server, then drop files on the remote side to upload them.");
            return;
        }
        let remote_dir = target.or_else(|| self.remote.cwd.clone()).unwrap_or_else(|| "/".into());
        self.local_op(LocalOp::StatForUpload { paths, remote_dir });
    }

    pub(crate) fn run_dialog_local(&self, op: LocalOp) {
        self.local_op(op);
    }

    pub fn shutdown(&mut self) {
        self.save_settings();
        self.engine.cancel_all();
        self.browser.disconnect(self.conn.session + 1);
        self.disconnect_all_tabs();
        self.edits.cleanup();
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_millis(500));
        }
    }
}

pub(crate) fn connect_failure_text(message: &str) -> String {
    let line = crate::browse::connect_failure_line(message);
    let lower = message.to_ascii_lowercase();
    let hint = if lower.contains("refused the connection") {
        "\n\nCheck the host name and port, and that the server is running."
    } else if lower.contains("host name was not found") || lower.contains("could not be looked up") {
        "\n\nCheck the spelling of the host name and your network connection."
    } else if lower.contains("timed out") {
        "\n\nThe server did not answer. Check the host, the port and any firewall in between."
    } else {
        ""
    };
    format!("{line}{hint}")
}
