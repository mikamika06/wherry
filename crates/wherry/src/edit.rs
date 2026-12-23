use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime};

use wherry_core::Site;
use wherry_xfer::{ConflictAction, Direction, JobId, JobState, JobView};

use eframe::egui::{self, RichText};

use crate::app::WherryApp;
use crate::dialogs::Dialog;
use crate::model::{XferItem, build_requests};

#[derive(Clone, Debug, PartialEq)]
pub enum EditState {
    Downloading(JobId),
    Open,
    Changed,
    Uploading(JobId),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct EditedFile {
    pub id: u64,
    pub site: Site,
    pub site_label: String,
    pub remote_dir: String,
    pub name: String,
    pub local: PathBuf,
    pub state: EditState,
    pub seen: Option<(SystemTime, u64)>,
    pub uploads: u32,
}

impl EditedFile {
    pub fn remote_path(&self) -> String {
        wherry_core::path::join(&self.remote_dir, &self.name)
    }

    pub fn dirty(&self) -> bool {
        matches!(self.state, EditState::Changed | EditState::Uploading(_))
    }
}

pub enum EditEvent {
    Opened(u64),
    Changed(u64),
    Uploaded(u64),
    Failed(u64, String),
}

pub struct Edits {
    pub files: Vec<EditedFile>,
    pub root: PathBuf,
    pub next: u64,
    pub last_poll: Option<Instant>,
    pub window_open: bool,
}

pub fn stamp(p: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.modified().ok()?, m.len()))
}

impl Edits {
    pub fn new(root: PathBuf) -> Edits {
        Edits { files: Vec::new(), root, next: 1, last_poll: None, window_open: false }
    }

    pub fn find(&self, site: &Site, remote: &str) -> Option<usize> {
        self.files.iter().position(|f| f.site == *site && f.remote_path() == remote)
    }

    pub fn start(
        &mut self,
        site: &Site,
        remote_dir: &str,
        item: &XferItem,
    ) -> std::io::Result<(u64, Vec<wherry_xfer::TransferRequest>)> {
        let id = self.next;
        self.next += 1;
        let dir = self.root.join(id.to_string());
        std::fs::create_dir_all(&dir)?;
        let reqs = build_requests(
            site,
            Direction::Download,
            &dir,
            remote_dir,
            std::slice::from_ref(item),
            Some(ConflictAction::Overwrite),
        );
        self.files.push(EditedFile {
            id,
            site: site.clone(),
            site_label: site.display_name(),
            remote_dir: remote_dir.to_string(),
            name: item.name.clone(),
            local: dir.join(&item.name),
            state: EditState::Downloading(0),
            seen: None,
            uploads: 0,
        });
        Ok((id, reqs))
    }

    pub fn set_job(&mut self, id: u64, job: JobId, upload: bool) {
        if let Some(f) = self.files.iter_mut().find(|f| f.id == id) {
            f.state = if upload { EditState::Uploading(job) } else { EditState::Downloading(job) };
        }
    }

    pub fn upload_request(&self, id: u64) -> Option<Vec<wherry_xfer::TransferRequest>> {
        let f = self.files.iter().find(|f| f.id == id)?;
        let size = std::fs::metadata(&f.local).ok()?.len();
        let item = XferItem { name: f.name.clone(), is_dir: false, size, modified: None };
        let dir = f.local.parent()?.to_path_buf();
        Some(build_requests(
            &f.site,
            Direction::Upload,
            &dir,
            &f.remote_dir,
            std::slice::from_ref(&item),
            Some(ConflictAction::Overwrite),
        ))
    }

    pub fn on_finished(&mut self, jobs: &[JobView]) -> Vec<EditEvent> {
        let mut out = Vec::new();
        for j in jobs {
            for f in self.files.iter_mut() {
                match f.state.clone() {
                    EditState::Downloading(id) if id == j.id => {
                        if j.state == JobState::Done {
                            f.seen = stamp(&f.local);
                            f.state = EditState::Open;
                            out.push(EditEvent::Opened(f.id));
                        } else {
                            let msg = j.error.clone().unwrap_or_else(|| format!("{:?}", j.state).to_lowercase());
                            f.state = EditState::Failed(msg.clone());
                            out.push(EditEvent::Failed(f.id, msg));
                        }
                    }
                    EditState::Uploading(id) if id == j.id => {
                        if j.state == JobState::Done {
                            f.uploads += 1;
                            f.state = EditState::Open;
                            out.push(EditEvent::Uploaded(f.id));
                        } else {
                            let msg = j.error.clone().unwrap_or_else(|| format!("{:?}", j.state).to_lowercase());
                            f.state = EditState::Changed;
                            out.push(EditEvent::Failed(f.id, msg));
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    pub fn poll(&mut self) -> Vec<EditEvent> {
        let now = Instant::now();
        if self.last_poll.is_some_and(|t| now.duration_since(t).as_millis() < 900) {
            return Vec::new();
        }
        self.last_poll = Some(now);
        let mut out = Vec::new();
        for f in self.files.iter_mut() {
            if f.state != EditState::Open {
                continue;
            }
            let s = stamp(&f.local);
            if s.is_some() && s != f.seen {
                f.seen = s;
                f.state = EditState::Changed;
                out.push(EditEvent::Changed(f.id));
            }
        }
        out
    }

    pub fn mark_uploading(&mut self, id: u64) {
        if let Some(f) = self.files.iter_mut().find(|f| f.id == id) {
            f.seen = stamp(&f.local);
        }
    }

    pub fn keep_changed(&mut self, id: u64) {
        if let Some(f) = self.files.iter_mut().find(|f| f.id == id)
            && f.state == EditState::Changed
        {
            f.state = EditState::Open;
            f.seen = stamp(&f.local);
        }
    }

    pub fn remove(&mut self, id: u64) {
        if let Some(i) = self.files.iter().position(|f| f.id == id) {
            let f = self.files.remove(i);
            if let Some(dir) = f.local.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    pub fn dirty_count(&self) -> usize {
        self.files.iter().filter(|f| f.dirty()).count()
    }

    pub fn get(&self, id: u64) -> Option<&EditedFile> {
        self.files.iter().find(|f| f.id == id)
    }

    pub fn cleanup(&mut self) {
        let _ = std::fs::remove_dir_all(self.root.join("new"));
        let ids: Vec<u64> = self.files.iter().filter(|f| !f.dirty()).map(|f| f.id).collect();
        for id in ids {
            self.remove(id);
        }
        if self.files.is_empty() {
            let _ = std::fs::remove_dir(&self.root);
        }
    }
}

pub fn open_with(editor: &str, path: &Path) -> std::io::Result<()> {
    let editor = editor.trim();
    let mut cmd = if editor.is_empty() {
        system_opener(path)
    } else {
        let mut parts = split_command(editor);
        if parts.is_empty() {
            system_opener(path)
        } else {
            let mut c = Command::new(parts.remove(0));
            c.args(parts);
            c.arg(path);
            c
        }
    };
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    hide_console(&mut cmd);
    cmd.spawn().map(|_| ())
}

#[cfg(target_os = "macos")]
fn system_opener(path: &Path) -> Command {
    let mut c = Command::new("open");
    c.arg(path);
    c
}

#[cfg(windows)]
fn system_opener(path: &Path) -> Command {
    let mut c = Command::new("cmd");
    c.args(["/C", "start", ""]);
    c.arg(path);
    c
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_opener(path: &Path) -> Command {
    let mut c = Command::new("xdg-open");
    c.arg(path);
    c
}

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}

pub fn split_command(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    for ch in s.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(ch);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

impl WherryApp {
    pub(crate) fn edit_remote(&mut self, name: &str) {
        let (Some(site), Some(dir)) = (self.conn.site.clone(), self.remote.cwd.clone()) else { return };
        let Some(item) = self.remote.items(&[name.to_string()]).into_iter().next() else { return };
        if item.is_dir {
            return;
        }
        let remote = wherry_core::path::join(&dir, name);
        if let Some(i) = self.edits.find(&site, &remote) {
            let f = self.edits.files[i].clone();
            match f.state {
                EditState::Open | EditState::Changed => {
                    self.launch_editor(&f.local);
                    return;
                }
                EditState::Downloading(_) | EditState::Uploading(_) => return,
                EditState::Failed(_) => self.edits.remove(f.id),
            }
        }
        match self.edits.start(&site, &dir, &item) {
            Ok((id, reqs)) => {
                self.engine.set_paused(false);
                let jobs = self.engine.enqueue_many(reqs);
                if let Some(job) = jobs.first() {
                    self.edits.set_job(id, *job, false);
                }
                self.snapshot = self.engine.snapshot_shared();
                self.log.status("app", format!("Downloading {remote} to edit it"));
            }
            Err(e) => self.error("View/Edit", format!("Could not create a folder for the copy: {e}")),
        }
    }

    pub(crate) fn open_local(&mut self, path: &Path, edit: bool) {
        let editor = if edit { self.settings.editor.clone() } else { String::new() };
        if let Err(e) = open_with(&editor, path) {
            let what = if editor.trim().is_empty() { "the default application".to_string() } else { editor };
            self.error("Open", format!("Could not open {} with {what}: {e}", path.display()));
        }
    }

    fn launch_editor(&mut self, path: &Path) {
        let editor = self.settings.editor.clone();
        if let Err(e) = open_with(&editor, path) {
            let what = if editor.trim().is_empty() {
                "the default application. Set an editor in Edit > Settings".to_string()
            } else {
                format!("\"{editor}\"")
            };
            self.error("View/Edit", format!("Could not open {} with {what}: {e}", path.display()));
        }
    }

    pub(crate) fn edit_events(&mut self, events: Vec<EditEvent>) {
        for ev in events {
            match ev {
                EditEvent::Opened(id) => {
                    if let Some(f) = self.edits.get(id).cloned() {
                        self.log.status("app", format!("Opening {} in the editor", f.remote_path()));
                        self.launch_editor(&f.local);
                    }
                }
                EditEvent::Changed(id) => {
                    if !self.dialogs.iter().any(|d| matches!(d, Dialog::EditChanged { id: i } if *i == id)) {
                        self.dialogs.push_back(Dialog::EditChanged { id });
                    }
                }
                EditEvent::Uploaded(id) => {
                    if let Some(f) = self.edits.get(id) {
                        self.log.status("app", format!("Uploaded the changes to {}", f.remote_path()));
                    }
                }
                EditEvent::Failed(id, msg) => {
                    if let Some(f) = self.edits.get(id).cloned() {
                        let what = if f.uploads > 0 || f.state == EditState::Changed { "upload" } else { "download" };
                        self.error("View/Edit", format!("Could not {what} {}:\n\n{msg}", f.remote_path()));
                    }
                }
            }
        }
    }

    pub(crate) fn upload_edit(&mut self, id: u64) {
        let Some(reqs) = self.edits.upload_request(id) else {
            self.error("View/Edit", "The local copy is gone, so there is nothing to upload.");
            self.edits.remove(id);
            return;
        };
        self.edits.mark_uploading(id);
        self.engine.set_paused(false);
        let jobs = self.engine.enqueue_many(reqs);
        if let Some(job) = jobs.first() {
            self.edits.set_job(id, *job, true);
        }
        self.snapshot = self.engine.snapshot_shared();
    }

    pub(crate) fn edits_window(&mut self, ctx: &egui::Context) {
        if !self.edits.window_open {
            return;
        }
        let mut open = true;
        let mut upload = None;
        let mut reopen = None;
        let mut stop = None;
        egui::Window::new("Files being edited").open(&mut open).collapsible(false).default_width(560.0).show(
            ctx,
            |ui| {
                if self.edits.files.is_empty() {
                    ui.label(
                        RichText::new("No files are being edited. Right-click a remote file and choose View/Edit.")
                            .color(ui.visuals().weak_text_color()),
                    );
                    return;
                }
                egui::Grid::new("edits_grid").num_columns(4).spacing([12.0, 6.0]).striped(true).show(ui, |ui| {
                    for f in &self.edits.files {
                        ui.label(&f.name).on_hover_text(format!("{}\n{}", f.remote_path(), f.local.display()));
                        ui.label(&f.site_label);
                        let state = match &f.state {
                            EditState::Downloading(_) => "Downloading".to_string(),
                            EditState::Open => "Open".to_string(),
                            EditState::Changed => "Changed, not uploaded".to_string(),
                            EditState::Uploading(_) => "Uploading".to_string(),
                            EditState::Failed(m) => format!("Failed: {m}"),
                        };
                        ui.label(state);
                        ui.horizontal(|ui| {
                            if ui.add_enabled(f.state == EditState::Changed, egui::Button::new("Upload")).clicked() {
                                upload = Some(f.id);
                            }
                            let can_open = matches!(f.state, EditState::Open | EditState::Changed);
                            if ui.add_enabled(can_open, egui::Button::new("Open")).clicked() {
                                reopen = Some(f.local.clone());
                            }
                            if ui.button("Stop editing").clicked() {
                                stop = Some(f.id);
                            }
                        });
                        ui.end_row();
                    }
                });
            },
        );
        self.edits.window_open = open;
        if let Some(id) = upload {
            self.upload_edit(id);
        }
        if let Some(p) = reopen {
            self.launch_editor(&p);
        }
        if let Some(id) = stop {
            self.edits.remove(id);
        }
    }

    pub(crate) fn create_file(&mut self, dir: crate::model::DirRef, name: String) {
        match dir {
            crate::model::DirRef::Local(base) => {
                let p = base.join(&name);
                match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                    Ok(_) => self.refresh_local(),
                    Err(e) => self.error("Create new file", format!("Could not create {}: {e}", p.display())),
                }
            }
            crate::model::DirRef::Remote(base) => {
                let Some(site) = self.conn.site.clone() else { return };
                if self.remote.current_entries().is_some_and(|e| e.iter().any(|x| x.name == name)) {
                    self.error("Create new file", format!("\"{name}\" already exists in {base}."));
                    return;
                }
                let n = self.edits.next;
                self.edits.next += 1;
                let dir = self.edits.root.join("new").join(n.to_string());
                if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join(&name), b"")) {
                    self.error("Create new file", format!("Could not prepare the empty file: {e}"));
                    return;
                }
                let item = XferItem { name, is_dir: false, size: 0, modified: None };
                let reqs = build_requests(&site, Direction::Upload, &dir, &base, std::slice::from_ref(&item), None);
                self.engine.set_paused(false);
                self.engine.enqueue_many(reqs);
                self.snapshot = self.engine.snapshot_shared();
            }
        }
    }

    pub(crate) fn guard_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) || self.quit_confirmed {
            return;
        }
        let dirty = self.edits.dirty_count();
        if dirty == 0 {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if !self.dialogs.iter().any(|d| matches!(d, Dialog::QuitWithEdits)) {
            self.dialogs.push_front(Dialog::QuitWithEdits);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wherry_xfer::Verification;

    fn job(id: JobId, state: JobState) -> JobView {
        JobView {
            id,
            parent: None,
            site_name: "s".into(),
            direction: Direction::Download,
            local: PathBuf::new(),
            remote: String::new(),
            is_dir: false,
            size: None,
            transferred: 0,
            resumed_from: 0,
            state,
            speed_bps: 0.0,
            eta_secs: None,
            attempts: 1,
            error: None,
            verification: Verification::default(),
            checking: None,
            started: None,
            finished: None,
        }
    }

    #[test]
    fn split_command_handles_quotes() {
        assert_eq!(split_command("code --wait"), vec!["code", "--wait"]);
        assert_eq!(
            split_command("\"C:\\Program Files\\Notepad++\\notepad++.exe\" -multiInst"),
            vec!["C:\\Program Files\\Notepad++\\notepad++.exe", "-multiInst"]
        );
        assert_eq!(split_command("  gedit  "), vec!["gedit"]);
        assert!(split_command("   ").is_empty());
    }

    #[test]
    fn lifecycle_download_change_upload() {
        let tmp = tempfile::tempdir().unwrap();
        let mut edits = Edits::new(tmp.path().join("edit"));
        let site = Site { host: "h".into(), user: "u".into(), ..Site::default() };
        let item = XferItem { name: "index.html".into(), is_dir: false, size: 3, modified: None };
        let (id, reqs) = edits.start(&site, "/www", &item).unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].remote, "/www/index.html");
        assert_eq!(reqs[0].conflict, Some(ConflictAction::Overwrite));
        edits.set_job(id, 7, false);
        let local = edits.get(id).unwrap().local.clone();
        std::fs::write(&local, b"old").unwrap();
        let ev = edits.on_finished(&[job(7, JobState::Done)]);
        assert!(matches!(ev.as_slice(), [EditEvent::Opened(i)] if *i == id));
        assert!(edits.poll().is_empty());
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&local, b"new text").unwrap();
        edits.last_poll = None;
        let ev = edits.poll();
        assert!(matches!(ev.as_slice(), [EditEvent::Changed(i)] if *i == id));
        assert_eq!(edits.dirty_count(), 1);
        let up = edits.upload_request(id).unwrap();
        assert_eq!(up[0].direction, Direction::Upload);
        assert_eq!(up[0].size, Some(8));
        edits.set_job(id, 9, true);
        let ev = edits.on_finished(&[job(9, JobState::Done)]);
        assert!(matches!(ev.as_slice(), [EditEvent::Uploaded(i)] if *i == id));
        assert_eq!(edits.dirty_count(), 0);
        edits.last_poll = None;
        assert!(edits.poll().is_empty());
        edits.cleanup();
        assert!(!local.exists());
    }

    #[test]
    fn failed_download_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let mut edits = Edits::new(tmp.path().to_path_buf());
        let item = XferItem { name: "a".into(), is_dir: false, size: 1, modified: None };
        let (id, _) = edits.start(&Site::default(), "/", &item).unwrap();
        edits.set_job(id, 3, false);
        let mut j = job(3, JobState::Failed);
        j.error = Some("Permission denied".into());
        let ev = edits.on_finished(&[j]);
        assert!(matches!(ev.as_slice(), [EditEvent::Failed(i, m)] if *i == id && m == "Permission denied"));
    }
}
