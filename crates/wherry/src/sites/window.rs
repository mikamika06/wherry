use std::collections::HashMap;
use std::path::PathBuf;

use eframe::egui::collapsing_header::CollapsingState;
use eframe::egui::{self, Align, Id, Key, Layout, RichText, Sense, Stroke, TextEdit, Vec2};
use wherry_core::{AuthKind, FtpMode, Protocol, S3UrlStyle, Site};

use super::session::{EditorTab, ManagerSession, Selection};
use super::store::uses_secret;
use super::{SiteManagerAction, SiteStore, auth_kinds, folders};

const TREE_WIDTH: f32 = 260.0;
const BUTTON_HEIGHT: f32 = 24.0;
const ROW_HEIGHT: f32 = 20.0;
const FIELD_WIDTH: f32 = 300.0;

#[derive(Clone)]
struct DragSite(String);

enum TreeEvent {
    Select(Selection),
    Connect(String),
    Move(String, String),
    StartRename(Selection),
    CommitRename,
    CancelRename,
    AskDelete(Selection),
    Duplicate(String),
    NewSite,
    NewFolder,
}

enum Outcome {
    None,
    Ok,
    Cancel,
    Connect(String),
}

#[derive(Default)]
pub struct SiteManagerWindow {
    pub open: bool,
    session: Option<ManagerSession>,
}

impl SiteManagerWindow {
    pub fn session(&self) -> Option<&ManagerSession> {
        self.session.as_ref()
    }

    pub fn session_mut(&mut self) -> Option<&mut ManagerSession> {
        self.session.as_mut()
    }

    pub fn open_and_select(&mut self, store: &SiteStore, id: &str) {
        self.open = true;
        let mut s = ManagerSession::from_store(store);
        s.select(Selection::Site(id.to_string()));
        self.session = Some(s);
    }

    pub fn show(&mut self, ctx: &egui::Context, store: &mut SiteStore) -> Option<SiteManagerAction> {
        if !self.open {
            self.session = None;
            return None;
        }
        let mut session = self.session.take().unwrap_or_else(|| ManagerSession::from_store(store));
        let mut open = true;
        let mut outcome = Outcome::None;
        egui::Window::new("Site Manager")
            .id(Id::unique("wherry-site-manager"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([820.0, 540.0])
            .min_width(700.0)
            .min_height(440.0)
            .show(ctx, |ui| {
                outcome = draw(ui, &mut session);
            });
        draw_delete_confirm(ctx, &mut session);
        draw_import(ctx, &mut session, store);
        let mut action = None;
        let mut close = !open;
        match outcome {
            Outcome::None => {}
            Outcome::Cancel => close = true,
            Outcome::Ok => {
                if session.commit(store).is_ok() {
                    close = true;
                }
            }
            Outcome::Connect(id) => {
                let valid = session.select(Selection::Site(id.clone())) && {
                    let checked = session.check_selected();
                    if let Err(e) = &checked {
                        session.error = Some(e.clone());
                    }
                    checked.is_ok()
                };
                if valid {
                    if let Err(e) = session.commit(store) {
                        store.warn(e);
                    }
                    if let Some(site) = store.get(&id).cloned() {
                        action = Some(SiteManagerAction::Connect(store.with_secret(&site)));
                        close = true;
                    }
                }
            }
        }
        if close {
            self.open = false;
            self.session = None;
        } else {
            self.session = Some(session);
        }
        action
    }
}

fn draw(ui: &mut egui::Ui, s: &mut ManagerSession) -> Outcome {
    let mut events: Vec<TreeEvent> = Vec::new();
    let mut outcome = Outcome::None;
    egui::Panel::bottom("wherry-sm-bottom")
        .resizable(false)
        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 6)))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(e) = &s.error {
                    ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
                } else if let Some(st) = &s.status {
                    ui.label(RichText::new(st).weak());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_sized([80.0, 24.0], egui::Button::new("Cancel")).clicked() {
                        outcome = Outcome::Cancel;
                    }
                    if ui.add_sized([80.0, 24.0], egui::Button::new("OK")).clicked() {
                        outcome = Outcome::Ok;
                    }
                    let site = s.selected_site_id();
                    let connect =
                        ui.add_enabled(site.is_some(), egui::Button::new("Connect").min_size(Vec2::new(80.0, 24.0)));
                    if connect.clicked()
                        && let Some(id) = site
                    {
                        outcome = Outcome::Connect(id);
                    }
                });
            });
        });
    egui::Panel::left("wherry-sm-left")
        .resizable(true)
        .default_size(TREE_WIDTH)
        .min_size(200.0)
        .max_size(420.0)
        .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 8, top: 0, bottom: 0 }))
        .show(ui, |ui| {
            egui::Panel::bottom("wherry-sm-tree-buttons")
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 6, bottom: 4 }))
                .show(ui, |ui| tree_buttons(ui, s, &mut events));
            ui.label("Select entry:");
            let tree_h = (ui.available_height() - 12.0).max(80.0);
            egui::Frame::group(ui.style()).inner_margin(4.0).show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt("wherry-sm-tree")
                    .auto_shrink([false, false])
                    .max_height(tree_h)
                    .show(ui, |ui| tree(ui, s, &mut events));
            });
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::new().inner_margin(egui::Margin { left: 8, right: 0, top: 0, bottom: 0 }))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("wherry-sm-editor")
                .auto_shrink([false, false])
                .show(ui, |ui| editor(ui, s));
        });
    let typing = ui.ctx().egui_wants_keyboard_input();
    if !typing && s.confirm_delete.is_none() && s.import.is_none() && s.rename.is_none() {
        let (f2, del) = ui.input(|i| (i.key_pressed(Key::F2), i.key_pressed(Key::Delete)));
        if f2 {
            events.push(TreeEvent::StartRename(s.selection.clone()));
        }
        if del && deletable(&s.selection) {
            events.push(TreeEvent::AskDelete(s.selection.clone()));
        }
    }
    for ev in events {
        match ev {
            TreeEvent::Select(sel) => {
                if s.rename.as_ref().is_some_and(|(t, _)| *t != sel) {
                    let _ = s.commit_rename();
                }
                s.select(sel);
            }
            TreeEvent::Connect(id) => outcome = Outcome::Connect(id),
            TreeEvent::Move(id, folder) => s.move_site(&id, &folder),
            TreeEvent::StartRename(sel) => s.start_rename(sel),
            TreeEvent::CommitRename => {
                let _ = s.commit_rename();
            }
            TreeEvent::CancelRename => s.rename = None,
            TreeEvent::AskDelete(sel) => {
                if deletable(&sel) {
                    s.confirm_delete = Some(sel);
                }
            }
            TreeEvent::Duplicate(id) => {
                s.duplicate(&id);
            }
            TreeEvent::NewSite => {
                s.new_site();
            }
            TreeEvent::NewFolder => {
                s.new_folder();
            }
        }
    }
    outcome
}

fn deletable(sel: &Selection) -> bool {
    match sel {
        Selection::Site(_) => true,
        Selection::Folder(f) => !f.is_empty(),
        Selection::None => false,
    }
}

fn tree_buttons(ui: &mut egui::Ui, s: &mut ManagerSession, events: &mut Vec<TreeEvent>) {
    let sel = s.selection.clone();
    let is_site = matches!(sel, Selection::Site(_));
    let w = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).max(60.0);
    let size = [w, BUTTON_HEIGHT];
    ui.horizontal(|ui| {
        if ui.add_sized(size, egui::Button::new("New site")).clicked() {
            events.push(TreeEvent::NewSite);
        }
        if ui.add_sized(size, egui::Button::new("New folder")).clicked() {
            events.push(TreeEvent::NewFolder);
        }
    });
    ui.horizontal(|ui| {
        if ui.add_enabled_ui(deletable(&sel), |ui| ui.add_sized(size, egui::Button::new("Rename"))).inner.clicked() {
            events.push(TreeEvent::StartRename(sel.clone()));
        }
        if ui.add_enabled_ui(deletable(&sel), |ui| ui.add_sized(size, egui::Button::new("Delete"))).inner.clicked() {
            events.push(TreeEvent::AskDelete(sel.clone()));
        }
    });
    ui.horizontal(|ui| {
        if ui.add_enabled_ui(is_site, |ui| ui.add_sized(size, egui::Button::new("Duplicate"))).inner.clicked()
            && let Selection::Site(id) = &sel
        {
            events.push(TreeEvent::Duplicate(id.clone()));
        }
        if ui.add_sized(size, egui::Button::new("Import...")).clicked() {
            s.open_import();
        }
    });
}

#[derive(Clone, Copy)]
enum Icon {
    Folder,
    Site,
}

fn paint_icon(painter: &egui::Painter, rect: egui::Rect, icon: Icon, visuals: &egui::Visuals) {
    let c = rect.center();
    match icon {
        Icon::Folder => {
            let fill = if visuals.dark_mode {
                egui::Color32::from_rgb(201, 160, 72)
            } else {
                egui::Color32::from_rgb(222, 178, 80)
            };
            let edge = egui::Color32::from_rgb(150, 112, 40);
            let tab = egui::Rect::from_min_size(egui::pos2(c.x - 7.0, c.y - 5.5), Vec2::new(6.0, 3.0));
            let body = egui::Rect::from_min_max(egui::pos2(c.x - 7.0, c.y - 3.5), egui::pos2(c.x + 7.0, c.y + 5.5));
            painter.rect(tab, 1.0, fill, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
            painter.rect(body, 1.5, fill, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
        }
        Icon::Site => {
            let stroke = Stroke::new(1.2, visuals.text_color());
            let screen = egui::Rect::from_min_max(egui::pos2(c.x - 7.0, c.y - 6.0), egui::pos2(c.x + 7.0, c.y + 3.0));
            let fill = if visuals.dark_mode {
                egui::Color32::from_rgb(52, 92, 140)
            } else {
                egui::Color32::from_rgb(170, 205, 240)
            };
            painter.rect(screen, 1.5, fill, stroke, egui::StrokeKind::Inside);
            painter.line_segment([egui::pos2(c.x, c.y + 3.0), egui::pos2(c.x, c.y + 6.0)], stroke);
            painter.line_segment([egui::pos2(c.x - 4.0, c.y + 6.5), egui::pos2(c.x + 4.0, c.y + 6.5)], stroke);
        }
    }
}

fn tree_row(ui: &mut egui::Ui, selected: bool, icon: Icon, text: &str, sense: Sense) -> egui::Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let icon_w = 16.0;
    let pad = 4.0;
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, ui.visuals().text_color());
    job.wrap =
        egui::text::TextWrapping::truncate_at_width((ui.available_width() - (pad + icon_w + 5.0 + pad)).max(40.0));
    let galley = ui.painter().layout_job(job);
    let elided = galley.elided;
    let h = (galley.size().y + 4.0).max(ROW_HEIGHT);
    let w = pad + icon_w + 5.0 + galley.size().x + pad;
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, h), sense);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::TreeItem, ui.is_enabled(), selected, text));
    if elided {
        resp = resp.on_hover_text(text);
    }
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact_selectable(&resp, selected);
        if selected || resp.hovered() || resp.highlighted() {
            ui.painter().rect(rect, 2.0, visuals.weak_bg_fill, visuals.bg_stroke, egui::StrokeKind::Inside);
        }
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + pad + icon_w / 2.0, rect.center().y),
            Vec2::splat(icon_w),
        );
        paint_icon(ui.painter(), icon_rect, icon, ui.visuals());
        let text_pos = egui::pos2(rect.left() + pad + icon_w + 5.0, rect.center().y - galley.size().y / 2.0);
        ui.painter().galley(text_pos, galley, visuals.text_color());
    }
    resp
}

fn folder_state_id(path: &str) -> Id {
    Id::unique("wherry-sm-folder").with(path)
}

fn tree(ui: &mut egui::Ui, s: &mut ManagerSession, events: &mut Vec<TreeEvent>) {
    ui.spacing_mut().item_spacing.y = 1.0;
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), folder_state_id(""), true);
    if !s.expand.is_empty() {
        state.set_open(true);
    }
    state
        .show_header(ui, |ui| folder_label(ui, s, "", "My Sites", events))
        .body(|ui| folder_children(ui, s, "", events));
}

fn folder_children(ui: &mut egui::Ui, s: &mut ManagerSession, path: &str, events: &mut Vec<TreeEvent>) {
    for f in s.child_folders(path) {
        let mut state = CollapsingState::load_with_default_open(ui.ctx(), folder_state_id(&f), false);
        if s.expand.remove(&f) {
            state.set_open(true);
        }
        let name = folders::name(&f).to_string();
        state
            .show_header(ui, |ui| folder_label(ui, s, &f, &name, events))
            .body(|ui| folder_children(ui, s, &f, events));
    }
    let rows: Vec<(String, String)> = s.sites_in(path).iter().map(|x| (x.id.clone(), x.name.clone())).collect();
    for (id, name) in rows {
        site_row(ui, s, &id, &name, events);
    }
}

fn rename_box(ui: &mut egui::Ui, s: &mut ManagerSession, events: &mut Vec<TreeEvent>) {
    let focus = std::mem::take(&mut s.focus_rename);
    let Some((_, text)) = s.rename.as_mut() else { return };
    let id = Id::unique("wherry-sm-rename");
    let mut output = TextEdit::singleline(text).id(id).desired_width(170.0).show(ui);
    if focus {
        output.response.request_focus();
        output.state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(text)));
        output.state.store(ui.ctx(), id);
    }
    let resp = output.response.response;
    ui.ctx().accesskit_node_builder(resp.id, |node| node.set_label("Name"));
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        events.push(TreeEvent::CancelRename);
    } else if resp.lost_focus() {
        events.push(TreeEvent::CommitRename);
    }
}

fn drop_highlight(ui: &egui::Ui, resp: &egui::Response) {
    if resp.dnd_hover_payload::<DragSite>().is_some() {
        ui.painter().rect_stroke(
            resp.rect,
            2.0,
            Stroke::new(1.5, ui.visuals().selection.stroke.color),
            egui::StrokeKind::Inside,
        );
    }
}

fn folder_label(ui: &mut egui::Ui, s: &mut ManagerSession, path: &str, name: &str, events: &mut Vec<TreeEvent>) {
    let sel = Selection::Folder(path.to_string());
    if s.rename.as_ref().is_some_and(|(t, _)| *t == sel) {
        ui.add_space(4.0);
        rename_box(ui, s, events);
        return;
    }
    let resp = tree_row(ui, s.selection == sel, Icon::Folder, name, Sense::click());
    drop_highlight(ui, &resp);
    if let Some(p) = resp.dnd_release_payload::<DragSite>() {
        events.push(TreeEvent::Move(p.0.clone(), path.to_string()));
    }
    if resp.clicked() {
        events.push(TreeEvent::Select(sel.clone()));
    }
    resp.context_menu(|ui| {
        if ui.button("New site").clicked() {
            events.push(TreeEvent::Select(sel.clone()));
            events.push(TreeEvent::NewSite);
        }
        if ui.button("New folder").clicked() {
            events.push(TreeEvent::Select(sel.clone()));
            events.push(TreeEvent::NewFolder);
        }
        if !path.is_empty() {
            if ui.button("Rename").clicked() {
                events.push(TreeEvent::Select(sel.clone()));
                events.push(TreeEvent::StartRename(sel.clone()));
            }
            if ui.button("Delete").clicked() {
                events.push(TreeEvent::AskDelete(sel.clone()));
            }
        }
    });
}

fn site_row(ui: &mut egui::Ui, s: &mut ManagerSession, id: &str, name: &str, events: &mut Vec<TreeEvent>) {
    let sel = Selection::Site(id.to_string());
    let indent = ui.spacing().icon_width + ui.spacing().item_spacing.x;
    if s.rename.as_ref().is_some_and(|(t, _)| *t == sel) {
        ui.horizontal(|ui| {
            ui.add_space(indent);
            rename_box(ui, s, events);
        });
        return;
    }
    let resp = ui
        .horizontal(|ui| {
            ui.add_space(indent);
            tree_row(ui, s.selection == sel, Icon::Site, name, Sense::click_and_drag())
        })
        .inner;
    resp.dnd_set_drag_payload(DragSite(id.to_string()));
    if resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if let Some(pos) = ui.ctx().pointer_interact_pos() {
            let layer = egui::LayerId::new(egui::Order::Tooltip, Id::unique("wherry-sm-drag"));
            ui.ctx().layer_painter(layer).text(
                pos + Vec2::new(14.0, 4.0),
                egui::Align2::LEFT_TOP,
                name,
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().strong_text_color(),
            );
        }
    }
    if resp.double_clicked() {
        events.push(TreeEvent::Connect(id.to_string()));
    } else if resp.clicked() {
        events.push(TreeEvent::Select(sel.clone()));
    }
    resp.context_menu(|ui| {
        if ui.button("Connect").clicked() {
            events.push(TreeEvent::Connect(id.to_string()));
        }
        if ui.button("Rename").clicked() {
            events.push(TreeEvent::Select(sel.clone()));
            events.push(TreeEvent::StartRename(sel.clone()));
        }
        if ui.button("Duplicate").clicked() {
            events.push(TreeEvent::Select(sel.clone()));
            events.push(TreeEvent::Duplicate(id.to_string()));
        }
        if ui.button("Delete").clicked() {
            events.push(TreeEvent::AskDelete(sel.clone()));
        }
    });
}

fn editor(ui: &mut egui::Ui, s: &mut ManagerSession) {
    match s.selection.clone() {
        Selection::Site(id) if s.site(&id).is_some() => site_editor(ui, s, &id),
        Selection::Folder(path) => folder_info(ui, s, &path),
        _ => {
            ui.label(RichText::new("Select a site to edit it, or create one with New site.").weak());
        }
    }
}

fn folder_info(ui: &mut egui::Ui, s: &ManagerSession, path: &str) {
    let name = if path.is_empty() { "My Sites" } else { folders::name(path) };
    ui.heading(name);
    ui.add_space(6.0);
    let sites = s.count_sites_within(path);
    let subfolders = s.all_folders().iter().filter(|f| f.as_str() != path && folders::is_within(f, path)).count();
    ui.label(format!(
        "{} {}, {} {}",
        sites,
        if sites == 1 { "site" } else { "sites" },
        subfolders,
        if subfolders == 1 { "folder" } else { "folders" }
    ));
    ui.add_space(6.0);
    ui.label(
        RichText::new("Select a site to edit its settings. New site and New folder create entries in this folder.")
            .weak(),
    );
}

fn site_editor(ui: &mut egui::Ui, s: &mut ManagerSession, id: &str) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut s.tab, EditorTab::General, "General");
        ui.selectable_value(&mut s.tab, EditorTab::Advanced, "Advanced");
    });
    ui.separator();
    ui.add_space(2.0);
    let stored = s.has_stored_secret(id);
    let protocol_before = s.site(id).map(|x| x.protocol).unwrap_or_default();
    let mut protocol = protocol_before;
    let ManagerSession { sites, port_text, passwords, tab, .. } = s;
    let Some(site) = sites.iter_mut().find(|x| x.id == id) else { return };
    match tab {
        EditorTab::General => general_tab(ui, site, &mut protocol, port_text, passwords, stored),
        EditorTab::Advanced => advanced_tab(ui, site),
    }
    if protocol != protocol_before {
        s.set_protocol(protocol);
    }
}

fn general_tab(
    ui: &mut egui::Ui,
    site: &mut Site,
    protocol: &mut Protocol,
    port_text: &mut String,
    passwords: &mut HashMap<String, String>,
    stored: bool,
) {
    egui::Grid::new("wherry-sm-general").num_columns(2).spacing([10.0, 7.0]).show(ui, |ui| {
        let l = ui.label("Protocol:");
        let combo = egui::ComboBox::from_id_salt("wherry-sm-protocol")
            .width(FIELD_WIDTH - 8.0)
            .selected_text(protocol.label())
            .show_ui(ui, |ui| {
                for p in Protocol::ALL {
                    ui.selectable_value(protocol, p, p.label());
                }
            });
        let _ = combo.response.labelled_by(l.id);
        ui.end_row();

        let host_label = ui.label("Host:");
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut site.host)
                    .id_salt("wherry-sm-host")
                    .desired_width(FIELD_WIDTH - 110.0)
                    .hint_text("example.com"),
            )
            .labelled_by(host_label.id);
            let port_label = ui.label("Port:");
            ui.add(
                TextEdit::singleline(port_text)
                    .id_salt("wherry-sm-port")
                    .desired_width(56.0)
                    .hint_text(protocol.default_port().to_string()),
            )
            .labelled_by(port_label.id);
        });
        ui.end_row();

        if *protocol == Protocol::S3 {
            let l = ui.label("Region:");
            ui.add(
                TextEdit::singleline(&mut site.s3_region)
                    .id_salt("wherry-sm-region")
                    .desired_width(FIELD_WIDTH)
                    .hint_text("us-east-1"),
            )
            .labelled_by(l.id);
            ui.end_row();
            let l = ui.label("URL style:");
            let combo = egui::ComboBox::from_id_salt("wherry-sm-urlstyle")
                .width(FIELD_WIDTH - 8.0)
                .selected_text(url_style_label(site.s3_url_style))
                .show_ui(ui, |ui| {
                    for st in [S3UrlStyle::Auto, S3UrlStyle::Path, S3UrlStyle::VirtualHost] {
                        ui.selectable_value(&mut site.s3_url_style, st, url_style_label(st));
                    }
                });
            let _ = combo.response.labelled_by(l.id);
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut site.insecure_http, "Use plain HTTP (no TLS)");
            ui.end_row();
        }

        if protocol.is_ftp() {
            ui.label("Transfer mode:");
            ui.horizontal(|ui| {
                ui.radio_value(&mut site.ftp_mode, FtpMode::Passive, "Passive");
                ui.radio_value(&mut site.ftp_mode, FtpMode::Active, "Active");
            });
            ui.end_row();
        }

        let logon_label = ui.label("Logon type:");
        let kinds = auth_kinds(*protocol);
        if !kinds.contains(&site.auth) {
            site.auth = if kinds.contains(&AuthKind::Password) { AuthKind::Password } else { kinds[0] };
        }
        let combo = egui::ComboBox::from_id_salt("wherry-sm-logon")
            .width(FIELD_WIDTH - 8.0)
            .selected_text(site.auth.label())
            .show_ui(ui, |ui| {
                for k in kinds {
                    ui.selectable_value(&mut site.auth, *k, k.label());
                }
            });
        let _ = combo.response.labelled_by(logon_label.id);
        ui.end_row();

        let s3 = *protocol == Protocol::S3;
        if site.auth != AuthKind::Anonymous {
            let l = ui.label(if s3 { "Access key ID:" } else { "User:" });
            ui.add(TextEdit::singleline(&mut site.user).id_salt("wherry-sm-user").desired_width(FIELD_WIDTH))
                .labelled_by(l.id);
            ui.end_row();
        }
        if site.auth == AuthKind::KeyFile {
            let l = ui.label("Key file:");
            let mut key = site.key_file.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
            if ui
                .add(
                    TextEdit::singleline(&mut key)
                        .id_salt("wherry-sm-keyfile")
                        .desired_width(FIELD_WIDTH)
                        .hint_text("~/.ssh/id_ed25519"),
                )
                .labelled_by(l.id)
                .changed()
            {
                site.key_file = if key.trim().is_empty() { None } else { Some(PathBuf::from(key)) };
            }
            ui.end_row();
        }
        if uses_secret(site.auth) {
            let label = match (site.auth, s3) {
                (AuthKind::KeyFile, _) => "Passphrase:",
                (_, true) => "Secret access key:",
                _ => "Password:",
            };
            let l = ui.label(label);
            let pw = passwords.entry(site.id.clone()).or_default();
            let hint = if stored { "(unchanged)" } else { "" };
            ui.add(
                TextEdit::singleline(pw)
                    .id_salt("wherry-sm-password")
                    .password(true)
                    .desired_width(FIELD_WIDTH)
                    .hint_text(hint),
            )
            .labelled_by(l.id);
            ui.end_row();
        }

        let l = ui.label("Comments:");
        ui.add(
            TextEdit::multiline(&mut site.comments)
                .id_salt("wherry-sm-comments")
                .desired_width(FIELD_WIDTH)
                .desired_rows(3),
        )
        .labelled_by(l.id);
        ui.end_row();
    });
    if site.auth == AuthKind::Ask {
        ui.add_space(4.0);
        ui.label(RichText::new("Wherry asks for the password each time it connects.").weak());
    } else if uses_secret(site.auth) {
        ui.add_space(4.0);
        ui.label(RichText::new("The password is kept in the system keychain, never in the site file.").weak());
    }
}

fn url_style_label(st: S3UrlStyle) -> &'static str {
    match st {
        S3UrlStyle::Auto => "Automatic",
        S3UrlStyle::Path => "Path style",
        S3UrlStyle::VirtualHost => "Virtual-hosted style",
    }
}

fn advanced_tab(ui: &mut egui::Ui, site: &mut Site) {
    egui::Grid::new("wherry-sm-advanced").num_columns(2).spacing([10.0, 7.0]).show(ui, |ui| {
        let l = ui.label("Default local directory:");
        ui.add(
            TextEdit::singleline(&mut site.local_dir).id_salt("wherry-sm-localdir").desired_width(FIELD_WIDTH - 40.0),
        )
        .labelled_by(l.id);
        ui.end_row();
        let l = ui.label("Default remote directory:");
        ui.add(
            TextEdit::singleline(&mut site.remote_dir)
                .id_salt("wherry-sm-remotedir")
                .desired_width(FIELD_WIDTH - 40.0)
                .hint_text("/"),
        )
        .labelled_by(l.id);
        ui.end_row();
    });
    ui.add_space(6.0);
    ui.label(
        RichText::new(
            "Wherry opens these directories after connecting. Leave them empty to start in the home directory.",
        )
        .weak(),
    );
}

fn draw_delete_confirm(ctx: &egui::Context, s: &mut ManagerSession) {
    let Some(target) = s.confirm_delete.clone() else { return };
    let text = match &target {
        Selection::Site(id) => match s.site(id) {
            Some(site) => format!("Delete the site \"{}\"?", site.name),
            None => {
                s.confirm_delete = None;
                return;
            }
        },
        Selection::Folder(path) => {
            let n = s.count_sites_within(path);
            if n == 0 {
                format!("Delete the folder \"{}\"?", folders::name(path))
            } else {
                format!(
                    "Delete the folder \"{}\" and the {} {} in it?",
                    folders::name(path),
                    n,
                    if n == 1 { "site" } else { "sites" }
                )
            }
        }
        Selection::None => {
            s.confirm_delete = None;
            return;
        }
    };
    let mut decision: Option<bool> = None;
    let resp = egui::Modal::new(Id::unique("wherry-sm-confirm-delete")).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.heading("Delete");
        ui.add_space(6.0);
        ui.label(text);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.add_sized([80.0, 24.0], egui::Button::new("Delete")).clicked() {
                decision = Some(true);
            }
            if ui.add_sized([80.0, 24.0], egui::Button::new("Cancel")).clicked() {
                decision = Some(false);
            }
        });
    });
    if resp.should_close() && decision.is_none() {
        decision = Some(false);
    }
    match decision {
        Some(true) => {
            s.confirm_delete = None;
            s.delete(&target);
        }
        Some(false) => s.confirm_delete = None,
        None => {}
    }
}

fn draw_import(ctx: &egui::Context, s: &mut ManagerSession, store: &mut SiteStore) {
    let Some(dialog) = s.import.as_mut() else { return };
    let mut run: Option<PathBuf> = None;
    let mut close = false;
    let resp = egui::Modal::new(Id::unique("wherry-sm-import")).show(ctx, |ui| {
        ui.set_width(520.0);
        ui.heading("Import FileZilla sites");
        ui.add_space(6.0);
        ui.label("FileZilla keeps its sites in sitemanager.xml. Passwords go into the system keychain.");
        ui.add_space(6.0);
        if dialog.candidates.is_empty() {
            ui.label(RichText::new("No FileZilla site list was found in the usual places.").weak());
        } else {
            ui.label("Found:");
            for c in &dialog.candidates {
                let shown = c.display().to_string();
                if ui.selectable_label(dialog.path == shown, &shown).clicked() {
                    dialog.path = shown;
                }
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let l = ui.label("File:");
            let field = ui
                .add(
                    TextEdit::singleline(&mut dialog.path)
                        .id_salt("wherry-sm-import-path")
                        .desired_width(460.0)
                        .hint_text("path to sitemanager.xml"),
                )
                .labelled_by(l.id);
            if std::mem::take(&mut dialog.focus_path) {
                field.request_focus();
            }
            if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !dialog.path.trim().is_empty() {
                run = Some(PathBuf::from(dialog.path.trim()));
            }
        });
        if let Some(r) = &dialog.result {
            ui.add_space(6.0);
            let color = if dialog.failed { ui.visuals().error_fg_color } else { ui.visuals().strong_text_color() };
            ui.label(RichText::new(r).color(color));
            if !dialog.details.is_empty() {
                egui::ScrollArea::vertical().id_salt("wherry-sm-import-details").max_height(140.0).show(ui, |ui| {
                    for d in &dialog.details {
                        ui.label(RichText::new(d).small());
                    }
                });
            }
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let can = !dialog.path.trim().is_empty();
            if ui.add_enabled(can, egui::Button::new("Import").min_size(Vec2::new(80.0, 24.0))).clicked() {
                run = Some(PathBuf::from(dialog.path.trim()));
            }
            if ui.add_sized([80.0, 24.0], egui::Button::new("Close")).clicked() {
                close = true;
            }
        });
    });
    if resp.should_close() {
        close = true;
    }
    if let Some(p) = run {
        s.run_import(store, &p);
    }
    if close {
        s.import = None;
    }
}
