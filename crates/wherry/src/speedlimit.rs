use std::f32::consts::PI;

use eframe::egui::{self, Color32, CornerRadius, Painter, Pos2, Rect, RichText, Sense, Shape, Stroke, pos2, vec2};

use crate::app::WherryApp;
use crate::dialogs::Dialog;
use crate::fmt;
use crate::icons::Palette;
use crate::settings::Settings;

pub const MAX_KIB: u64 = 10_000_000;

pub fn format_kib(kib: u64) -> String {
    if kib >= 1024 && kib.is_multiple_of(1024) {
        format!("{} MiB/s", fmt::thousands(kib / 1024))
    } else if kib >= 1024 && (kib * 10).is_multiple_of(1024) {
        format!("{:.1} MiB/s", kib as f64 / 1024.0)
    } else {
        format!("{} KiB/s", fmt::thousands(kib))
    }
}

pub fn limit_text(kib: u64) -> String {
    if kib == 0 { "no limit".to_string() } else { format_kib(kib) }
}

pub fn status_text(s: &Settings) -> String {
    if !s.speed_limits {
        return "No speed limit".to_string();
    }
    format!("\u{2193} {}   \u{2191} {}", limit_text(s.download_limit_kib), limit_text(s.upload_limit_kib))
}

pub fn tooltip(s: &Settings) -> String {
    let values = format!("download {}, upload {}", limit_text(s.download_limit_kib), limit_text(s.upload_limit_kib));
    if s.speed_limits {
        format!("Speed limits are on: {values}.\nClick to turn them off. Right-click to change them.")
    } else {
        format!("Transfers run at full speed.\nClick to limit them ({values}). Right-click to change the limits.")
    }
}

pub fn log_text(s: &Settings) -> String {
    if s.speed_limits {
        format!(
            "Speed limits on: download {}, upload {}",
            limit_text(s.download_limit_kib),
            limit_text(s.upload_limit_kib)
        )
    } else {
        "Speed limits off".to_string()
    }
}

pub(crate) fn settings_rows(ui: &mut egui::Ui, s: &mut Settings) {
    ui.label("Speed limits:");
    ui.checkbox(&mut s.speed_limits, "Limit transfer speed");
    ui.end_row();
    let on = s.speed_limits;
    ui.add_enabled(on, egui::Label::new("Download limit:"));
    ui.add_enabled(on, egui::DragValue::new(&mut s.download_limit_kib).range(0..=MAX_KIB).speed(8.0).suffix(" KiB/s"));
    ui.end_row();
    ui.add_enabled(on, egui::Label::new("Upload limit:"));
    ui.add_enabled(on, egui::DragValue::new(&mut s.upload_limit_kib).range(0..=MAX_KIB).speed(8.0).suffix(" KiB/s"));
    ui.end_row();
    ui.label("");
    let hint = RichText::new("0 means no limit in that direction. All transfers share the limit.")
        .color(ui.visuals().weak_text_color());
    ui.add_enabled(on, egui::Label::new(hint).wrap());
    ui.end_row();
}

fn paint_gauge(painter: &Painter, rect: Rect, color: Color32, limited: bool) {
    let r = rect.width().min(rect.height()) * 0.5;
    let c = pos2(rect.center().x, rect.center().y + r * 0.3);
    let at = |a: f32, k: f32| -> Pos2 { pos2(c.x + r * k * a.cos(), c.y - r * k * a.sin()) };
    let stroke = Stroke::new(1.6, color);
    let points: Vec<Pos2> = (0..=16).map(|i| at(PI + 0.3 - (PI + 0.6) * i as f32 / 16.0, 1.0)).collect();
    painter.add(Shape::line(points, stroke));
    let needle = if limited { PI * 0.62 } else { PI * 0.12 };
    painter.line_segment([c, at(needle, 0.82)], Stroke::new(1.8, color));
    painter.circle_filled(c, 1.9, color);
}

impl WherryApp {
    pub(crate) fn set_speed_limits(&mut self, on: bool) {
        self.settings.speed_limits = on;
        self.engine.set_config(self.settings.engine_config(Some(self.paths.transfer_log.clone())));
        self.log.status("app", log_text(&self.settings));
        self.save_settings();
    }

    pub(crate) fn open_speed_limit_settings(&mut self) {
        self.dialogs.push_back(Dialog::Settings(Box::new(self.settings.clone())));
    }

    pub(crate) fn speed_limit_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Speed limits", |ui| {
            let mut on = self.settings.speed_limits;
            if ui.checkbox(&mut on, "Enable").on_hover_text(tooltip(&self.settings)).changed() {
                self.set_speed_limits(on);
                ui.close();
            }
            if ui.button("Configure...").clicked() {
                self.open_speed_limit_settings();
                ui.close();
            }
        });
    }

    pub(crate) fn speed_limit_indicator(&mut self, ui: &mut egui::Ui) {
        let on = self.settings.speed_limits;
        let v = ui.visuals().clone();
        let color = if on { v.text_color() } else { v.weak_text_color() };
        let icon_color = if on { Palette::for_visuals(&v).accent } else { v.weak_text_color() };
        let font = egui::TextStyle::Body.resolve(ui.style());
        let galley = ui.painter().layout_no_wrap(status_text(&self.settings), font, color);
        let icon = 15.0;
        let size = vec2(4.0 + icon + 5.0 + galley.size().x + 5.0, galley.size().y.max(icon) + 2.0);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        if ui.is_rect_visible(rect) {
            if resp.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::same(3), v.widgets.hovered.weak_bg_fill);
            }
            let icon_rect =
                Rect::from_center_size(pos2(rect.left() + 4.0 + icon / 2.0, rect.center().y), vec2(icon, icon));
            paint_gauge(ui.painter(), icon_rect, icon_color, on);
            let text_pos = pos2(icon_rect.right() + 5.0, rect.center().y - galley.size().y / 2.0);
            ui.painter().galley(text_pos, galley, color);
        }
        let resp = resp.on_hover_text(tooltip(&self.settings));
        if resp.clicked() {
            self.set_speed_limits(!on);
        }
        resp.context_menu(|ui| {
            let label = if on { "Turn speed limits off" } else { "Turn speed limits on" };
            if ui.button(label).clicked() {
                self.set_speed_limits(!on);
                ui.close();
            }
            if ui.button("Configure speed limits...").clicked() {
                self.open_speed_limit_settings();
                ui.close();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_formats() {
        assert_eq!(format_kib(100), "100 KiB/s");
        assert_eq!(format_kib(1000), "1,000 KiB/s");
        assert_eq!(format_kib(1024), "1 MiB/s");
        assert_eq!(format_kib(1536), "1.5 MiB/s");
        assert_eq!(format_kib(1500), "1,500 KiB/s");
        assert_eq!(format_kib(20 * 1024), "20 MiB/s");
        assert_eq!(limit_text(0), "no limit");
    }

    #[test]
    fn status_and_tooltip_follow_the_settings() {
        let mut s = Settings { download_limit_kib: 1024, upload_limit_kib: 512, ..Settings::default() };
        assert_eq!(status_text(&s), "No speed limit");
        assert!(tooltip(&s).contains("full speed"));
        assert_eq!(log_text(&s), "Speed limits off");
        s.speed_limits = true;
        assert_eq!(status_text(&s), "\u{2193} 1 MiB/s   \u{2191} 512 KiB/s");
        assert!(tooltip(&s).starts_with("Speed limits are on: download 1 MiB/s, upload 512 KiB/s."));
        s.upload_limit_kib = 0;
        assert_eq!(log_text(&s), "Speed limits on: download 1 MiB/s, upload no limit");
    }
}
