use std::path::PathBuf;

use eframe::egui::{self, Id, Key, RichText, TextEdit};
use wherry_core::{HostKeyCheck, TrustDecision, path as rpath};
use wherry_xfer::{ConflictAction, ConflictAnswer, ConflictPrompt, Direction};

use crate::app::WherryApp;
use crate::browse::BrowseOp;
use crate::localfs::LocalOp;
use crate::model::DirRef;
use crate::prompt::PromptRequest;
use crate::settings::{Overwrite, Settings};
use crate::{fmt, sites};

pub enum Dialog {
    Error { title: String, message: String },
    ConfirmDelete { dir: DirRef, items: Vec<(String, bool)> },
    Mkdir { dir: DirRef, name: String, enter: bool },
    NewFile { dir: DirRef, name: String },
    EditChanged { id: u64 },
    SyncMissing { side: crate::model::Side, path: String },
    QuitWithEdits,
    Rename { dir: DirRef, old: String, new: String },
    Chmod { paths: Vec<String>, names: Vec<String>, mode: u32, octal: String },
    Settings(Box<Settings>),
    About,
    Import { path: String, report: Option<String> },
    SavePasswords { password: String, repeat: String, error: Option<String>, focused: bool },
    UnlockPasswords { password: String, error: Option<String>, focused: bool },
}

impl Dialog {
    pub fn save_passwords() -> Dialog {
        Dialog::SavePasswords { password: String::new(), repeat: String::new(), error: None, focused: false }
    }

    pub fn unlock_passwords() -> Dialog {
        Dialog::UnlockPasswords { password: String::new(), error: None, focused: false }
    }

    pub fn chmod(paths: Vec<String>, names: Vec<String>, mode: u32) -> Dialog {
        Dialog::Chmod { paths, names, mode, octal: fmt::mode_octal(mode) }
    }
}

pub struct PromptUi {
    pub req: Option<PromptRequest>,
    pub always: bool,
    pub secret: String,
    pub focused: bool,
}

impl PromptUi {
    pub fn new(req: PromptRequest) -> PromptUi {
        PromptUi { req: Some(req), always: false, secret: String::new(), focused: false }
    }
}

pub struct ConflictUi {
    pub prompt: ConflictPrompt,
    pub action: ConflictAction,
    pub rename_to: String,
    pub apply_to_all: bool,
}

impl ConflictUi {
    pub fn new(prompt: ConflictPrompt) -> ConflictUi {
        let name = rpath::file_name(&prompt.target_path).to_string();
        let rename_to = suggest_rename(&name);
        ConflictUi { prompt, action: ConflictAction::Overwrite, rename_to, apply_to_all: false }
    }
}

fn ext_start(name: &str) -> Option<usize> {
    let lower = name.to_ascii_lowercase();
    match [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"].iter().find(|e| lower.ends_with(*e) && lower.len() > e.len()) {
        Some(e) => Some(name.len() - e.len()),
        None => name.rfind('.').filter(|i| *i > 0),
    }
}

pub fn secret_title(prompt: &str) -> &'static str {
    let p = prompt.to_ascii_lowercase();
    if p.contains("passphrase") {
        "Enter key passphrase"
    } else if p.contains("secret") {
        "Enter secret key"
    } else {
        "Enter password"
    }
}

pub fn suggest_rename(name: &str) -> String {
    match ext_start(name) {
        Some(i) => format!("{} (1){}", &name[..i], &name[i..]),
        None => format!("{name} (1)"),
    }
}

pub fn stem_len(name: &str) -> usize {
    match ext_start(name) {
        Some(i) => name[..i].chars().count(),
        None => name.chars().count(),
    }
}

fn select_chars(ctx: &egui::Context, id: Id, from: usize, to: usize) {
    use egui::text::{CCursor, CCursorRange};
    let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(from), CCursor::new(to))));
    state.store(ctx, id);
}

enum Outcome {
    None,
    Close,
    Ok,
}

fn buttons(ui: &mut egui::Ui, ok: &str, cancel: Option<&str>) -> Outcome {
    let mut out = Outcome::None;
    ui.add_space(8.0);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 24.0),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            if let Some(c) = cancel
                && ui.add(egui::Button::new(c).min_size(egui::vec2(80.0, 22.0))).clicked()
            {
                out = Outcome::Close;
            }
            if ui.add(egui::Button::new(ok).min_size(egui::vec2(80.0, 22.0))).clicked() {
                out = Outcome::Ok;
            }
        },
    );
    out
}

fn password_field(ui: &mut egui::Ui, id: &str, value: &mut String) -> egui::Response {
    ui.add(TextEdit::singleline(value).password(true).desired_width(f32::INFINITY).id(Id::unique(id)))
}

fn error_line(ui: &mut egui::Ui, error: &Option<String>) {
    if let Some(e) = error {
        ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
    }
}

fn field(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).strong());
    ui.add(egui::Label::new(value).wrap());
    ui.end_row();
}

fn mono(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).strong());
    ui.add(egui::Label::new(RichText::new(value).monospace()).wrap());
    ui.end_row();
}

fn esc(ctx: &egui::Context) -> bool {
    ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
}

fn enter(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(Key::Enter))
}

impl WherryApp {
    pub(crate) fn show_dialogs(&mut self, ctx: &egui::Context) {
        if !self.prompts.is_empty() {
            self.show_prompt(ctx);
            return;
        }
        if self.conflict.is_none()
            && let Some(c) = &self.snapshot.conflict
            && !self.answered_conflicts.contains(&c.id)
        {
            self.conflict = Some(ConflictUi::new(c.clone()));
        }
        if self.conflict.is_some() {
            self.show_conflict(ctx);
            return;
        }
        if !self.dialogs.is_empty() {
            self.show_dialog(ctx);
        }
    }

    fn show_prompt(&mut self, ctx: &egui::Context) {
        let Some(p) = self.prompts.front_mut() else { return };
        let mut answer: Option<bool> = None;
        egui::Modal::new(Id::unique("wherry_prompt")).show(ctx, |ui| {
            ui.set_width(520.0);
            match &p.req {
                Some(PromptRequest::HostKey { info, .. }) => {
                    let changed = matches!(info.check, HostKeyCheck::Changed { .. });
                    ui.heading(if changed { "Warning: the host key has changed" } else { "Unknown host key" });
                    ui.add_space(4.0);
                    if changed {
                        ui.label(RichText::new("The server sent a different host key than the one saved for it. Someone may be intercepting the connection, or the server was reinstalled.").color(ui.visuals().error_fg_color));
                    } else {
                        ui.label("The server's host key is unknown. There is no guarantee that the server is the computer you think it is.");
                    }
                    ui.add_space(6.0);
                    egui::Grid::new("hostkey_grid").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                        field(ui, "Host:", &format!("{}:{}", info.host, info.port));
                        field(ui, "Key type:", &info.key_type);
                        mono(ui, "SHA-256 fingerprint:", &info.fingerprint_sha256);
                        if let HostKeyCheck::Changed { old_fingerprint } = &info.check {
                            mono(ui, "Saved fingerprint:", old_fingerprint);
                        }
                    });
                    ui.add_space(6.0);
                    ui.checkbox(&mut p.always, "Always trust this host, add this key to the cache");
                    ui.label("Trust this host and carry on connecting?");
                    match buttons(ui, "OK", Some("Cancel")) {
                        Outcome::Ok => answer = Some(true),
                        Outcome::Close => answer = Some(false),
                        Outcome::None => {}
                    }
                }
                Some(PromptRequest::Certificate { info, .. }) => {
                    ui.heading("Unknown certificate");
                    ui.add_space(4.0);
                    ui.label("The server's certificate is not trusted. Check its details before you continue.");
                    ui.add_space(6.0);
                    egui::Grid::new("cert_grid").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                        field(ui, "Host:", &format!("{}:{}", info.host, info.port));
                        field(ui, "Subject:", &info.subject);
                        field(ui, "Issuer:", &info.issuer);
                        field(ui, "Valid from:", &info.not_before);
                        field(ui, "Valid until:", &info.not_after);
                        mono(ui, "SHA-256 fingerprint:", &info.fingerprint_sha256);
                        ui.label(RichText::new("Reason:").strong());
                        ui.label(RichText::new(&info.reason).color(ui.visuals().warn_fg_color));
                        ui.end_row();
                    });
                    ui.add_space(6.0);
                    ui.checkbox(&mut p.always, "Always trust this certificate in future sessions");
                    match buttons(ui, "OK", Some("Cancel")) {
                        Outcome::Ok => answer = Some(true),
                        Outcome::Close => answer = Some(false),
                        Outcome::None => {}
                    }
                }
                Some(PromptRequest::Secret { site, prompt, .. }) => {
                    ui.heading(secret_title(prompt));
                    ui.add_space(4.0);
                    ui.label(format!("Server: {site}"));
                    ui.label(prompt.as_str());
                    ui.add_space(4.0);
                    let resp = ui.add(TextEdit::singleline(&mut p.secret).password(true).desired_width(f32::INFINITY));
                    if !p.focused {
                        resp.request_focus();
                        p.focused = true;
                    }
                    if resp.lost_focus() && enter(ctx) {
                        answer = Some(true);
                    }
                    ui.label(RichText::new("Kept in memory for this session only, never written to disk.").small().color(ui.visuals().weak_text_color()));
                    match buttons(ui, "OK", Some("Cancel")) {
                        Outcome::Ok => answer = Some(true),
                        Outcome::Close => answer = Some(false),
                        Outcome::None => {}
                    }
                }
                None => answer = Some(false),
            }
        });
        if answer.is_none() && esc(ctx) {
            answer = Some(false);
        }
        let Some(ok) = answer else { return };
        let Some(mut p) = self.prompts.pop_front() else { return };
        match p.req.take() {
            Some(PromptRequest::HostKey { reply, .. }) => {
                let d = match (ok, p.always) {
                    (false, _) => TrustDecision::Reject,
                    (true, false) => TrustDecision::AcceptOnce,
                    (true, true) => TrustDecision::AcceptAlways,
                };
                let _ = reply.send(d);
            }
            Some(PromptRequest::Certificate { reply, .. }) => {
                let d = match (ok, p.always) {
                    (false, _) => TrustDecision::Reject,
                    (true, false) => TrustDecision::AcceptOnce,
                    (true, true) => TrustDecision::AcceptAlways,
                };
                let _ = reply.send(d);
            }
            Some(PromptRequest::Secret { reply, .. }) => {
                let _ = reply.send(ok.then(|| std::mem::take(&mut p.secret)));
            }
            None => {}
        }
    }

    fn show_conflict(&mut self, ctx: &egui::Context) {
        let Some(c) = self.conflict.as_mut() else { return };
        let mut done: Option<bool> = None;
        egui::Modal::new(Id::unique("wherry_conflict")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading("Target file already exists");
            ui.add_space(4.0);
            ui.label("The target file already exists. Please choose an action.");
            ui.add_space(6.0);
            let (src_label, dst_label) = match c.prompt.direction {
                Direction::Upload => ("Source file (local):", "Target file (remote):"),
                Direction::Download => ("Source file (remote):", "Target file (local):"),
            };
            egui::Grid::new("conflict_grid").num_columns(2).spacing([10.0, 3.0]).show(ui, |ui| {
                field(ui, src_label, &c.prompt.source_path);
                let size = c
                    .prompt
                    .source_size
                    .map(|s| format!("{} bytes", fmt::thousands(s)))
                    .unwrap_or_else(|| "unknown size".into());
                field(ui, "", &format!("{size}, {}", modified(c.prompt.source_modified)));
                field(ui, dst_label, &c.prompt.target_path);
                field(
                    ui,
                    "",
                    &format!("{} bytes, {}", fmt::thousands(c.prompt.target_size), modified(c.prompt.target_modified)),
                );
            });
            ui.add_space(6.0);
            ui.separator();
            ui.label(RichText::new("Action:").strong());
            for a in [
                ConflictAction::Overwrite,
                ConflictAction::OverwriteIfNewer,
                ConflictAction::OverwriteIfDifferentSize,
                ConflictAction::Resume,
                ConflictAction::Rename,
                ConflictAction::Skip,
            ] {
                let enabled = a != ConflictAction::Resume || c.prompt.resume_possible;
                ui.add_enabled_ui(enabled, |ui| {
                    ui.radio_value(&mut c.action, a, a.label());
                });
                if a == ConflictAction::Rename && c.action == ConflictAction::Rename {
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.label("New name:");
                        ui.add(TextEdit::singleline(&mut c.rename_to).desired_width(280.0));
                    });
                }
            }
            ui.add_space(4.0);
            ui.checkbox(&mut c.apply_to_all, "Always use this action");
            match buttons(ui, "OK", Some("Cancel")) {
                Outcome::Ok => done = Some(true),
                Outcome::Close => done = Some(false),
                Outcome::None => {}
            }
        });
        if done.is_none() && esc(ctx) {
            done = Some(false);
        }
        let Some(ok) = done else { return };
        let Some(c) = self.conflict.take() else { return };
        let answer = if ok {
            ConflictAnswer {
                action: c.action,
                rename_to: (c.action == ConflictAction::Rename)
                    .then(|| c.rename_to.trim().to_string())
                    .filter(|s| !s.is_empty()),
                apply_to_all: c.apply_to_all,
            }
        } else {
            ConflictAnswer { action: ConflictAction::Skip, rename_to: None, apply_to_all: false }
        };
        self.answered_conflicts.insert(c.prompt.id);
        self.engine.answer_conflict(c.prompt.id, answer);
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let icon = self.about_icon(ctx);
        let edits: Vec<(u64, String, String)> = self
            .edits
            .files
            .iter()
            .map(|f| (f.id, f.local.display().to_string(), format!("{} {}", f.site_label, f.remote_path())))
            .collect();
        let Some(d) = self.dialogs.front_mut() else { return };
        let mut outcome = Outcome::None;
        let modal = egui::Modal::new(Id::unique("wherry_dialog")).show(ctx, |ui| match d {
            Dialog::Error { title, message } => {
                ui.set_width(440.0);
                ui.heading(title.as_str());
                ui.add_space(4.0);
                ui.add(egui::Label::new(message.as_str()).wrap());
                outcome = buttons(ui, "OK", None);
                if enter(ctx) {
                    outcome = Outcome::Close;
                }
            }
            Dialog::ConfirmDelete { dir, items } => {
                ui.set_width(440.0);
                ui.heading("Confirm deletion");
                ui.add_space(4.0);
                let dirs = items.iter().filter(|(_, d)| *d).count();
                let files = items.len() - dirs;
                let place = match dir {
                    DirRef::Local(_) => "from your computer",
                    DirRef::Remote(_) => "from the server",
                };
                let mut what = Vec::new();
                if files > 0 {
                    what.push(fmt::plural(files, "file", "files"));
                }
                if dirs > 0 {
                    what.push(fmt::plural(dirs, "directory", "directories"));
                }
                ui.label(format!("Really delete {} {place}?", what.join(" and ")));
                if dirs > 0 {
                    ui.label(
                        RichText::new("Directories are deleted with everything inside them.")
                            .color(ui.visuals().warn_fg_color),
                    );
                }
                ui.add_space(4.0);
                for (name, is_dir) in items.iter().take(6) {
                    ui.label(format!("  {}{}", name, if *is_dir { "/" } else { "" }));
                }
                if items.len() > 6 {
                    ui.label(format!("  and {} more", items.len() - 6));
                }
                outcome = buttons(ui, "Yes", Some("No"));
                if matches!(outcome, Outcome::None) && enter(ctx) && !ctx.egui_wants_keyboard_input() {
                    outcome = Outcome::Ok;
                }
            }
            Dialog::NewFile { name, .. } => {
                ui.set_width(420.0);
                ui.heading("Create new file");
                ui.add_space(4.0);
                ui.label("Please enter the name of the file which should be created:");
                let r = ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY).id(Id::unique("newfile_name")));
                if !r.has_focus() && !r.lost_focus() {
                    r.request_focus();
                }
                if r.gained_focus() {
                    select_chars(ctx, r.id, 0, stem_len(name));
                }
                if r.lost_focus() && enter(ctx) {
                    outcome = Outcome::Ok;
                } else {
                    outcome = buttons(ui, "OK", Some("Cancel"));
                }
            }
            Dialog::EditChanged { id } => {
                ui.set_width(480.0);
                ui.heading("File has changed");
                ui.add_space(4.0);
                match edits.iter().find(|(i, _, _)| i == id) {
                    Some((_, local, remote)) => {
                        ui.label("The file you are editing was saved:");
                        ui.label(RichText::new(local.as_str()).monospace());
                        ui.add_space(2.0);
                        ui.label("Upload it back to the server, over the original?");
                        ui.label(RichText::new(remote.as_str()).monospace());
                    }
                    None => {
                        ui.label("The file is no longer being edited.");
                    }
                }
                outcome = buttons(ui, "Upload", Some("Not now"));
            }
            Dialog::SyncMissing { side, path } => {
                ui.set_width(460.0);
                ui.heading("Folder not found");
                ui.add_space(4.0);
                let place = if *side == crate::model::Side::Remote { "on the server" } else { "on this computer" };
                ui.label(format!("Synchronized browsing needs this folder {place}, and it does not exist:"));
                ui.label(RichText::new(path.as_str()).monospace());
                ui.label("Create it, or turn synchronized browsing off?");
                outcome = buttons(ui, "Create it", Some("Turn off"));
            }
            Dialog::QuitWithEdits => {
                ui.set_width(440.0);
                ui.heading("Edited files not uploaded");
                ui.add_space(4.0);
                ui.label("Some files you edited have changes that were not uploaded to the server. Quit anyway?");
                ui.label(
                    RichText::new("The local copies stay in the temporary folder.")
                        .color(ui.visuals().weak_text_color()),
                );
                outcome = buttons(ui, "Quit", Some("Cancel"));
            }
            Dialog::Mkdir { name, .. } => {
                ui.set_width(420.0);
                ui.heading("Create directory");
                ui.add_space(4.0);
                ui.label("Please enter the name of the directory which should be created:");
                let r = ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY).id(Id::unique("mkdir_name")));
                if !r.has_focus() && !r.lost_focus() {
                    r.request_focus();
                }
                if r.gained_focus() {
                    select_chars(ctx, r.id, 0, name.chars().count());
                }
                if r.lost_focus() && enter(ctx) {
                    outcome = Outcome::Ok;
                } else {
                    outcome = buttons(ui, "OK", Some("Cancel"));
                }
            }
            Dialog::Rename { old, new, .. } => {
                ui.set_width(420.0);
                ui.heading("Rename");
                ui.add_space(4.0);
                ui.label(format!("New name for \"{old}\":"));
                let r = ui.add(TextEdit::singleline(new).desired_width(f32::INFINITY).id(Id::unique("rename_name")));
                if !r.has_focus() && !r.lost_focus() {
                    r.request_focus();
                }
                if r.gained_focus() {
                    select_chars(ctx, r.id, 0, stem_len(new));
                }
                if r.lost_focus() && enter(ctx) {
                    outcome = Outcome::Ok;
                } else {
                    outcome = buttons(ui, "OK", Some("Cancel"));
                }
            }
            Dialog::Chmod { names, mode, octal, .. } => {
                ui.set_width(420.0);
                ui.heading("Change file attributes");
                ui.add_space(4.0);
                if names.len() == 1 {
                    ui.label(format!("Please select the new attributes for \"{}\".", names[0]));
                } else {
                    ui.label(format!("Please select the new attributes for {} items.", names.len()));
                }
                ui.add_space(4.0);
                let before = *mode;
                egui::Grid::new("chmod_grid").num_columns(4).spacing([14.0, 4.0]).show(ui, |ui| {
                    for (label, shift) in [("Owner", 6u32), ("Group", 3), ("Public", 0)] {
                        ui.label(RichText::new(format!("{label} permissions:")).strong());
                        for (bit, name) in [(4u32, "Read"), (2, "Write"), (1, "Execute")] {
                            let mask = bit << shift;
                            let mut on = *mode & mask != 0;
                            if ui.checkbox(&mut on, name).changed() {
                                if on {
                                    *mode |= mask;
                                } else {
                                    *mode &= !mask;
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
                if *mode != before {
                    *octal = fmt::mode_octal(*mode);
                }
                ui.horizontal(|ui| {
                    ui.label("Numeric value:");
                    let r = ui.add(TextEdit::singleline(octal).desired_width(60.0));
                    if r.changed()
                        && let Some(m) = fmt::parse_octal(octal)
                    {
                        *mode = m;
                    }
                    if fmt::parse_octal(octal).is_none() {
                        ui.label(RichText::new("not a valid octal mode").color(ui.visuals().error_fg_color));
                    }
                });
                outcome = buttons(ui, "OK", Some("Cancel"));
            }
            Dialog::Settings(s) => {
                ui.set_width(460.0);
                ui.heading("Settings");
                ui.add_space(6.0);
                egui::Grid::new("settings_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Parallel transfers:");
                    ui.add(egui::DragValue::new(&mut s.parallel).range(1..=10));
                    ui.end_row();
                    ui.label("Verify checksums:");
                    ui.checkbox(&mut s.verify_checksums, "Compare checksums after each transfer when possible");
                    ui.end_row();
                    ui.label("When a file exists:");
                    egui::ComboBox::from_id_salt("default_overwrite")
                        .selected_text(s.default_overwrite.label())
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for o in Overwrite::ALL {
                                ui.selectable_value(&mut s.default_overwrite, o, o.label());
                            }
                        });
                    ui.end_row();
                    ui.label("Timestamps:");
                    ui.checkbox(&mut s.preserve_timestamps, "Preserve modification times of transferred files");
                    ui.end_row();
                    crate::speedlimit::settings_rows(ui, s);
                    ui.label("Editor:");
                    ui.add(
                        TextEdit::singleline(&mut s.editor)
                            .desired_width(280.0)
                            .hint_text("system default, or a command such as code --wait"),
                    );
                    ui.end_row();
                });
                outcome = buttons(ui, "OK", Some("Cancel"));
            }
            Dialog::About => {
                ui.set_width(420.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Image::new(&icon).fit_to_exact_size(egui::vec2(64.0, 64.0)));
                    ui.vertical(|ui| {
                        ui.heading("Wherry");
                        ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                        ui.label("Dual-pane file transfer for SFTP, FTP/FTPS, S3 and WebDAV.");
                    });
                });
                ui.add_space(8.0);
                ui.label("Not affiliated with FileZilla or Tim Kosse.");
                ui.label(format!("Licence: {}", env!("CARGO_PKG_LICENSE")));
                ui.label("A wherry is a light river boat that carried goods and people between two banks.");
                outcome = buttons(ui, "OK", None);
            }
            Dialog::Import { path, report } => {
                ui.set_width(520.0);
                ui.heading("Import FileZilla sites");
                ui.add_space(4.0);
                ui.label("Import the Site Manager entries of FileZilla (sitemanager.xml).");
                let defaults = sites::filezilla_default_paths();
                if defaults.is_empty() {
                    ui.label(
                        RichText::new("No FileZilla configuration was found in the usual places.")
                            .color(ui.visuals().weak_text_color()),
                    );
                } else {
                    ui.label("Found:");
                    for p in &defaults {
                        if ui.link(p.display().to_string()).clicked() {
                            *path = p.display().to_string();
                        }
                    }
                }
                ui.horizontal(|ui| {
                    ui.label("File:");
                    ui.add(
                        TextEdit::singleline(path).desired_width(f32::INFINITY).hint_text("path to sitemanager.xml"),
                    );
                });
                if let Some(r) = report {
                    ui.add_space(4.0);
                    let mut lines = r.lines();
                    if let Some(first) = lines.next() {
                        ui.label(RichText::new(first).strong());
                    }
                    let rest: Vec<&str> = lines.collect();
                    if !rest.is_empty() {
                        egui::Frame::new()
                            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                            .inner_margin(egui::Margin::same(4))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("import_report")
                                    .max_height(220.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        for l in rest {
                                            ui.add(egui::Label::new(l).wrap());
                                        }
                                    });
                            });
                    }
                }
                outcome = buttons(ui, "Import", Some("Close"));
            }
            Dialog::SavePasswords { password, repeat, error, focused } => {
                ui.set_width(460.0);
                ui.heading("Save passwords");
                ui.add_space(4.0);
                ui.label("No system keychain (GNOME Keyring or KWallet) was found. Wherry can keep your saved passwords in an encrypted file, locked with a master password.");
                ui.add_space(6.0);
                ui.label("Master password:");
                let first = password_field(ui, "master_password", password);
                ui.label("Repeat master password:");
                let second = password_field(ui, "master_password_repeat", repeat);
                if !*focused {
                    first.request_focus();
                    *focused = true;
                }
                error_line(ui, error);
                let submitted = (first.lost_focus() || second.lost_focus()) && enter(ctx);
                outcome = buttons(ui, "Use master password", Some("Only for this session"));
                if submitted {
                    outcome = Outcome::Ok;
                }
            }
            Dialog::UnlockPasswords { password, error, focused } => {
                ui.set_width(420.0);
                ui.heading("Unlock saved passwords");
                ui.add_space(4.0);
                ui.label("Master password:");
                let r = password_field(ui, "unlock_password", password);
                if !*focused {
                    r.request_focus();
                    *focused = true;
                }
                error_line(ui, error);
                let submitted = r.lost_focus() && enter(ctx);
                outcome = buttons(ui, "Unlock", Some("Skip"));
                if submitted {
                    outcome = Outcome::Ok;
                }
            }
        });
        if matches!(outcome, Outcome::None) && (modal.backdrop_response.clicked() || esc(ctx)) {
            outcome = Outcome::Close;
        }
        match outcome {
            Outcome::None => {}
            Outcome::Close => {
                if let Some(d) = self.dialogs.pop_front() {
                    self.dialog_closed(d);
                }
            }
            Outcome::Ok => self.dialog_ok(),
        }
    }

    fn dialog_closed(&mut self, d: Dialog) {
        match d {
            Dialog::SyncMissing { .. } => self.sync_missing_declined(),
            Dialog::SavePasswords { .. } => self.store.decline_password_file(),
            Dialog::UnlockPasswords { .. } => self.connect_deferred(),
            _ => {}
        }
    }

    fn dialog_ok(&mut self) {
        let Some(d) = self.dialogs.pop_front() else { return };
        match d {
            Dialog::Error { .. } | Dialog::About => {}
            Dialog::EditChanged { id } => self.upload_edit(id),
            Dialog::SyncMissing { side, path } => self.sync_create_missing(side, path),
            Dialog::QuitWithEdits => {
                self.quit_confirmed = true;
                self.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Dialog::NewFile { dir, name } => {
                let name = name.trim().to_string();
                if name.is_empty() || name.contains('/') {
                    return;
                }
                self.create_file(dir, name);
            }
            Dialog::ConfirmDelete { dir, items } => match dir {
                DirRef::Local(base) => {
                    let paths: Vec<PathBuf> = items.iter().map(|(n, _)| base.join(n)).collect();
                    self.local.sel.clear();
                    self.log.status("local", format!("Deleting {} item(s) in {}", paths.len(), base.display()));
                    self.run_dialog_local(LocalOp::Delete(paths));
                }
                DirRef::Remote(base) => {
                    let paths = items.into_iter().map(|(n, d)| (rpath::join(&base, &n), d)).collect();
                    self.remote.sel.clear();
                    self.remote_op(BrowseOp::Delete(paths));
                }
            },
            Dialog::Mkdir { dir, name, enter } => {
                let name = name.trim().to_string();
                if name.is_empty() {
                    return;
                }
                match dir {
                    DirRef::Local(base) if enter => {
                        let p = base.join(&name);
                        match std::fs::create_dir(&p) {
                            Ok(()) => {
                                self.refresh_local();
                                self.user_nav_local(p);
                            }
                            Err(e) => self.error("Create directory", format!("Could not create {}: {e}", p.display())),
                        }
                    }
                    DirRef::Local(base) => self.run_dialog_local(LocalOp::Mkdir(base.join(name))),
                    DirRef::Remote(base) => {
                        let p = rpath::join(&base, &name);
                        self.remote_op(BrowseOp::Mkdir(p.clone()));
                        if enter {
                            self.user_nav_remote(p);
                        }
                    }
                }
            }
            Dialog::Rename { dir, old, new } => {
                let new = new.trim().to_string();
                if new.is_empty() || new == old {
                    return;
                }
                match dir {
                    DirRef::Local(base) => {
                        self.run_dialog_local(LocalOp::Rename { from: base.join(&old), to: base.join(&new) })
                    }
                    DirRef::Remote(base) => self
                        .remote_op(BrowseOp::Rename { from: rpath::join(&base, &old), to: rpath::join(&base, &new) }),
                }
            }
            Dialog::Chmod { paths, mode, octal, .. } => {
                let mode = fmt::parse_octal(&octal).unwrap_or(mode);
                self.remote_op(BrowseOp::Chmod { paths, mode });
            }
            Dialog::Settings(s) => self.apply_settings(*s),
            Dialog::SavePasswords { password, repeat, .. } => {
                let problem = if password.is_empty() {
                    Some("Enter a master password.".to_string())
                } else if password != repeat {
                    Some("The passwords do not match.".to_string())
                } else {
                    self.store.create_password_file(&password).err().map(|e| format!("{e}."))
                };
                match problem {
                    Some(p) => self.dialogs.push_front(Dialog::SavePasswords {
                        password,
                        repeat,
                        error: Some(p),
                        focused: false,
                    }),
                    None => self.log.status("app", "Saved passwords are kept in an encrypted file"),
                }
            }
            Dialog::UnlockPasswords { password, .. } => match self.store.unlock_password_file(&password) {
                Ok(()) => {
                    self.log.status("app", "Saved passwords unlocked");
                    self.connect_deferred();
                }
                Err(e) => self.dialogs.push_front(Dialog::UnlockPasswords {
                    password: String::new(),
                    error: Some(format!("{e}.")),
                    focused: false,
                }),
            },
            Dialog::Import { path, .. } => {
                let p = PathBuf::from(path.trim());
                let report = if path.trim().is_empty() {
                    "Choose a file first.".to_string()
                } else {
                    match sites::import_filezilla_file(&p, &mut self.store) {
                        Ok(r) => {
                            let mut text = format!("{}.", r.summary());
                            for k in &r.skipped {
                                text.push_str(&format!("\nSkipped: {k}"));
                            }
                            for w in &r.warnings {
                                text.push_str(&format!("\n{w}"));
                            }
                            self.log.status("app", format!("FileZilla import from {}: {}", p.display(), r.summary()));
                            text
                        }
                        Err(e) => format!("Import failed: {e}"),
                    }
                };
                self.dialogs.push_front(Dialog::Import { path, report: Some(report) });
            }
        }
    }

    fn about_icon(&mut self, ctx: &egui::Context) -> egui::TextureHandle {
        if let Some(t) = &self.about_texture {
            return t.clone();
        }
        let size = 64;
        let img = egui::ColorImage::from_rgba_unmultiplied([size, size], &crate::icons::app_icon_rgba(size as u32));
        let t = ctx.load_texture("wherry_about_icon", img, egui::TextureOptions::LINEAR);
        self.about_texture = Some(t.clone());
        t
    }
}

fn modified(t: Option<i64>) -> String {
    match t {
        Some(_) => fmt::local_datetime_seconds(t),
        None => "date unknown".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_titles_follow_the_prompt() {
        assert_eq!(secret_title("Password for demo@example.com"), "Enter password");
        assert_eq!(secret_title("Secret access key for AKIA"), "Enter secret key");
        assert_eq!(secret_title("Passphrase for key /home/u/.ssh/id_ed25519"), "Enter key passphrase");
    }

    #[test]
    fn rename_suggestions() {
        assert_eq!(suggest_rename("report.pdf"), "report (1).pdf");
        assert_eq!(suggest_rename("Makefile"), "Makefile (1)");
        assert_eq!(suggest_rename(".env"), ".env (1)");
        assert_eq!(suggest_rename("archive-2026.tar.gz"), "archive-2026 (1).tar.gz");
        assert_eq!(suggest_rename(".tar.gz"), ".tar (1).gz");
        assert_eq!(stem_len("index.html"), 5);
        assert_eq!(stem_len("archive-2026.tar.gz"), 12);
        assert_eq!(stem_len("Makefile"), 8);
        assert_eq!(stem_len(".env"), 4);
    }
}
