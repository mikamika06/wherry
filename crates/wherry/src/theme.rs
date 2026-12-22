use eframe::egui::{self, Color32, FontFamily, FontId, Margin, Stroke, TextStyle, Theme, ThemePreference, vec2};
use wherry_core::LogLevel;

pub fn apply(ctx: &egui::Context) {
    ctx.options_mut(|o| {
        o.theme_preference = ThemePreference::System;
        o.fallback_theme = Theme::Light;
    });
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(13.5, FontFamily::Proportional)),
            (TextStyle::Heading, FontId::new(17.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = vec2(6.0, 3.0);
        s.spacing.button_padding = vec2(6.0, 2.0);
        s.spacing.interact_size = vec2(36.0, 20.0);
        s.spacing.menu_margin = Margin::symmetric(6, 4);
        s.spacing.window_margin = Margin::same(10);
        s.spacing.combo_height = 300.0;
        s.interaction.selectable_labels = false;
        s.interaction.tooltip_delay = 0.4;
        s.animation_time = 0.08;
        s.visuals.table.cell_margin = Margin::symmetric(4, 0);
    });
    ctx.style_mut_of(Theme::Light, |s| {
        let v = &mut s.visuals;
        v.panel_fill = Color32::from_gray(240);
        v.window_fill = Color32::from_gray(248);
        v.extreme_bg_color = Color32::WHITE;
        v.faint_bg_color = Color32::from_gray(246);
        v.selection.bg_fill = Color32::from_rgb(196, 220, 248);
        v.selection.stroke = Stroke::new(1.0, Color32::from_rgb(30, 80, 150));
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_gray(200));
        v.widgets.inactive.weak_bg_fill = Color32::from_gray(228);
        v.widgets.inactive.bg_fill = Color32::from_gray(228);
        v.widgets.hovered.weak_bg_fill = Color32::from_gray(218);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, Color32::from_gray(20));
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_gray(15));
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_gray(165));
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_gray(110));
        v.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(30, 90, 170));
    });
    ctx.style_mut_of(Theme::Dark, |s| {
        let v = &mut s.visuals;
        v.panel_fill = Color32::from_gray(36);
        v.extreme_bg_color = Color32::from_gray(24);
        v.selection.bg_fill = Color32::from_rgb(40, 76, 120);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_gray(215));
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_gray(90));
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_gray(140));
    });
}

pub fn compare_tint(mark: crate::compare::Mark, dark: bool) -> Color32 {
    use crate::compare::Mark;
    let a = if dark { 56 } else { 84 };
    match mark {
        Mark::Lonely => Color32::from_rgba_unmultiplied(255, 190, 0, a),
        Mark::Newer => Color32::from_rgba_unmultiplied(40, 180, 80, a),
        Mark::Differs => Color32::from_rgba_unmultiplied(235, 70, 60, a),
    }
}

pub fn compare_swatch(mark: crate::compare::Mark) -> Color32 {
    use crate::compare::Mark;
    match mark {
        Mark::Lonely => Color32::from_rgb(240, 180, 0),
        Mark::Newer => Color32::from_rgb(40, 170, 80),
        Mark::Differs => Color32::from_rgb(220, 70, 60),
    }
}

pub fn list_bg(v: &egui::Visuals) -> Color32 {
    v.extreme_bg_color
}

pub fn selected_row(v: &egui::Visuals, focused: bool) -> Color32 {
    if focused { v.selection.bg_fill } else { v.selection.bg_fill.gamma_multiply(0.55) }
}

pub fn hover_row(v: &egui::Visuals) -> Color32 {
    if v.dark_mode { Color32::from_white_alpha(10) } else { Color32::from_black_alpha(10) }
}

pub fn drop_highlight(v: &egui::Visuals) -> Color32 {
    if v.dark_mode { Color32::from_rgb(120, 180, 255) } else { Color32::from_rgb(30, 110, 220) }
}

pub fn level_color(v: &egui::Visuals, level: LogLevel) -> Color32 {
    let dark = v.dark_mode;
    match level {
        LogLevel::Status => {
            if dark {
                Color32::from_gray(215)
            } else {
                Color32::from_gray(20)
            }
        }
        LogLevel::Command => {
            if dark {
                Color32::from_rgb(120, 170, 255)
            } else {
                Color32::from_rgb(0, 0, 170)
            }
        }
        LogLevel::Response => {
            if dark {
                Color32::from_rgb(110, 200, 120)
            } else {
                Color32::from_rgb(0, 120, 0)
            }
        }
        LogLevel::Error => {
            if dark {
                Color32::from_rgb(255, 110, 100)
            } else {
                Color32::from_rgb(200, 0, 0)
            }
        }
        LogLevel::Transfer => {
            if dark {
                Color32::from_rgb(220, 160, 255)
            } else {
                Color32::from_rgb(120, 40, 150)
            }
        }
    }
}

pub fn weak(v: &egui::Visuals) -> Color32 {
    v.weak_text_color()
}
