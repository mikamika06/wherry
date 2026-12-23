use std::path::PathBuf;

use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Key, Layout, Margin, RichText, Stroke, StrokeKind, TextEdit, vec2,
};
use wherry_core::Protocol;

use crate::app::{ConnState, DragPayload, Focus, WherryApp};
use crate::compare::{CompareMode, Mark};
use crate::dialogs::Dialog;
use crate::icons::{self, Icon};
use crate::model::{DirRef, PathKey, Side, resolve_drop};
use crate::pane::{ListCtx, list_widget, tree_widget};
use crate::queue::{QueueAction, QueueTab};
use crate::sites::SiteManagerAction;
use crate::{fmt, theme};

impl eframe::App for WherryApp {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(b) = self.bench.as_mut()
            && b.frame()
        {
            ctx.request_repaint();
        }
        self.drop_zones.clear();
        self.guard_close(&ctx);
        self.apply_filters();
        self.update_comparison();
        self.update_title(&ctx);
        self.menu_bar(ui);
        self.toolbar(ui);
        self.quickconnect_bar(ui);
        self.import_banner(ui);
        self.status_bar(ui);
        let body_h = ui.available_height();
        if self.settings.show_queue {
            let panel = self.splits.queue.panel(egui::Panel::bottom("queue_panel"), body_h, 70.0, body_h * 0.45);
            let r = panel
                .frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin::symmetric(4, 2)))
                .show(ui, |ui| self.queue_panel(ui));
            self.splits.queue.update(ui.ctx(), body_h, r.response.rect.height());
        }
        if self.settings.show_log {
            let panel = self.splits.log.panel(egui::Panel::top("log_panel"), body_h, 36.0, body_h * 0.35);
            let r = panel.frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin::symmetric(4, 2))).show(
                ui,
                |ui| {
                    let focused = self.focus == Focus::Log && !self.modal_open();
                    if self.logui.ui(ui, focused) {
                        self.focus = Focus::Log;
                    }
                },
            );
            self.splits.log.update(ui.ctx(), body_h, r.response.rect.height());
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin::symmetric(4, 2)))
            .show(ui, |ui| {
                if self.tabs.count() > 1 {
                    egui::Panel::top("tab_strip")
                        .frame(Frame::NONE.inner_margin(Margin { left: 0, right: 0, top: 0, bottom: 3 }))
                        .show(ui, |ui| self.tab_strip(ui));
                }
                let w = ui.available_width();
                let panel = self.splits.sides.panel(egui::Panel::left("local_side"), w, 240.0, w - 240.0);
                let r = panel
                    .frame(Frame::NONE.inner_margin(Margin { left: 0, right: 3, top: 0, bottom: 0 }))
                    .show(ui, |ui| self.side_ui(ui, Side::Local));
                self.splits.sides.update(ui.ctx(), w, r.response.rect.width());
                egui::CentralPanel::default()
                    .frame(Frame::NONE.inner_margin(Margin { left: 3, right: 0, top: 0, bottom: 0 }))
                    .show(ui, |ui| self.side_ui(ui, Side::Remote));
            });
        self.finish_drag(&ctx);
        self.os_drops(&ctx);
        self.site_manager_ui(&ctx);
        self.edits_window(&ctx);
        self.show_dialogs(&ctx);
        self.global_keys(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown();
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

impl WherryApp {
    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match (&self.conn.site, self.conn.state) {
            (Some(s), ConnState::Connected | ConnState::Lost | ConnState::Connecting) => {
                format!("{} - Wherry", s.display_name())
            }
            _ => "Wherry".to_string(),
        };
        if self.window_title != title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("menu_bar")
            .frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin::symmetric(4, 2)))
            .show(ui, |ui| {
                egui::MenuBar::new().ui(ui, |ui| {
                    ui.menu_button("File", |ui| {
                        if ui.add(egui::Button::new("Site Manager...").shortcut_text(sc(ui, SC_SITES))).clicked() {
                            self.site_manager.open = true;
                            ui.close();
                        }
                        ui.separator();
                        if ui.add(egui::Button::new("New tab").shortcut_text(sc(ui, SC_NEW_TAB))).clicked() {
                            self.new_tab();
                            ui.close();
                        }
                        if ui.add(egui::Button::new("Close tab").shortcut_text(sc(ui, SC_CLOSE_TAB))).clicked() {
                            self.close_tab(self.tabs.active);
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Import FileZilla sites...").clicked() {
                            let path = crate::sites::filezilla_default_paths()
                                .first()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default();
                            self.dialogs.push_back(Dialog::Import { path, report: None });
                            ui.close();
                        }
                        ui.separator();
                        if ui.add(egui::Button::new("Exit").shortcut_text(sc(ui, SC_QUIT))).clicked() {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                            ui.close();
                        }
                    });
                    ui.menu_button("Edit", |ui| {
                        if ui.button("Settings...").clicked() {
                            self.dialogs.push_back(Dialog::Settings(Box::new(self.settings.clone())));
                            ui.close();
                        }
                        let n = self.edits.files.len();
                        let label = if n == 0 {
                            "Files being edited...".to_string()
                        } else {
                            format!("Files being edited ({n})...")
                        };
                        if ui.button(label).clicked() {
                            self.edits.window_open = true;
                            ui.close();
                        }
                    });
                    ui.menu_button("View", |ui| {
                        let mut changed = false;
                        changed |= ui.checkbox(&mut self.settings.show_log, "Message log").changed();
                        changed |= ui.checkbox(&mut self.settings.show_local_tree, "Local directory tree").changed();
                        changed |= ui.checkbox(&mut self.settings.show_remote_tree, "Remote directory tree").changed();
                        changed |= ui.checkbox(&mut self.settings.show_queue, "Transfer queue").changed();
                        if changed {
                            self.save_settings();
                        }
                        ui.separator();
                        if ui.add(egui::Button::new("Refresh").shortcut_text(sc(ui, SC_REFRESH))).clicked() {
                            self.refresh_local();
                            self.refresh_remote();
                            ui.close();
                        }
                        ui.separator();
                        egui::containers::menu::SubMenuButton::new("Filename filters")
                            .config(
                                egui::containers::menu::MenuConfig::new()
                                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
                            )
                            .ui(ui, |ui| self.filters_menu(ui));
                        if ui
                            .add(
                                egui::Button::selectable(self.comparing, "Directory comparison")
                                    .shortcut_text(sc(ui, SC_COMPARE)),
                            )
                            .clicked()
                        {
                            self.toggle_compare();
                            ui.close();
                        }
                        ui.menu_button("Comparison mode", |ui| {
                            let mut c = false;
                            c |= ui
                                .radio_value(&mut self.settings.compare_mode, CompareMode::Size, "Compare file size")
                                .changed();
                            c |= ui
                                .radio_value(
                                    &mut self.settings.compare_mode,
                                    CompareMode::Modified,
                                    "Compare modification time",
                                )
                                .changed();
                            ui.separator();
                            c |= ui
                                .checkbox(&mut self.settings.compare_hide_identical, "Hide identical files")
                                .changed();
                            if c {
                                self.save_settings();
                            }
                        });
                        let can_sync = self.sync.is_some() || self.sync_available();
                        if ui
                            .add_enabled(
                                can_sync,
                                egui::Button::selectable(self.sync.is_some(), "Synchronized browsing")
                                    .shortcut_text(sc(ui, SC_SYNC)),
                            )
                            .clicked()
                        {
                            self.toggle_sync();
                            ui.close();
                        }
                    });
                    ui.menu_button("Transfer", |ui| {
                        let paused = self.engine.is_paused();
                        if ui.button(if paused { "Process queue" } else { "Pause queue" }).clicked() {
                            self.engine.set_paused(!paused);
                            ui.close();
                        }
                        if ui.button("Stop and remove all").clicked() {
                            self.queue_action(QueueAction::StopAll);
                            ui.close();
                        }
                        ui.separator();
                        self.speed_limit_menu(ui);
                    });
                    ui.menu_button("Server", |ui| {
                        let has_site = self.conn.site.is_some() || !self.settings.history.is_empty();
                        if ui
                            .add_enabled(has_site, egui::Button::new("Reconnect").shortcut_text(sc(ui, SC_RECONNECT)))
                            .clicked()
                        {
                            self.reconnect();
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                self.conn.state != ConnState::Disconnected,
                                egui::Button::new("Disconnect").shortcut_text(sc(ui, SC_DISCONNECT)),
                            )
                            .clicked()
                        {
                            self.disconnect();
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                self.conn.busy > 0 || self.conn.state == ConnState::Connecting,
                                egui::Button::new("Cancel current operation"),
                            )
                            .clicked()
                        {
                            self.cancel_current();
                            ui.close();
                        }
                    });
                    ui.menu_button("Help", |ui| {
                        if ui.button("About Wherry").clicked() {
                            self.dialogs.push_back(Dialog::About);
                            ui.close();
                        }
                    });
                });
            });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("toolbar")
            .frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin::symmetric(4, 2)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 1.0;
                    if icons::tool_button(ui, Icon::SiteManager, "Open the Site Manager", true, self.site_manager.open)
                        .clicked()
                    {
                        self.site_manager.open = !self.site_manager.open;
                    }
                    let dd = icons::small_dropdown_button(ui, "Connect to a saved site");
                    let mut connect_to: Option<wherry_core::Site> = None;
                    egui::Popup::menu(&dd).show(|ui| {
                        if self.store.sites.is_empty() {
                            ui.label(RichText::new("No saved sites").color(ui.visuals().weak_text_color()));
                        }
                        let mut sites: Vec<&wherry_core::Site> = self.store.sites.iter().collect();
                        sites.sort_by(|a, b| {
                            (a.folder.as_str(), a.display_name()).cmp(&(b.folder.as_str(), b.display_name()))
                        });
                        let mut folder = String::new();
                        for s in sites {
                            if s.folder != folder {
                                folder = s.folder.clone();
                                if !folder.is_empty() {
                                    ui.label(RichText::new(&folder).strong());
                                }
                            }
                            let label = if s.folder.is_empty() {
                                s.display_name()
                            } else {
                                format!("    {}", s.display_name())
                            };
                            if ui.button(label).clicked() {
                                connect_to = Some(s.clone());
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button("Site Manager...").clicked() {
                            self.site_manager.open = true;
                            ui.close();
                        }
                    });
                    if let Some(s) = connect_to {
                        let s = self.store.with_secret(&s);
                        self.connect_in_free_tab(s);
                    }
                    ui.add_space(6.0);
                    if icons::tool_button(ui, Icon::Refresh, "Refresh the file and folder lists (F5)", true, false)
                        .clicked()
                    {
                        self.refresh_local();
                        self.refresh_remote();
                    }
                    ui.add_space(6.0);
                    let mut toggled = false;
                    if icons::tool_button(ui, Icon::Log, "Toggle the message log", true, self.settings.show_log)
                        .clicked()
                    {
                        self.settings.show_log = !self.settings.show_log;
                        toggled = true;
                    }
                    if icons::tool_button(
                        ui,
                        Icon::LocalTree,
                        "Toggle the local directory tree",
                        true,
                        self.settings.show_local_tree,
                    )
                    .clicked()
                    {
                        self.settings.show_local_tree = !self.settings.show_local_tree;
                        toggled = true;
                    }
                    if icons::tool_button(
                        ui,
                        Icon::RemoteTree,
                        "Toggle the remote directory tree",
                        true,
                        self.settings.show_remote_tree,
                    )
                    .clicked()
                    {
                        self.settings.show_remote_tree = !self.settings.show_remote_tree;
                        toggled = true;
                    }
                    if icons::tool_button(ui, Icon::Queue, "Toggle the transfer queue", true, self.settings.show_queue)
                        .clicked()
                    {
                        self.settings.show_queue = !self.settings.show_queue;
                        toggled = true;
                    }
                    if toggled {
                        self.save_settings();
                    }
                    ui.add_space(6.0);
                    let tip = format!("Toggle directory comparison ({})", sc(ui, SC_COMPARE));
                    if icons::tool_button(ui, Icon::Compare, &tip, true, self.comparing).clicked() {
                        self.toggle_compare();
                    }
                    let can_sync = self.sync.is_some() || self.sync_available();
                    let tip = format!("Toggle synchronized browsing ({})", sc(ui, SC_SYNC));
                    if icons::tool_button(ui, Icon::SyncBrowse, &tip, can_sync, self.sync.is_some()).clicked() {
                        self.toggle_sync();
                    }
                    ui.add_space(6.0);
                    let paused = self.engine.is_paused();
                    let (icon, tip) = if paused {
                        (Icon::Process, "Process the transfer queue")
                    } else {
                        (Icon::Pause, "Pause the transfer queue")
                    };
                    if icons::tool_button(ui, icon, tip, true, false).clicked() {
                        self.engine.set_paused(!paused);
                    }
                    let busy = self.conn.busy > 0 || self.conn.state == ConnState::Connecting;
                    if icons::tool_button(ui, Icon::Cancel, "Cancel the current operation", busy, false).clicked() {
                        self.cancel_current();
                    }
                    ui.add_space(6.0);
                    let connected = self.conn.state != ConnState::Disconnected;
                    if icons::tool_button(ui, Icon::Disconnect, "Disconnect from the server", connected, false)
                        .clicked()
                    {
                        self.disconnect();
                    }
                    let can_reconnect = self.conn.site.is_some() || !self.settings.history.is_empty();
                    if icons::tool_button(ui, Icon::Reconnect, "Reconnect to the last server", can_reconnect, false)
                        .clicked()
                    {
                        self.reconnect();
                    }
                });
            });
    }

    fn quickconnect_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("quickconnect")
            .frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin::symmetric(6, 3)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let mut go = false;
                    ui.label("Protocol:");
                    egui::ComboBox::from_id_salt("qc_protocol")
                        .selected_text(self.qc.protocol.label())
                        .width(118.0)
                        .show_ui(ui, |ui| {
                            for p in Protocol::ALL {
                                ui.selectable_value(&mut self.qc.protocol, p, p.label());
                            }
                        });
                    let host_hint = if self.qc.protocol == Protocol::S3 { "endpoint" } else { "host or URL" };
                    let user_label = if self.qc.protocol == Protocol::S3 { "Access key ID:" } else { "Username:" };
                    let pass_label = if self.qc.protocol == Protocol::S3 { "Secret key:" } else { "Password:" };
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let labels: f32 = ["Host:", user_label, pass_label, "Port:"]
                        .iter()
                        .map(|t| ui.painter().layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE).size().x)
                        .sum();
                    let fixed = labels
                        + 54.0
                        + 96.0
                        + 18.0
                        + ui.spacing().item_spacing.x * 9.0
                        + 4.0 * 2.0 * ui.spacing().button_padding.x;
                    let flex = (ui.available_width() - fixed).max(150.0);
                    let (host_w, field_w) = ((flex * 0.42).min(240.0), (flex * 0.29).min(140.0));
                    ui.label("Host:");
                    let r = ui.add(
                        TextEdit::singleline(&mut self.qc.host)
                            .desired_width(host_w)
                            .hint_text(host_hint)
                            .id_salt("qc_host"),
                    );
                    go |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.label(user_label);
                    let r = ui.add(TextEdit::singleline(&mut self.qc.user).desired_width(field_w).id_salt("qc_user"));
                    go |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.label(pass_label);
                    let r = ui.add(
                        TextEdit::singleline(&mut self.qc.pass)
                            .password(true)
                            .desired_width(field_w)
                            .id_salt("qc_pass"),
                    );
                    go |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.label("Port:");
                    let r = ui.add(
                        TextEdit::singleline(&mut self.qc.port)
                            .desired_width(54.0)
                            .hint_text(self.qc.protocol.default_port().to_string())
                            .id_salt("qc_port"),
                    );
                    go |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if ui.add(egui::Button::new("Quickconnect").min_size(vec2(96.0, 20.0))).clicked() {
                        go = true;
                    }
                    let dd = icons::dropdown_button(ui, "Recent servers");
                    let mut pick: Option<usize> = None;
                    let mut clear = false;
                    let mut clear_bar = false;
                    egui::Popup::menu(&dd).show(|ui| {
                        if self.settings.history.is_empty() {
                            ui.label(RichText::new("No recent servers").color(ui.visuals().weak_text_color()));
                        }
                        for (i, h) in self.settings.history.iter().enumerate() {
                            if ui.button(h.label()).clicked() {
                                pick = Some(i);
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button("Clear quickconnect bar").clicked() {
                            clear_bar = true;
                            ui.close();
                        }
                        if ui.button("Clear history").clicked() {
                            clear = true;
                            ui.close();
                        }
                    });
                    if let Some(i) = pick
                        && let Some(h) = self.settings.history.get(i).cloned()
                    {
                        self.qc.protocol = h.protocol;
                        self.qc.host = h.host.clone();
                        self.qc.user = h.user.clone();
                        self.qc.pass.clear();
                        self.qc.port = if h.port == 0 { String::new() } else { h.port.to_string() };
                        let site = h.to_site();
                        self.settings.push_history(h);
                        self.save_settings();
                        self.connect(site);
                    }
                    if clear {
                        self.settings.history.clear();
                        self.save_settings();
                    }
                    if clear_bar {
                        self.qc.host.clear();
                        self.qc.user.clear();
                        self.qc.pass.clear();
                        self.qc.port.clear();
                    }
                    if go {
                        self.quickconnect();
                    }
                });
            });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar")
            .frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin::symmetric(8, 3)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (dot, text) = match self.conn.state {
                        ConnState::Disconnected => (Color32::GRAY, "Not connected".to_string()),
                        ConnState::Connecting => (
                            Color32::from_rgb(230, 170, 40),
                            format!(
                                "Connecting to {}...",
                                self.conn.site.as_ref().map(|s| s.display_name()).unwrap_or_default()
                            ),
                        ),
                        ConnState::Connected => {
                            let busy = if self.conn.busy > 0 { ", busy" } else { "" };
                            (
                                Color32::from_rgb(40, 170, 70),
                                format!(
                                    "Connected to {}{busy}",
                                    self.conn.site.as_ref().map(|s| s.display_name()).unwrap_or_default()
                                ),
                            )
                        }
                        ConnState::Lost => (
                            Color32::from_rgb(220, 80, 60),
                            "Connection lost, reconnects on the next action".to_string(),
                        ),
                    };
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.5, dot);
                    ui.label(text);
                    if let Some(c) = self.comparison.as_ref().filter(|_| self.comparing) {
                        ui.separator();
                        let (lonely, newer, differs) = c.counts();
                        let newer_label =
                            if self.settings.compare_mode == CompareMode::Modified { "newer" } else { "" };
                        for (mark, n, label) in [
                            (Mark::Lonely, lonely, "only on one side"),
                            (Mark::Newer, newer, newer_label),
                            (Mark::Differs, differs, "different"),
                        ] {
                            if label.is_empty() {
                                continue;
                            }
                            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
                            ui.painter().rect_filled(r.shrink(0.5), CornerRadius::same(2), theme::compare_swatch(mark));
                            ui.label(format!("{n} {label}"));
                        }
                    }
                    if let Some(s) = self.sync_label() {
                        ui.separator();
                        ui.add(egui::Label::new(s).truncate());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let s = &self.snapshot;
                        let remaining = s.total_bytes.saturating_sub(s.done_bytes);
                        let dirs = s.queued.iter().filter(|j| j.is_dir).count();
                        ui.label(format!(
                            "Queue: {}",
                            fmt::queue_summary(s.queued_count.saturating_sub(dirs), dirs, remaining)
                        ));
                        ui.separator();
                        let sp = fmt::speed(s.speed_bps);
                        ui.label(if sp.is_empty() { "Speed: -".to_string() } else { format!("Speed: {sp}") });
                        ui.separator();
                        self.speed_limit_indicator(ui);
                        if self.engine.is_paused() && self.snapshot.queued_count > 0 {
                            ui.separator();
                            ui.label(RichText::new("Queue paused").color(ui.visuals().warn_fg_color));
                        }
                    });
                });
            });
    }

    fn side_ui(&mut self, ui: &mut egui::Ui, side: Side) {
        let title = if side == Side::Local { "Local site:" } else { "Remote site:" };
        egui::Panel::top(("path_bar", side)).frame(Frame::NONE.inner_margin(Margin::symmetric(0, 2))).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title);
                match side {
                    Side::Local => {
                        let nav =
                            path_bar(ui, &mut self.local.path_text, &self.local.history, side, self.local.cwd.as_ref());
                        if let Some(p) = nav {
                            if p.is_dir() {
                                self.user_nav_local(p);
                            } else {
                                self.error("Local site", format!("{} is not a directory.", p.display()));
                            }
                        }
                    }
                    Side::Remote => {
                        let enabled = self.remote.cwd.is_some();
                        let nav = ui
                            .add_enabled_ui(enabled, |ui| {
                                path_bar(
                                    ui,
                                    &mut self.remote.path_text,
                                    &self.remote.history,
                                    side,
                                    self.remote.cwd.as_ref(),
                                )
                            })
                            .inner;
                        if let Some(p) = nav {
                            self.user_nav_remote(p);
                        }
                    }
                }
            });
        });
        let summary = match side {
            Side::Local => self.local.summary(false),
            Side::Remote => self.remote.summary(self.conn.state == ConnState::Connecting),
        };
        egui::Panel::bottom(("pane_status", side)).frame(Frame::NONE.inner_margin(Margin::symmetric(2, 2))).show(
            ui,
            |ui| {
                ui.add(egui::Label::new(summary).truncate());
            },
        );
        let show_tree = match side {
            Side::Local => self.settings.show_local_tree,
            Side::Remote => self.settings.show_remote_tree,
        };
        let side_focus = if side == Side::Local { Focus::Local } else { Focus::Remote };
        let focused = self.focus == side_focus && !self.modal_open();
        if show_tree {
            let side_h = ui.available_height();
            let split = match side {
                Side::Local => &self.splits.local_tree,
                Side::Remote => &self.splits.remote_tree,
            };
            let panel = split.panel(egui::Panel::top(("tree", side)), side_h, 30.0, side_h * 0.6);
            let r = panel
                .frame(Frame::NONE.stroke(ui.visuals().widgets.noninteractive.bg_stroke).inner_margin(Margin::same(1)))
                .show(ui, |ui| match side {
                    Side::Local => {
                        let a = tree_widget(ui, &mut self.local, focused, &mut self.drop_zones);
                        self.handle_local_actions(a);
                    }
                    Side::Remote => {
                        let a = tree_widget(ui, &mut self.remote, focused, &mut self.drop_zones);
                        self.handle_remote_actions(a);
                    }
                });
            match side {
                Side::Local => self.splits.local_tree.update(ui.ctx(), side_h, r.response.rect.height()),
                Side::Remote => self.splits.remote_tree.update(ui.ctx(), side_h, r.response.rect.height()),
            }
        }
        egui::CentralPanel::default()
            .frame(Frame::NONE.stroke(ui.visuals().widgets.noninteractive.bg_stroke).inner_margin(Margin::same(1)))
            .show(ui, |ui| {
                let loading;
                let error;
                match side {
                    Side::Local => {
                        let lc = ListCtx {
                            focused,
                            connected: true,
                            can_chmod: false,
                            other_ready: self.remote.cwd.is_some(),
                            zones: &mut self.drop_zones,
                        };
                        let a = list_widget(ui, &mut self.local, lc);
                        loading = self.local.is_loading();
                        error = self.local.cwd.as_ref().and_then(|c| self.local.errors.get(c)).cloned();
                        self.handle_local_actions(a);
                    }
                    Side::Remote => {
                        let lc = ListCtx {
                            focused,
                            connected: self.conn.state != ConnState::Disconnected,
                            can_chmod: self.conn.caps.chmod,
                            other_ready: self.local.cwd.is_some(),
                            zones: &mut self.drop_zones,
                        };
                        let a = list_widget(ui, &mut self.remote, lc);
                        loading = self.remote.is_loading();
                        error = self.remote.cwd.as_ref().and_then(|c| self.remote.errors.get(c)).cloned();
                        self.handle_remote_actions(a);
                    }
                }
                let rect = ui.max_rect();
                if loading || error.is_some() {
                    let text = error
                        .map(|e| format!("Could not list the directory: {e}"))
                        .unwrap_or_else(|| "Retrieving directory listing...".into());
                    ui.painter().text(
                        rect.center_top() + vec2(0.0, 48.0),
                        egui::Align2::CENTER_CENTER,
                        text,
                        egui::TextStyle::Body.resolve(ui.style()),
                        theme::weak(ui.visuals()),
                    );
                }
            });
    }

    fn queue_panel(&mut self, ui: &mut egui::Ui) {
        let focused = self.focus == Focus::Queue && !self.modal_open();
        let paused = self.engine.is_paused();
        let actions = self.queue.ui(ui, &self.snapshot, paused, focused);
        for a in actions {
            self.queue_action(a);
        }
    }

    pub(crate) fn queue_action(&mut self, a: QueueAction) {
        match a {
            QueueAction::Focus => self.focus = Focus::Queue,
            QueueAction::Process => self.engine.set_paused(false),
            QueueAction::Pause => self.engine.set_paused(true),
            QueueAction::StopAll => {
                self.engine.set_snapshot_limit(usize::MAX);
                let ids: Vec<u64> = self.engine.snapshot_shared().queued.iter().map(|j| j.id).collect();
                self.engine.set_snapshot_limit(crate::app::SNAPSHOT_LIMIT);
                self.engine.cancel_all();
                for id in ids {
                    self.engine.remove(id);
                }
            }
            QueueAction::Remove(ids) => {
                for id in ids {
                    self.engine.cancel(id);
                    self.engine.remove(id);
                }
            }
            QueueAction::Retry(ids) => {
                for id in ids {
                    self.engine.retry(id);
                }
                self.engine.set_paused(false);
            }
            QueueAction::RetryAll => {
                self.engine.retry_all_failed();
                self.engine.set_paused(false);
            }
            QueueAction::Clear(QueueTab::Failed) => self.engine.clear_failed(),
            QueueAction::Clear(QueueTab::Successful) => self.engine.clear_successful(),
            QueueAction::Clear(QueueTab::Queued) => self.queue_action(QueueAction::StopAll),
        }
        self.snapshot = self.engine.snapshot_shared();
        self.queue.retain(&self.snapshot);
    }

    fn finish_drag(&mut self, ctx: &egui::Context) {
        let Some(payload) = egui::DragAndDrop::payload::<DragPayload>(ctx) else { return };
        let pos = ctx.input(|i| i.pointer.latest_pos());
        let target = pos.and_then(|p| resolve_drop(&self.drop_zones, p, Some(payload.from)));
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("wherry_drag"));
        let painter = ctx.layer_painter(layer);
        let v = ctx.global_style().visuals.clone();
        if let Some(i) = target {
            let r = self.drop_zones[i].rect;
            painter.rect_filled(r, CornerRadius::same(2), theme::drop_highlight(&v).gamma_multiply(0.18));
            painter.rect_stroke(
                r,
                CornerRadius::same(2),
                Stroke::new(2.0, theme::drop_highlight(&v)),
                StrokeKind::Inside,
            );
        }
        if let Some(p) = pos {
            let text = if payload.items.len() == 1 {
                payload.items[0].name.clone()
            } else {
                format!("{} items", payload.items.len())
            };
            let verb = match (payload.from, target.is_some()) {
                (_, false) => "",
                (Side::Local, true) => "Upload ",
                (Side::Remote, true) => "Download ",
            };
            let galley = painter.layout_no_wrap(
                format!("{verb}{text}"),
                egui::TextStyle::Body.resolve(&ctx.global_style()),
                v.text_color(),
            );
            let at = icons::drag_label_pos(p);
            let rect = egui::Rect::from_min_size(at, galley.size() + vec2(30.0, 8.0));
            painter.rect_filled(rect, CornerRadius::same(3), v.window_fill);
            painter.rect_stroke(rect, CornerRadius::same(3), v.window_stroke, StrokeKind::Inside);
            let pal = icons::Palette::for_visuals(&v);
            let icon = if payload.items.len() == 1 && !payload.items[0].is_dir { Icon::File } else { Icon::Folder };
            icons::paint(&painter, egui::Rect::from_min_size(at + vec2(5.0, 4.0), vec2(16.0, 16.0)), icon, &pal);
            painter.galley(at + vec2(25.0, 4.0), galley, v.text_color());
        }
        if ctx.input(|i| i.pointer.any_released()) {
            egui::DragAndDrop::clear_payload(ctx);
            if let Some(i) = target {
                let dir = self.drop_zones[i].dir.clone();
                self.drop_payload(&payload, dir);
            }
        }
    }

    fn os_drops(&mut self, ctx: &egui::Context) {
        let (hovered, dropped, pos) =
            ctx.input(|i| (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.clone(), i.pointer.latest_pos()));
        let target = pos.and_then(|p| resolve_drop(&self.drop_zones, p, None));
        if hovered {
            let v = ctx.global_style().visuals.clone();
            let painter =
                ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("wherry_os_drop")));
            let rect = target.map(|i| self.drop_zones[i].rect).or_else(|| {
                self.drop_zones
                    .iter()
                    .find(|z| z.dir.side() == Side::Remote && z.kind == crate::model::ZoneKind::Pane)
                    .map(|z| z.rect)
            });
            if let Some(r) = rect {
                painter.rect_filled(r, CornerRadius::same(2), theme::drop_highlight(&v).gamma_multiply(0.18));
                painter.rect_stroke(
                    r,
                    CornerRadius::same(2),
                    Stroke::new(2.0, theme::drop_highlight(&v)),
                    StrokeKind::Inside,
                );
            }
        }
        if dropped.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> =
            dropped.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect();
        if paths.is_empty() {
            return;
        }
        let dir = target.and_then(|i| match &self.drop_zones[i].dir {
            DirRef::Remote(d) => Some(d.clone()),
            DirRef::Local(_) => None,
        });
        self.os_drop(paths, dir);
    }

    fn site_manager_ui(&mut self, ctx: &egui::Context) {
        if let Some(SiteManagerAction::Connect(site)) = self.site_manager.show(ctx, &mut self.store) {
            self.site_manager.open = false;
            self.connect_in_free_tab(site);
        }
    }

    fn global_keys(&mut self, ctx: &egui::Context) {
        if self.modal_open() {
            return;
        }
        let (f5, site, quit) =
            ctx.input_mut(|i| (i.key_pressed(Key::F5), i.consume_shortcut(&SC_SITES), i.consume_shortcut(&SC_QUIT)));
        let (new_tab, close_tab, compare, sync, reconnect, disconnect) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&SC_NEW_TAB),
                i.consume_shortcut(&SC_CLOSE_TAB),
                i.consume_shortcut(&SC_COMPARE),
                i.consume_shortcut(&SC_SYNC),
                i.consume_shortcut(&SC_RECONNECT),
                i.consume_shortcut(&SC_DISCONNECT),
            )
        });
        let (prev_tab, next_tab) = ctx.input_mut(|i| {
            let prev = i.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                Key::Tab,
            ));
            (prev, i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::Tab)))
        });
        if new_tab {
            self.new_tab();
        }
        if close_tab {
            self.close_tab(self.tabs.active);
        }
        if next_tab {
            self.cycle_tab(1);
        }
        if prev_tab {
            self.cycle_tab(-1);
        }
        if compare {
            self.toggle_compare();
        }
        if sync && (self.sync.is_some() || self.sync_available()) {
            self.toggle_sync();
        }
        if reconnect {
            self.reconnect();
        }
        if disconnect {
            self.disconnect();
        }
        if f5 {
            self.refresh_local();
            self.refresh_remote();
        }
        if site {
            self.site_manager.open = true;
        }
        if quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

const SC_SITES: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::S);
const SC_QUIT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::Q);
const SC_NEW_TAB: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::T);
const SC_CLOSE_TAB: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::W);
const SC_COMPARE: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::O);
const SC_SYNC: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::Y);
const SC_RECONNECT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::R);
const SC_DISCONNECT: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::D);
const SC_REFRESH: egui::KeyboardShortcut = egui::KeyboardShortcut::new(egui::Modifiers::NONE, Key::F5);

fn sc(ui: &egui::Ui, s: egui::KeyboardShortcut) -> String {
    ui.ctx().format_shortcut(&s)
}

fn path_bar<P: PathKey>(ui: &mut egui::Ui, text: &mut String, history: &[P], side: Side, cwd: Option<&P>) -> Option<P> {
    let mut out = None;
    let width = (ui.available_width() - 22.0).max(60.0);
    let r = ui.add(TextEdit::singleline(text).desired_width(width).id_salt(("path_text", side)));
    if r.lost_focus()
        && ui.input(|i| i.key_pressed(Key::Enter))
        && let Some(base) = cwd
    {
        out = P::parse(text, base);
    }
    let dd = icons::dropdown_button(ui, "Recently visited directories");
    egui::Popup::menu(&dd).show(|ui| {
        if history.is_empty() {
            ui.label(RichText::new("No history yet").color(ui.visuals().weak_text_color()));
        }
        for h in history.iter().take(20) {
            if ui.button(h.display()).clicked() {
                out = Some(h.clone());
                ui.close();
            }
        }
    });
    out
}

pub(crate) struct Split {
    frac: f32,
    avail: f32,
}

impl Split {
    pub(crate) fn new(frac: f32) -> Self {
        Split { frac, avail: 0.0 }
    }

    fn panel(&self, panel: egui::Panel, avail: f32, min: f32, max: f32) -> egui::Panel {
        let max = max.max(min);
        let target = (self.frac * avail).clamp(min, max);
        let panel = panel.resizable(true).size_range(min..=max);
        if (avail - self.avail).abs() > 0.5 { panel.exact_size(target) } else { panel.default_size(target) }
    }

    fn update(&mut self, ctx: &egui::Context, avail: f32, size: f32) {
        if (avail - self.avail).abs() <= 0.5 {
            if avail > 1.0 && ctx.input(|i| i.pointer.primary_down()) {
                self.frac = size / avail;
            }
        } else {
            ctx.request_repaint();
        }
        self.avail = avail;
    }
}

pub(crate) struct Splits {
    pub(crate) queue: Split,
    pub(crate) log: Split,
    pub(crate) sides: Split,
    pub(crate) local_tree: Split,
    pub(crate) remote_tree: Split,
}

impl Default for Splits {
    fn default() -> Self {
        Splits {
            queue: Split::new(0.26),
            log: Split::new(0.17),
            sides: Split::new(0.5),
            local_tree: Split::new(0.36),
            remote_tree: Split::new(0.36),
        }
    }
}
