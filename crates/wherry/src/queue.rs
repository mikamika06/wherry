use eframe::egui::{self, Align, CornerRadius, Layout, RichText, Sense, vec2};
use egui_extras::{Column, TableBuilder};
use wherry_xfer::{Direction, JobId, JobState, JobView, QueueSnapshot, Verification};

use crate::icons::{self, Icon, Palette};
use crate::model::{Mods, Selection};
use crate::{fmt, theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum QueueTab {
    #[default]
    Queued,
    Failed,
    Successful,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueAction {
    Process,
    Pause,
    StopAll,
    Remove(Vec<JobId>),
    Retry(Vec<JobId>),
    RetryAll,
    Clear(QueueTab),
    Focus,
}

#[derive(Default)]
pub struct QueueUi {
    pub tab: QueueTab,
    sel: Selection<JobId>,
}

#[derive(Clone, Copy)]
enum QRow<'a> {
    Server(&'a str),
    Job(&'a JobView),
}

pub fn status_text(j: &JobView) -> String {
    let resumed =
        if j.resumed_from > 0 { format!(", resumed at {}", fmt::human_bytes(j.resumed_from)) } else { String::new() };
    let attempt = if j.attempts > 1 { format!(" (attempt {})", j.attempts) } else { String::new() };
    match j.state {
        JobState::Queued => "Queued".to_string(),
        JobState::Scanning => "Scanning folder...".to_string(),
        JobState::Connecting => format!("Connecting{attempt}"),
        JobState::Running if j.checking.is_some() => {
            format!("Checking {}...{attempt}", j.checking.map(|k| k.label()).unwrap_or_default())
        }
        JobState::Running => {
            let mut parts = Vec::new();
            match j.size {
                Some(total) if total > 0 => parts.push(format!("{:.0}%", fmt::percent(j.transferred, total) * 100.0)),
                _ => parts.push(fmt::human_bytes(j.transferred)),
            }
            let sp = fmt::speed(j.speed_bps);
            if !sp.is_empty() {
                parts.push(sp);
            }
            if let Some(e) = j.eta_secs {
                parts.push(format!("ETA {}", fmt::eta(e)));
            }
            format!("{}{resumed}{attempt}", parts.join("  "))
        }
        JobState::WaitingForAnswer => "Waiting for your answer".to_string(),
        JobState::Done => {
            let v = match j.verification {
                Verification::NotChecked => String::new(),
                Verification::SizeOnly => ", size checked".to_string(),
                Verification::Checksum(k) => format!(", {} verified", k.label()),
            };
            format!("Transferred{v}{resumed}")
        }
        JobState::Skipped => "Skipped".to_string(),
        JobState::Failed => match &j.error {
            Some(e) => format!("Failed: {e}{attempt}"),
            None => format!("Failed{attempt}"),
        },
        JobState::Cancelled => "Cancelled".to_string(),
    }
}

pub fn hidden_note(shown: usize, total: usize) -> String {
    format!("showing the first {} of {}", fmt::thousands(shown as u64), fmt::thousands(total as u64))
}

pub fn tab_label(tab: QueueTab, n: usize) -> String {
    match tab {
        QueueTab::Queued => format!("Queued files ({n})"),
        QueueTab::Failed => format!("Failed transfers ({n})"),
        QueueTab::Successful => format!("Successful transfers ({n})"),
    }
}

fn group(jobs: &[JobView]) -> Vec<QRow<'_>> {
    let mut servers: Vec<&str> = Vec::new();
    for j in jobs {
        if !servers.contains(&j.site_name.as_str()) {
            servers.push(&j.site_name);
        }
    }
    let mut out = Vec::with_capacity(jobs.len() + servers.len());
    for s in servers {
        out.push(QRow::Server(s));
        out.extend(jobs.iter().filter(|j| j.site_name == s).map(QRow::Job));
    }
    out
}

impl QueueUi {
    pub fn retain(&mut self, snap: &QueueSnapshot) {
        let ids: Vec<JobId> = snap.queued.iter().chain(&snap.failed).chain(&snap.successful).map(|j| j.id).collect();
        self.sel.retain_present(&ids);
    }

    fn jobs<'a>(&self, snap: &'a QueueSnapshot) -> &'a [JobView] {
        match self.tab {
            QueueTab::Queued => &snap.queued,
            QueueTab::Failed => &snap.failed,
            QueueTab::Successful => &snap.successful,
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, snap: &QueueSnapshot, paused: bool, focused: bool) -> Vec<QueueAction> {
        let mut actions = Vec::new();
        ui.horizontal(|ui| {
            for (tab, n) in [
                (QueueTab::Queued, snap.queued_count),
                (QueueTab::Failed, snap.failed_count),
                (QueueTab::Successful, snap.successful_count),
            ] {
                if ui.selectable_label(self.tab == tab, tab_label(tab, n)).clicked() {
                    self.tab = tab;
                    self.sel.clear();
                    actions.push(QueueAction::Focus);
                }
            }
            let (shown, total) = match self.tab {
                QueueTab::Queued => (snap.queued.len(), snap.queued_count),
                QueueTab::Failed => (snap.failed.len(), snap.failed_count),
                QueueTab::Successful => (snap.successful.len(), snap.successful_count),
            };
            if total > shown {
                ui.label(RichText::new(hidden_note(shown, total)).color(theme::weak(ui.visuals())));
            }
        });
        let full = ui.available_rect_before_wrap();
        ui.painter().rect_filled(full, CornerRadius::ZERO, theme::list_bg(ui.visuals()));
        let jobs = self.jobs(snap);
        let rows = group(jobs);
        let order: Vec<JobId> = jobs.iter().map(|j| j.id).collect();
        let pal = Palette::for_visuals(ui.visuals());
        let mods = ui.input(|i| Mods { ctrl: i.modifiers.command || i.modifiers.ctrl, shift: i.modifiers.shift });
        let mut click: Option<(JobId, bool)> = None;
        let tab = self.tab;
        let sel = &self.sel;
        let mut menu_actions: Vec<QueueAction> = Vec::new();
        let selected_ids: Vec<JobId> = sel.selected_in_order(&order);
        let table_h = (ui.available_height() - 20.0 - 2.0 * ui.spacing().item_spacing.y - 2.0).max(0.0);
        TableBuilder::new(ui)
            .id_salt("queue_table")
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .max_scroll_height(table_h)
            .column(Column::initial(300.0).at_least(80.0).clip(true))
            .column(Column::exact(26.0))
            .column(Column::initial(280.0).at_least(80.0).clip(true))
            .column(Column::initial(90.0).at_least(40.0).clip(true))
            .column(Column::remainder().at_least(160.0).clip(true))
            .header(20.0, |mut h| {
                for t in ["Server / Local file", "", "Remote file", "Size", "Status"] {
                    h.col(|ui| {
                        ui.add_space(2.0);
                        ui.label(RichText::new(t).strong());
                    });
                }
            })
            .body(|body| {
                body.rows(crate::pane::ROW_H + 2.0, rows.len(), |mut row| {
                    let r = rows[row.index()];
                    match r {
                        QRow::Server(name) => {
                            row.col(|ui| {
                                icons::icon_label(ui, Icon::Server, 16.0);
                                ui.label(RichText::new(name).strong());
                            });
                            row.col(|_| {});
                            row.col(|_| {});
                            row.col(|_| {});
                            row.col(|_| {});
                        }
                        QRow::Job(j) => {
                            row.set_selected(sel.is_selected(&j.id));
                            row.col(|ui| {
                                ui.add_space(14.0);
                                icons::icon_label(ui, if j.is_dir { Icon::Folder } else { Icon::File }, 14.0);
                                ui.add(egui::Label::new(j.local.display().to_string()).truncate());
                            });
                            row.col(|ui| {
                                let (rect, _) = ui.allocate_exact_size(vec2(18.0, 16.0), Sense::hover());
                                icons::paint(
                                    ui.painter(),
                                    rect,
                                    if j.direction == Direction::Upload { Icon::Upload } else { Icon::Download },
                                    &pal,
                                );
                            });
                            row.col(|ui| {
                                ui.add(egui::Label::new(&j.remote).truncate());
                            });
                            row.col(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.add_space(4.0);
                                    ui.label(j.size.map(fmt::thousands).unwrap_or_default());
                                });
                            });
                            row.col(|ui| {
                                let text = status_text(j);
                                if j.state == JobState::Running {
                                    let frac = j.size.map(|s| fmt::percent(j.transferred, s)).unwrap_or(0.0);
                                    ui.add(
                                        egui::ProgressBar::new(frac).text(text).desired_height(15.0).corner_radius(2),
                                    );
                                } else {
                                    let color = match j.state {
                                        JobState::Failed => {
                                            theme::level_color(ui.visuals(), wherry_core::LogLevel::Error)
                                        }
                                        JobState::Done => {
                                            theme::level_color(ui.visuals(), wherry_core::LogLevel::Response)
                                        }
                                        _ => ui.visuals().text_color(),
                                    };
                                    ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
                                }
                            });
                            let resp = row.response();
                            if resp.clicked() {
                                click = Some((j.id, false));
                            }
                            if resp.secondary_clicked() {
                                click = Some((j.id, true));
                            }
                            resp.context_menu(|ui| {
                                menu(
                                    ui,
                                    tab,
                                    paused,
                                    !selected_ids.is_empty() || sel.is_selected(&j.id),
                                    &mut menu_actions,
                                )
                            });
                        }
                    }
                });
            });
        let rest = ui.available_rect_before_wrap();
        if rest.height() > 1.0 {
            let resp = ui.allocate_rect(rest, Sense::click());
            if resp.clicked() {
                self.sel.clear();
                actions.push(QueueAction::Focus);
            }
            resp.context_menu(|ui| menu(ui, tab, paused, false, &mut menu_actions));
        }
        if let Some((id, secondary)) = click {
            actions.push(QueueAction::Focus);
            if let Some(i) = order.iter().position(|x| *x == id) {
                if secondary {
                    self.sel.press(&order, i);
                } else {
                    self.sel.click(&order, i, mods);
                }
            }
        }
        let selected = self.sel.selected_in_order(&order);
        for a in menu_actions {
            actions.push(match a {
                QueueAction::Remove(_) => QueueAction::Remove(selected.clone()),
                QueueAction::Retry(_) => QueueAction::Retry(selected.clone()),
                other => other,
            });
        }
        if focused && !ui.ctx().egui_wants_keyboard_input() {
            if ui.input(|i| i.key_pressed(egui::Key::Delete)) && !selected.is_empty() {
                actions.push(QueueAction::Remove(selected.clone()));
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
                self.sel.select_all(&order);
            }
        }
        actions
    }
}

fn menu(ui: &mut egui::Ui, tab: QueueTab, paused: bool, has_sel: bool, actions: &mut Vec<QueueAction>) {
    let mut push = |ui: &mut egui::Ui, a: QueueAction| {
        actions.push(a);
        ui.close();
    };
    if paused {
        if ui.button("Process queue").clicked() {
            push(ui, QueueAction::Process);
        }
    } else if ui.button("Pause queue").clicked() {
        push(ui, QueueAction::Pause);
    }
    if ui.button("Stop and remove all").clicked() {
        push(ui, QueueAction::StopAll);
    }
    ui.separator();
    if ui.add_enabled(has_sel, egui::Button::new("Remove selected")).clicked() {
        push(ui, QueueAction::Remove(Vec::new()));
    }
    if tab == QueueTab::Failed {
        if ui.add_enabled(has_sel, egui::Button::new("Retry selected")).clicked() {
            push(ui, QueueAction::Retry(Vec::new()));
        }
        if ui.button("Retry all").clicked() {
            push(ui, QueueAction::RetryAll);
        }
    }
    if tab != QueueTab::Queued && ui.button("Clear list").clicked() {
        push(ui, QueueAction::Clear(tab));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use wherry_core::HashKind;

    fn job(state: JobState) -> JobView {
        JobView {
            id: 1,
            parent: None,
            site_name: "s".into(),
            direction: Direction::Upload,
            local: PathBuf::from("/a"),
            remote: "/b".into(),
            is_dir: false,
            size: Some(1000),
            transferred: 250,
            resumed_from: 0,
            state,
            speed_bps: 2048.0,
            eta_secs: Some(65),
            attempts: 1,
            error: None,
            verification: Verification::NotChecked,
            checking: None,
            started: None,
            finished: None,
        }
    }

    #[test]
    fn labels_use_full_counts() {
        assert_eq!(tab_label(QueueTab::Queued, 12_000), "Queued files (12000)");
        assert_eq!(hidden_note(1000, 12_000), "showing the first 1,000 of 12,000");
    }

    #[test]
    fn status_texts() {
        assert_eq!(status_text(&job(JobState::Queued)), "Queued");
        assert_eq!(status_text(&job(JobState::Running)), "25%  2.05 kB/s  ETA 00:01:05");
        let mut j = job(JobState::Running);
        j.resumed_from = 2048;
        j.attempts = 2;
        assert_eq!(status_text(&j), "25%  2.05 kB/s  ETA 00:01:05, resumed at 2.05 kB (attempt 2)");
        let mut j = job(JobState::Running);
        j.checking = Some(HashKind::Sha256);
        assert_eq!(status_text(&j), "Checking SHA-256...");
        let mut j = job(JobState::Done);
        j.verification = Verification::Checksum(HashKind::Sha256);
        assert_eq!(status_text(&j), "Transferred, SHA-256 verified");
        j.verification = Verification::SizeOnly;
        assert_eq!(status_text(&j), "Transferred, size checked");
        let mut j = job(JobState::Failed);
        j.error = Some("permission denied: /b".into());
        assert_eq!(status_text(&j), "Failed: permission denied: /b");
        assert_eq!(tab_label(QueueTab::Failed, 3), "Failed transfers (3)");
    }

    #[test]
    fn grouping_by_server() {
        let mut a = job(JobState::Queued);
        a.site_name = "one".into();
        let mut b = job(JobState::Queued);
        b.site_name = "two".into();
        b.id = 2;
        let mut c = job(JobState::Queued);
        c.site_name = "one".into();
        c.id = 3;
        let jobs = vec![a, b, c];
        let rows = group(&jobs);
        let shape: Vec<String> = rows
            .iter()
            .map(|r| match r {
                QRow::Server(s) => format!("S:{s}"),
                QRow::Job(j) => format!("J:{}", j.id),
            })
            .collect();
        assert_eq!(shape, ["S:one", "J:1", "J:3", "S:two", "J:2"]);
    }
}
