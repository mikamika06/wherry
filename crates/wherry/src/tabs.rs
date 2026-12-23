use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use wherry_core::{Caps, ConnectCtx, Connector, Site};

use crate::app::{AppMsg, Conn, ConnState, WherryApp};
use crate::browse::Browser;
use crate::model::Side;
use crate::pane::Pane;
use crate::sync::SyncBase;

pub struct TabState {
    pub conn: Conn,
    pub local: Pane<PathBuf>,
    pub remote: Pane<String>,
    pub browser: Browser,
    pub sync: Option<SyncBase>,
}

pub struct Tabs {
    pub order: Vec<u64>,
    pub parked: HashMap<u64, TabState>,
    pub active: u64,
    pub next: u64,
    pub connector: Arc<dyn Connector>,
    pub browse_ctx: ConnectCtx,
}

impl Tabs {
    pub fn new(connector: Arc<dyn Connector>, browse_ctx: ConnectCtx) -> Tabs {
        Tabs { order: vec![1], parked: HashMap::new(), active: 1, next: 2, connector, browse_ctx }
    }

    pub fn count(&self) -> usize {
        self.order.len()
    }

    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.order.iter().position(|t| *t == id)
    }
}

pub fn new_conn() -> Conn {
    Conn { site: None, session: 0, state: ConnState::Disconnected, caps: Caps::default(), busy: 0, last_error: None }
}

pub fn conn_title(conn: &Conn) -> String {
    match &conn.site {
        Some(s) if !s.name.is_empty() => s.name.clone(),
        Some(s) => {
            let user = if s.user.is_empty() { String::new() } else { format!("{}@", s.user) };
            format!("{user}{}", s.host)
        }
        None => "New tab".to_string(),
    }
}

impl WherryApp {
    pub(crate) fn spawn_browser(&self, id: u64) -> Browser {
        let tx = self.tx.clone();
        let c = self.egui_ctx.clone();
        Browser::spawn(
            self.rt(),
            self.tabs.connector.clone(),
            self.tabs.browse_ctx.clone(),
            Arc::new(move |e| {
                let _ = tx.lock().unwrap().send(AppMsg::Browse(id, e));
                c.request_repaint();
            }),
        )
    }

    fn swap_tab(&mut self, st: &mut TabState) {
        std::mem::swap(&mut self.conn, &mut st.conn);
        std::mem::swap(&mut self.local, &mut st.local);
        std::mem::swap(&mut self.remote, &mut st.remote);
        std::mem::swap(&mut self.browser, &mut st.browser);
        std::mem::swap(&mut self.sync, &mut st.sync);
    }

    pub(crate) fn with_tab<R>(&mut self, id: u64, f: impl FnOnce(&mut WherryApp) -> R) -> Option<R> {
        if id == self.tabs.active {
            return Some(f(self));
        }
        let mut st = self.tabs.parked.remove(&id)?;
        let prev = self.tabs.active;
        self.swap_tab(&mut st);
        self.tabs.active = id;
        let r = f(self);
        self.swap_tab(&mut st);
        self.tabs.active = prev;
        self.tabs.parked.insert(id, st);
        Some(r)
    }

    pub(crate) fn tab_ids(&self) -> Vec<u64> {
        self.tabs.order.clone()
    }

    pub(crate) fn switch_tab(&mut self, id: u64) {
        if id == self.tabs.active {
            return;
        }
        let Some(mut st) = self.tabs.parked.remove(&id) else { return };
        self.swap_tab(&mut st);
        self.tabs.parked.insert(self.tabs.active, st);
        self.tabs.active = id;
        self.compare_seen = None;
        self.drop_zones.clear();
    }

    pub(crate) fn new_tab(&mut self) -> u64 {
        let id = self.tabs.next;
        self.tabs.next += 1;
        let st = TabState {
            conn: new_conn(),
            local: Pane::new(Side::Local),
            remote: Pane::new(Side::Remote),
            browser: self.spawn_browser(id),
            sync: None,
        };
        let at = self.tabs.index_of(self.tabs.active).map(|i| i + 1).unwrap_or(self.tabs.order.len());
        self.tabs.order.insert(at, id);
        self.tabs.parked.insert(id, st);
        let local = self.local.cwd.clone();
        self.switch_tab(id);
        if let Some(p) = local {
            self.local_navigate(p);
        }
        id
    }

    pub(crate) fn close_tab(&mut self, id: u64) {
        if self.tabs.count() <= 1 {
            self.disconnect();
            self.sync = None;
            return;
        }
        let Some(i) = self.tabs.index_of(id) else { return };
        if id == self.tabs.active {
            let next = if i + 1 < self.tabs.order.len() { self.tabs.order[i + 1] } else { self.tabs.order[i - 1] };
            self.switch_tab(next);
        }
        self.tabs.order.retain(|t| *t != id);
        if let Some(st) = self.tabs.parked.remove(&id) {
            st.browser.disconnect(st.conn.session + 1);
        }
    }

    pub(crate) fn cycle_tab(&mut self, step: isize) {
        let n = self.tabs.order.len() as isize;
        if n < 2 {
            return;
        }
        let i = self.tabs.index_of(self.tabs.active).unwrap_or(0) as isize;
        let next = self.tabs.order[(i + step).rem_euclid(n) as usize];
        self.switch_tab(next);
    }

    pub(crate) fn tab_label(&self, id: u64) -> (String, ConnState) {
        if id == self.tabs.active {
            return (conn_title(&self.conn), self.conn.state);
        }
        match self.tabs.parked.get(&id) {
            Some(st) => (conn_title(&st.conn), st.conn.state),
            None => (String::new(), ConnState::Disconnected),
        }
    }

    pub(crate) fn disconnect_all_tabs(&mut self) {
        for st in self.tabs.parked.values() {
            st.browser.disconnect(st.conn.session + 1);
        }
    }

    pub(crate) fn connect_in_free_tab(&mut self, site: Site) {
        if self.conn.site.is_some() && self.conn.state != ConnState::Disconnected {
            self.new_tab();
        }
        self.connect(site);
    }

    pub(crate) fn tab_strip(&mut self, ui: &mut egui::Ui) {
        let mut switch_to = None;
        let mut close = None;
        let mut close_others = None;
        let mut add = false;
        let visuals = ui.visuals().clone();
        let strip = ui.max_rect();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for id in self.tab_ids() {
                let (title, state) = self.tab_label(id);
                let active = id == self.tabs.active;
                let title = shorten(&title, 32);
                let font = egui::TextStyle::Body.resolve(ui.style());
                let text_color = if active { visuals.strong_text_color() } else { visuals.text_color() };
                let galley = ui.painter().layout_no_wrap(title, font, text_color);
                let w = (galley.size().x + 56.0).clamp(110.0, 260.0);
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 25.0), Sense::click());
                let close_rect = Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), vec2(17.0, 17.0));
                let close_resp = ui.interact(close_rect, ui.make_persistent_id(("tab_close", id)), Sense::click());
                let fill = if active {
                    visuals.extreme_bg_color
                } else if resp.hovered() {
                    visuals.widgets.hovered.weak_bg_fill
                } else {
                    visuals.widgets.inactive.weak_bg_fill
                };
                let radius = CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 };
                let p = ui.painter();
                p.rect(rect, radius, fill, visuals.widgets.noninteractive.bg_stroke, StrokeKind::Inside);
                if active {
                    p.hline(rect.x_range().shrink(1.0), rect.bottom(), Stroke::new(2.0, visuals.extreme_bg_color));
                    p.hline(
                        rect.x_range().shrink(3.0),
                        rect.top() + 1.0,
                        Stroke::new(2.0, visuals.selection.stroke.color),
                    );
                }
                p.circle_filled(pos2(rect.left() + 13.0, rect.center().y), 4.0, state_color(state));
                let text_max = close_rect.left() - 6.0 - (rect.left() + 24.0);
                let text_pos = pos2(rect.left() + 24.0, rect.center().y - galley.size().y / 2.0);
                p.with_clip_rect(Rect::from_min_size(text_pos, vec2(text_max, galley.size().y)))
                    .galley(text_pos, galley, text_color);
                let x_color =
                    if close_resp.hovered() { visuals.strong_text_color() } else { visuals.weak_text_color() };
                if close_resp.hovered() {
                    p.rect_filled(close_rect, 3.0, visuals.widgets.hovered.weak_bg_fill);
                }
                let c = close_rect.center();
                let d = 3.5;
                p.line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], Stroke::new(1.4, x_color));
                p.line_segment([pos2(c.x - d, c.y + d), pos2(c.x + d, c.y - d)], Stroke::new(1.4, x_color));
                if close_resp.clicked() || resp.middle_clicked() {
                    close = Some(id);
                } else if resp.clicked() {
                    switch_to = Some(id);
                }
                resp.on_hover_text(self.tab_label(id).0).context_menu(|ui| {
                    if ui.button("Close tab").clicked() {
                        close = Some(id);
                        ui.close();
                    }
                    if ui.button("Close all other tabs").clicked() {
                        close_others = Some(id);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("New tab").clicked() {
                        add = true;
                        ui.close();
                    }
                });
            }
            let (rect, resp) = ui.allocate_exact_size(vec2(25.0, 25.0), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect.shrink(2.0), 4.0, visuals.widgets.hovered.weak_bg_fill);
            }
            let c = rect.center();
            let color = if resp.hovered() { visuals.strong_text_color() } else { visuals.text_color() };
            ui.painter().line_segment([pos2(c.x - 5.0, c.y), pos2(c.x + 5.0, c.y)], Stroke::new(1.5, color));
            ui.painter().line_segment([pos2(c.x, c.y - 5.0), pos2(c.x, c.y + 5.0)], Stroke::new(1.5, color));
            if resp.on_hover_text("New tab").clicked() {
                add = true;
            }
        });
        let y = ui.min_rect().bottom();
        ui.painter().hline(strip.x_range(), y, visuals.widgets.noninteractive.bg_stroke);
        if let Some(id) = switch_to {
            self.switch_tab(id);
        }
        if let Some(keep) = close_others {
            for id in self.tab_ids() {
                if id != keep {
                    self.close_tab(id);
                }
            }
            self.switch_tab(keep);
        }
        if let Some(id) = close {
            self.close_tab(id);
        }
        if add {
            self.new_tab();
        }
    }
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('\u{2026}');
    out
}

fn state_color(state: ConnState) -> Color32 {
    match state {
        ConnState::Connected => Color32::from_rgb(40, 170, 80),
        ConnState::Connecting => Color32::from_rgb(235, 170, 0),
        ConnState::Lost => Color32::from_rgb(220, 70, 60),
        ConnState::Disconnected => Color32::from_gray(160),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_titles_are_cut_with_an_ellipsis() {
        assert_eq!(shorten("short", 32), "short");
        let long = "deploy@very-long-host-name.example.internal";
        let s = shorten(long, 20);
        assert_eq!(s.chars().count(), 20);
        assert!(s.ends_with('\u{2026}'));
    }
}
