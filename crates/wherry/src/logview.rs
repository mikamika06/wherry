use std::collections::VecDeque;

use eframe::egui::{self, CornerRadius, Event, Sense, TextStyle, vec2};
use wherry_core::{Log, LogLine};

use crate::model::{Mods, Selection};
use crate::{fmt, theme};

const CAP: usize = 10_000;

#[derive(Default)]
pub struct LogUi {
    pub lines: VecDeque<LogLine>,
    next_seq: u64,
    sel: Selection<u64>,
}

pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.trim_end().chars() {
        if c.is_control() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn whole_rows_height(avail: f32, row_h: f32) -> f32 {
    ((avail / row_h).floor() * row_h).max(row_h)
}

pub fn line_text(l: &LogLine) -> String {
    format!("{}\t{}:\t{}", fmt::clock(l.time), l.level.label(), l.text)
}

impl LogUi {
    pub fn pull(&mut self, log: &Log) {
        if log.next_seq() == self.next_seq {
            return;
        }
        for l in log.since(self.next_seq) {
            self.next_seq = l.seq + 1;
            if self.lines.len() == CAP {
                self.lines.pop_front();
            }
            let mut l = l;
            if l.text.chars().any(char::is_control) {
                l.text = one_line(&l.text);
            }
            self.lines.push_back(l);
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.sel.clear();
    }

    pub fn selected_text(&self) -> String {
        self.lines.iter().filter(|l| self.sel.is_selected(&l.seq)).map(line_text).collect::<Vec<_>>().join("\n")
    }

    pub fn all_text(&self) -> String {
        self.lines.iter().map(line_text).collect::<Vec<_>>().join("\n")
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, focused: bool) -> bool {
        let mut clicked = false;
        let full = ui.max_rect();
        ui.painter().rect_filled(full, CornerRadius::ZERO, theme::list_bg(ui.visuals()));
        let font = TextStyle::Body.resolve(ui.style());
        let row_h = 17.0;
        let n = self.lines.len();
        let mods = ui.input(|i| Mods { ctrl: i.modifiers.command || i.modifiers.ctrl, shift: i.modifiers.shift });
        let weak = theme::weak(ui.visuals());
        let sel_fill = theme::selected_row(ui.visuals(), focused);
        let mut click: Option<(usize, bool)> = None;
        let mut action: Option<&'static str> = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        let whole_rows = whole_rows_height(ui.available_height(), row_h);
        egui::ScrollArea::both()
            .id_salt("message_log")
            .auto_shrink([false, false])
            .max_height(whole_rows)
            .stick_to_bottom(true)
            .show_rows(ui, row_h, n, |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for i in range {
                    let l = &self.lines[i];
                    let color = theme::level_color(ui.visuals(), l.level);
                    let time = ui.painter().layout_no_wrap(fmt::clock(l.time), font.clone(), weak);
                    let level = ui.painter().layout_no_wrap(format!("{}:", l.level.label()), font.clone(), color);
                    let text = ui.painter().layout_no_wrap(l.text.clone(), font.clone(), color);
                    let width = (170.0 + text.size().x + 12.0).max(ui.available_width());
                    let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
                    if self.sel.is_selected(&l.seq) {
                        ui.painter().rect_filled(rect, CornerRadius::ZERO, sel_fill);
                    }
                    let y = rect.center().y - time.size().y / 2.0;
                    ui.painter().galley(egui::pos2(rect.left() + 4.0, y), time, weak);
                    ui.painter().galley(egui::pos2(rect.left() + 72.0, y), level, color);
                    ui.painter().galley(egui::pos2(rect.left() + 160.0, y), text, color);
                    if resp.clicked() {
                        click = Some((i, false));
                    }
                    if resp.secondary_clicked() {
                        click = Some((i, true));
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Copy selected lines").clicked() {
                            action = Some("copy");
                            ui.close();
                        }
                        if ui.button("Copy all").clicked() {
                            action = Some("all");
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Clear message log").clicked() {
                            action = Some("clear");
                            ui.close();
                        }
                    });
                }
            });
        let rest = ui.available_rect_before_wrap();
        if rest.height() > 1.0 {
            let resp = ui.allocate_rect(rest, Sense::click());
            if resp.clicked() {
                self.sel.clear();
                clicked = true;
            }
            resp.context_menu(|ui| {
                if ui.button("Copy all").clicked() {
                    action = Some("all");
                    ui.close();
                }
                if ui.button("Clear message log").clicked() {
                    action = Some("clear");
                    ui.close();
                }
            });
        }
        if let Some((i, secondary)) = click {
            clicked = true;
            let order: Vec<u64> = self.lines.iter().map(|l| l.seq).collect();
            if secondary {
                self.sel.press(&order, i);
            } else {
                self.sel.click(&order, i, mods);
            }
        }
        match action {
            Some("copy") => ui.ctx().copy_text(self.selected_text()),
            Some("all") => ui.ctx().copy_text(self.all_text()),
            Some("clear") => self.clear(),
            _ => {}
        }
        if focused && !ui.ctx().egui_wants_keyboard_input() {
            let copy = ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Copy)));
            if copy && !self.sel.is_empty() {
                ui.ctx().copy_text(self.selected_text());
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
                let order: Vec<u64> = self.lines.iter().map(|l| l.seq).collect();
                self.sel.select_all(&order);
            }
        }
        clicked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wherry_core::LogLevel;

    #[test]
    fn control_characters_become_spaces() {
        assert_eq!(one_line("a\nb\r\nc\0d\t"), "a b c d");
        assert_eq!(one_line("plain"), "plain");
    }

    #[test]
    fn pulls_incrementally_and_formats() {
        let log = Log::new(100);
        let mut ui = LogUi::default();
        log.status("browse", "Connecting");
        log.error("browse", "Boom");
        ui.pull(&log);
        assert_eq!(ui.lines.len(), 2);
        log.command("browse", "LIST /");
        ui.pull(&log);
        ui.pull(&log);
        assert_eq!(ui.lines.len(), 3);
        assert_eq!(ui.lines[2].level, LogLevel::Command);
        let t = line_text(&ui.lines[1]);
        assert!(t.ends_with("\tError:\tBoom"), "{t}");
        let order: Vec<u64> = ui.lines.iter().map(|l| l.seq).collect();
        ui.sel.click(&order, 0, Mods::default());
        ui.sel.click(&order, 2, Mods { ctrl: true, shift: false });
        let s = ui.selected_text();
        assert!(s.contains("Connecting") && s.contains("LIST /") && !s.contains("Boom"));
        assert_eq!(ui.all_text().lines().count(), 3);
        ui.clear();
        assert!(ui.lines.is_empty());
        log.status("x", "after clear");
        ui.pull(&log);
        assert_eq!(ui.lines.len(), 1);
    }
}
