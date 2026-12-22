use std::f32::consts::{PI, TAU};

use eframe::egui::{self, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    SiteManager,
    Refresh,
    Log,
    LocalTree,
    RemoteTree,
    Queue,
    Process,
    Pause,
    Cancel,
    Disconnect,
    Reconnect,
    Folder,
    FolderUp,
    File,
    FileLink,
    Upload,
    Download,
    DropDown,
    Server,
    Compare,
    SyncBrowse,
    Edit,
}

pub struct Palette {
    pub fg: Color32,
    pub folder: Color32,
    pub folder_edge: Color32,
    pub paper: Color32,
    pub accent: Color32,
    pub green: Color32,
    pub red: Color32,
    pub orange: Color32,
}

impl Palette {
    pub fn for_visuals(v: &egui::Visuals) -> Palette {
        if v.dark_mode {
            Palette {
                fg: Color32::from_gray(210),
                folder: Color32::from_rgb(222, 180, 82),
                folder_edge: Color32::from_rgb(168, 128, 40),
                paper: Color32::from_gray(225),
                accent: Color32::from_rgb(110, 170, 235),
                green: Color32::from_rgb(110, 200, 120),
                red: Color32::from_rgb(235, 100, 90),
                orange: Color32::from_rgb(240, 160, 70),
            }
        } else {
            Palette {
                fg: Color32::from_gray(70),
                folder: Color32::from_rgb(242, 200, 96),
                folder_edge: Color32::from_rgb(190, 145, 45),
                paper: Color32::WHITE,
                accent: Color32::from_rgb(40, 110, 190),
                green: Color32::from_rgb(40, 150, 60),
                red: Color32::from_rgb(200, 50, 40),
                orange: Color32::from_rgb(225, 130, 30),
            }
        }
    }

    pub fn disabled(&self) -> Palette {
        let g = |c: Color32| c.gamma_multiply(0.4);
        Palette {
            fg: g(self.fg),
            folder: g(self.folder),
            folder_edge: g(self.folder_edge),
            paper: g(self.paper),
            accent: g(self.accent),
            green: g(self.green),
            red: g(self.red),
            orange: g(self.orange),
        }
    }
}

struct Pen<'a> {
    painter: &'a Painter,
    origin: Pos2,
    scale: f32,
}

impl Pen<'_> {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y) * self.scale
    }

    fn r(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(self.p(x0, y0), self.p(x1, y1))
    }

    fn w(&self, w: f32) -> f32 {
        (w * self.scale).max(1.0)
    }

    fn line(&self, pts: &[(f32, f32)], width: f32, color: Color32) {
        let pts: Vec<Pos2> = pts.iter().map(|(x, y)| self.p(*x, *y)).collect();
        self.painter.add(Shape::line(pts, Stroke::new(self.w(width), color)));
    }

    fn poly(&self, pts: &[(f32, f32)], fill: Color32, stroke: Option<(f32, Color32)>) {
        let pts: Vec<Pos2> = pts.iter().map(|(x, y)| self.p(*x, *y)).collect();
        let stroke = stroke.map(|(w, c)| Stroke::new(self.w(w), c)).unwrap_or(Stroke::NONE);
        self.painter.add(Shape::convex_polygon(pts, fill, stroke));
    }

    #[allow(clippy::too_many_arguments)]
    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32, radius: u8, fill: Color32, stroke: Option<(f32, Color32)>) {
        let r = self.r(x0, y0, x1, y1);
        self.painter.rect_filled(r, CornerRadius::same(radius), fill);
        if let Some((w, c)) = stroke {
            self.painter.rect_stroke(r, CornerRadius::same(radius), Stroke::new(self.w(w), c), StrokeKind::Inside);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn arc(&self, cx: f32, cy: f32, rad: f32, from: f32, to: f32, width: f32, color: Color32) -> Vec<Pos2> {
        let n = 18;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = from + (to - from) * i as f32 / n as f32;
                self.p(cx + rad * a.cos(), cy + rad * a.sin())
            })
            .collect();
        self.painter.add(Shape::line(pts.clone(), Stroke::new(self.w(width), color)));
        pts
    }

    fn head(&self, tip: Pos2, dir: Vec2, size: f32, color: Color32) {
        let d = dir.normalized();
        let n = vec2(-d.y, d.x);
        let s = size * self.scale;
        let a = tip - d * s + n * s * 0.75;
        let b = tip - d * s - n * s * 0.75;
        self.painter.add(Shape::convex_polygon(vec![tip, a, b], color, Stroke::NONE));
    }
}

pub fn paint(painter: &Painter, rect: Rect, icon: Icon, pal: &Palette) {
    let side = rect.width().min(rect.height());
    let origin = rect.center() - vec2(side, side) * 0.5;
    let pen = Pen { painter, origin, scale: side / 16.0 };
    let fg = pal.fg;
    match icon {
        Icon::SiteManager | Icon::Server => {
            for (i, y) in [1.5f32, 6.0, 10.5].iter().enumerate() {
                if icon == Icon::Server && i == 0 {
                    continue;
                }
                pen.rect(2.0, *y, 14.0, y + 4.0, 1, pal.paper, Some((1.0, fg)));
                pen.rect(4.0, y + 1.6, 4.8, y + 2.4, 0, pal.green, None);
                pen.line(&[(8.0, y + 2.0), (12.0, y + 2.0)], 0.9, fg);
            }
        }
        Icon::Refresh => {
            let pts = pen.arc(8.0, 8.0, 5.2, -PI * 0.35, PI * 1.45, 1.8, pal.green);
            let tip = pts[0];
            let prev = pts[2];
            pen.head(tip + (tip - prev).normalized() * 1.5 * pen.scale, tip - prev, 3.0, pal.green);
        }
        Icon::Log => {
            pen.rect(2.5, 1.5, 13.5, 14.5, 1, pal.paper, Some((1.0, fg)));
            for (i, y) in [4.5f32, 7.0, 9.5, 12.0].iter().enumerate() {
                let c = if i == 2 {
                    pal.red
                } else if i == 0 {
                    pal.accent
                } else {
                    fg
                };
                pen.line(&[(4.5, *y), (if i % 2 == 0 { 11.5 } else { 9.5 }, *y)], 1.1, c);
            }
        }
        Icon::LocalTree | Icon::RemoteTree => {
            pen.line(&[(3.5, 3.5), (3.5, 12.5)], 1.0, fg);
            pen.line(&[(3.5, 8.0), (6.0, 8.0)], 1.0, fg);
            pen.line(&[(3.5, 12.5), (6.0, 12.5)], 1.0, fg);
            pen.rect(1.5, 1.0, 6.0, 4.5, 1, pal.folder, Some((0.8, pal.folder_edge)));
            pen.rect(6.0, 6.0, 10.0, 9.8, 1, pal.folder, Some((0.8, pal.folder_edge)));
            pen.rect(6.0, 10.5, 10.0, 14.3, 1, pal.folder, Some((0.8, pal.folder_edge)));
            if icon == Icon::LocalTree {
                pen.rect(10.5, 1.0, 15.5, 5.0, 1, pal.paper, Some((1.0, pal.accent)));
                pen.line(&[(13.0, 5.0), (13.0, 6.5)], 1.0, pal.accent);
                pen.line(&[(11.5, 6.5), (14.5, 6.5)], 1.0, pal.accent);
            } else {
                pen.painter.circle_filled(pen.p(13.0, 3.8), 2.8 * pen.scale, pal.paper);
                pen.painter.circle_stroke(pen.p(13.0, 3.8), 2.8 * pen.scale, Stroke::new(pen.w(1.0), pal.accent));
                pen.line(&[(10.2, 3.8), (15.8, 3.8)], 0.8, pal.accent);
                pen.line(&[(13.0, 1.0), (13.0, 6.6)], 0.8, pal.accent);
            }
        }
        Icon::Queue => {
            for y in [3.0f32, 7.0, 11.0] {
                pen.rect(5.5, y, 14.5, y + 2.6, 1, pal.paper, Some((0.9, fg)));
            }
            pen.line(&[(2.5, 2.5), (2.5, 13.0)], 1.4, pal.accent);
            pen.head(pen.p(2.5, 14.5), vec2(0.0, 1.0), 2.4, pal.accent);
        }
        Icon::Process => {
            pen.poly(&[(4.0, 2.5), (13.5, 8.0), (4.0, 13.5)], pal.green, None);
        }
        Icon::Compare => {
            pen.rect(1.0, 2.0, 7.0, 14.0, 1, pal.paper, Some((0.9, fg)));
            pen.rect(9.0, 2.0, 15.0, 14.0, 1, pal.paper, Some((0.9, fg)));
            pen.rect(2.2, 4.0, 5.8, 5.8, 0, pal.orange, None);
            pen.rect(10.2, 7.0, 13.8, 8.8, 0, pal.green, None);
            pen.rect(2.2, 10.0, 5.8, 11.8, 0, pal.red, None);
            pen.rect(10.2, 10.0, 13.8, 11.8, 0, pal.red, None);
        }
        Icon::SyncBrowse => {
            pen.rect(1.0, 4.5, 6.5, 12.5, 1, pal.folder, Some((0.8, pal.folder_edge)));
            pen.rect(9.5, 4.5, 15.0, 12.5, 1, pal.folder, Some((0.8, pal.folder_edge)));
            pen.line(&[(5.0, 2.5), (11.0, 2.5)], 1.2, pal.accent);
            pen.head(pen.p(12.5, 2.5), vec2(1.0, 0.0), 2.2, pal.accent);
            pen.line(&[(11.0, 14.5), (5.0, 14.5)], 1.2, pal.accent);
            pen.head(pen.p(3.5, 14.5), vec2(-1.0, 0.0), 2.2, pal.accent);
        }
        Icon::Edit => {
            pen.poly(&[(3.0, 1.0), (10.0, 1.0), (13.0, 4.0), (13.0, 15.0), (3.0, 15.0)], pal.paper, Some((0.9, fg)));
            pen.line(&[(5.0, 12.0), (11.5, 5.5)], 2.2, pal.accent);
            pen.poly(&[(4.0, 13.0), (4.6, 10.9), (6.1, 12.4)], fg, None);
        }
        Icon::Pause => {
            pen.rect(3.5, 2.5, 6.8, 13.5, 1, pal.orange, None);
            pen.rect(9.2, 2.5, 12.5, 13.5, 1, pal.orange, None);
        }
        Icon::Cancel => {
            pen.painter.circle_filled(pen.p(8.0, 8.0), 6.5 * pen.scale, pal.red);
            pen.line(&[(5.3, 5.3), (10.7, 10.7)], 1.8, Color32::WHITE);
            pen.line(&[(10.7, 5.3), (5.3, 10.7)], 1.8, Color32::WHITE);
        }
        Icon::Disconnect => {
            pen.rect(1.5, 6.0, 5.5, 10.0, 1, fg, None);
            pen.line(&[(5.5, 7.0), (7.0, 7.0)], 1.0, fg);
            pen.line(&[(5.5, 9.0), (7.0, 9.0)], 1.0, fg);
            pen.rect(10.5, 6.0, 14.5, 10.0, 1, fg, None);
            pen.line(&[(9.0, 8.0), (10.5, 8.0)], 1.2, fg);
            pen.line(&[(6.5, 13.5), (9.5, 2.5)], 1.6, pal.red);
        }
        Icon::Reconnect => {
            let a = pen.arc(8.0, 8.0, 5.3, PI * 1.1, PI * 1.9, 1.7, pal.green);
            pen.head(a[a.len() - 1], a[a.len() - 1] - a[a.len() - 3], 2.8, pal.green);
            let b = pen.arc(8.0, 8.0, 5.3, PI * 0.1, PI * 0.9, 1.7, pal.green);
            pen.head(b[b.len() - 1], b[b.len() - 1] - b[b.len() - 3], 2.8, pal.green);
            pen.rect(6.0, 6.5, 10.0, 9.5, 1, fg, None);
        }
        Icon::Folder | Icon::FolderUp => {
            pen.poly(&[(1.0, 3.0), (6.0, 3.0), (7.5, 4.5), (7.5, 5.5), (1.0, 5.5)], pal.folder_edge, None);
            pen.rect(1.0, 4.5, 15.0, 13.5, 1, pal.folder, Some((0.8, pal.folder_edge)));
            if icon == Icon::FolderUp {
                pen.line(&[(8.0, 12.0), (8.0, 7.6)], 1.5, fg);
                pen.head(pen.p(8.0, 6.0), vec2(0.0, -1.0), 2.4, fg);
            }
        }
        Icon::File | Icon::FileLink => {
            pen.poly(&[(3.0, 1.0), (10.0, 1.0), (13.0, 4.0), (13.0, 15.0), (3.0, 15.0)], pal.paper, Some((0.9, fg)));
            pen.poly(&[(10.0, 1.0), (13.0, 4.0), (10.0, 4.0)], fg.gamma_multiply(0.35), None);
            if icon == Icon::FileLink {
                pen.line(&[(5.0, 13.0), (5.0, 10.0), (9.0, 10.0)], 1.2, pal.accent);
                pen.head(pen.p(10.6, 10.0), vec2(1.0, 0.0), 2.0, pal.accent);
            }
        }
        Icon::Upload | Icon::Download => {
            let (from, to) = if icon == Icon::Upload { ((2.0, 8.0), (12.0, 8.0)) } else { ((14.0, 8.0), (4.0, 8.0)) };
            pen.line(&[from, to], 1.8, pal.accent);
            let dir = if icon == Icon::Upload { vec2(1.0, 0.0) } else { vec2(-1.0, 0.0) };
            pen.head(pen.p(to.0, to.1) + dir * 2.5 * pen.scale, dir, 3.2, pal.accent);
        }
        Icon::DropDown => {
            pen.poly(&[(4.0, 6.0), (12.0, 6.0), (8.0, 10.5)], fg, None);
        }
    }
}

pub fn chevron(painter: &Painter, rect: Rect, expanded: bool, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.28;
    let pts = if expanded {
        vec![c + vec2(-s, -s * 0.5), c + vec2(s, -s * 0.5), c + vec2(0.0, s * 0.7)]
    } else {
        vec![c + vec2(-s * 0.5, -s), c + vec2(-s * 0.5, s), c + vec2(s * 0.7, 0.0)]
    };
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

pub fn sort_arrow(painter: &Painter, rect: Rect, ascending: bool, color: Color32) {
    let c = rect.center();
    let s = 3.5;
    let pts = if ascending {
        vec![c + vec2(-s, s * 0.5), c + vec2(s, s * 0.5), c + vec2(0.0, -s * 0.6)]
    } else {
        vec![c + vec2(-s, -s * 0.5), c + vec2(s, -s * 0.5), c + vec2(0.0, s * 0.6)]
    };
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn inside_round_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    let cx = x.clamp(x0 + r, x1 - r);
    let cy = y.clamp(y0 + r, y1 - r);
    (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}

fn inside_poly(x: f32, y: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub fn app_icon_rgba(size: u32) -> Vec<u8> {
    let n = size as f32;
    let bg_top = [36.0f32, 118.0, 150.0];
    let bg_bottom = [20.0f32, 72.0, 104.0];
    let water = [120.0f32, 196.0, 222.0];
    let hull = [250.0f32, 250.0, 246.0];
    let sail = [240.0f32, 150.0, 52.0];
    let mast = [60.0f32, 45.0, 35.0];
    let hull_pts = [(0.16, 0.62), (0.84, 0.62), (0.72, 0.76), (0.28, 0.76)];
    let sail_pts = [(0.52, 0.14), (0.52, 0.57), (0.22, 0.57)];
    let sail2_pts = [(0.56, 0.20), (0.80, 0.57), (0.56, 0.57)];
    let ss = 4;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..ss {
                for sx in 0..ss {
                    let x = (px as f32 + (sx as f32 + 0.5) / ss as f32) / n;
                    let y = (py as f32 + (sy as f32 + 0.5) / ss as f32) / n;
                    if !inside_round_rect(x, y, 0.04, 0.04, 0.96, 0.96, 0.2) {
                        continue;
                    }
                    let t = y;
                    let mut c = [
                        bg_top[0] + (bg_bottom[0] - bg_top[0]) * t,
                        bg_top[1] + (bg_bottom[1] - bg_top[1]) * t,
                        bg_top[2] + (bg_bottom[2] - bg_top[2]) * t,
                    ];
                    let wave = 0.80 + 0.018 * (x * TAU * 3.0).sin();
                    if y > wave && y < wave + 0.045 {
                        c = water;
                    }
                    if inside_poly(x, y, &sail_pts) || inside_poly(x, y, &sail2_pts) {
                        c = sail;
                    }
                    if (0.515..=0.565).contains(&x) && (0.10..=0.62).contains(&y) {
                        c = mast;
                    }
                    if inside_poly(x, y, &hull_pts) {
                        c = hull;
                    }
                    acc[0] += c[0];
                    acc[1] += c[1];
                    acc[2] += c[2];
                    acc[3] += 1.0;
                }
            }
            let i = ((py * size + px) * 4) as usize;
            if acc[3] > 0.0 {
                out[i] = (acc[0] / acc[3]) as u8;
                out[i + 1] = (acc[1] / acc[3]) as u8;
                out[i + 2] = (acc[2] / acc[3]) as u8;
                out[i + 3] = (acc[3] / (ss * ss) as f32 * 255.0) as u8;
            }
        }
    }
    out
}

pub fn app_icon(size: u32) -> egui::IconData {
    egui::IconData { rgba: app_icon_rgba(size), width: size, height: size }
}

pub fn tool_button(ui: &mut egui::Ui, icon: Icon, tooltip: &str, enabled: bool, active: bool) -> egui::Response {
    let size = vec2(26.0, 24.0);
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        if active {
            ui.painter().rect_filled(rect, CornerRadius::same(3), v.selection.bg_fill.gamma_multiply(0.35));
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(3),
                Stroke::new(1.0, v.selection.bg_fill.gamma_multiply(0.7)),
                StrokeKind::Inside,
            );
        }
        if enabled && resp.hovered() {
            let fill = if resp.is_pointer_button_down_on() {
                v.widgets.active.weak_bg_fill
            } else {
                v.widgets.hovered.weak_bg_fill
            };
            ui.painter().rect_filled(rect, CornerRadius::same(3), fill);
            ui.painter().rect_stroke(rect, CornerRadius::same(3), v.widgets.hovered.bg_stroke, StrokeKind::Inside);
        }
        let pal = Palette::for_visuals(v);
        let pal = if enabled { pal } else { pal.disabled() };
        let inner = Rect::from_center_size(rect.center(), vec2(18.0, 18.0));
        paint(ui.painter(), inner, icon, &pal);
    }
    resp.on_hover_text(tooltip)
}

pub fn small_dropdown_button(ui: &mut egui::Ui, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(12.0, 24.0), egui::Sense::click());
    let v = ui.visuals();
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(2), v.widgets.hovered.weak_bg_fill);
    }
    let pal = Palette::for_visuals(v);
    paint(ui.painter(), Rect::from_center_size(rect.center(), vec2(12.0, 12.0)), Icon::DropDown, &pal);
    resp.on_hover_text(tooltip)
}

pub fn dropdown_button(ui: &mut egui::Ui, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(18.0, 20.0), egui::Sense::click());
    let v = ui.visuals();
    let w = if resp.hovered() { &v.widgets.hovered } else { &v.widgets.inactive };
    ui.painter().rect_filled(rect, CornerRadius::same(2), w.weak_bg_fill);
    ui.painter().rect_stroke(rect, CornerRadius::same(2), w.bg_stroke, StrokeKind::Inside);
    let pal = Palette::for_visuals(v);
    paint(ui.painter(), Rect::from_center_size(rect.center(), vec2(12.0, 12.0)), Icon::DropDown, &pal);
    resp.on_hover_text(tooltip)
}

pub fn icon_label(ui: &mut egui::Ui, icon: Icon, size: f32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    let pal = Palette::for_visuals(ui.visuals());
    paint(ui.painter(), rect, icon, &pal);
    rect
}

pub fn drag_label_pos(pointer: Pos2) -> Pos2 {
    pointer + vec2(14.0, 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    #[test]
    fn app_icon_has_shape_and_transparent_corners() {
        let px = app_icon_rgba(64);
        assert_eq!(px.len(), 64 * 64 * 4);
        assert_eq!(px[3], 0);
        let center = ((40 * 64 + 32) * 4) as usize;
        assert_eq!(px[center + 3], 255);
        let hull = ((44 * 64 + 32) * 4) as usize;
        assert!(px[hull] > 240 && px[hull + 1] > 240);
    }

    #[test]
    fn polygon_test() {
        let tri = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)];
        assert!(inside_poly(0.2, 0.2, &tri));
        assert!(!inside_poly(0.8, 0.8, &tri));
        assert!(inside_round_rect(0.5, 0.5, 0.0, 0.0, 1.0, 1.0, 0.2));
        assert!(!inside_round_rect(0.01, 0.01, 0.0, 0.0, 1.0, 1.0, 0.2));
    }

    #[test]
    fn drag_label_offset() {
        assert_eq!(drag_label_pos(pos2(0.0, 0.0)), pos2(14.0, 10.0));
    }
}
