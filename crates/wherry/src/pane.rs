use std::collections::{HashMap, HashSet};

use eframe::egui::{self, Align, CornerRadius, Key, Layout, Modifiers, RichText, Sense, Stroke, StrokeKind, vec2};
use egui_extras::{Column, TableBuilder};
use wherry_core::Entry;

use crate::compare::Mark;
use crate::icons::{self, Icon, Palette};
use crate::model::{
    DirRef, DropZone, Mods, PathKey, Row, Selection, Side, SortColumn, SortSpec, XferItem, ZoneKind, sort_rows,
    summarize,
};
use crate::{fmt, theme};

pub const UP: &str = "..";
pub const ROW_H: f32 = 18.0;
const HISTORY_LEN: usize = 30;

pub struct Pane<P: PathKey> {
    pub side: Side,
    pub cwd: Option<P>,
    pub path_text: String,
    pub history: Vec<P>,
    pub cache: HashMap<P, Vec<Entry>>,
    pub pending: HashSet<P>,
    pub errors: HashMap<P, String>,
    pub expanded: HashSet<P>,
    pub rows: Vec<Row>,
    pub order: Vec<String>,
    pub sort: SortSpec,
    pub sel: Selection<String>,
    pub scroll_to: Option<usize>,
    pub tree_scroll_to_cwd: bool,
    pub tree_scroll_tries: u8,
    pub hidden: HashSet<String>,
    pub marks: HashMap<String, Mark>,
    pub listing_gen: u64,
    pub filter: crate::filters::Matcher,
    pub filtered: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PaneAction<P> {
    Navigate(P),
    Load(P),
    Up,
    Refresh,
    Transfer { names: Vec<String>, start: bool },
    Mkdir { enter: bool },
    NewFile,
    Edit(String),
    Open(String),
    Rename(String),
    Delete(Vec<String>),
    Chmod(Vec<String>),
    CopyPath(Vec<String>),
    DragStart(Vec<String>),
    Focus,
}

pub struct ListCtx<'a> {
    pub focused: bool,
    pub connected: bool,
    pub can_chmod: bool,
    pub other_ready: bool,
    pub zones: &'a mut Vec<DropZone>,
}

#[derive(Clone, Copy)]
struct MenuCtx {
    side: Side,
    is_up: bool,
    count: usize,
    can_chmod: bool,
    other_ready: bool,
    connected: bool,
}

impl<P: PathKey> Pane<P> {
    pub fn new(side: Side) -> Pane<P> {
        Pane {
            side,
            cwd: None,
            path_text: String::new(),
            history: Vec::new(),
            cache: HashMap::new(),
            pending: HashSet::new(),
            errors: HashMap::new(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            order: Vec::new(),
            sort: SortSpec::default(),
            sel: Selection::default(),
            scroll_to: None,
            tree_scroll_to_cwd: false,
            tree_scroll_tries: 0,
            hidden: HashSet::new(),
            marks: HashMap::new(),
            listing_gen: 0,
            filter: crate::filters::Matcher::default(),
            filtered: 0,
        }
    }

    pub fn reset(&mut self) {
        let generation = self.listing_gen + 1;
        let filter = std::mem::take(&mut self.filter);
        *self = Pane::new(self.side);
        self.listing_gen = generation;
        self.filter = filter;
    }

    pub fn set_filter(&mut self, filter: crate::filters::Matcher) {
        if self.filter != filter {
            self.filter = filter;
            self.rebuild_rows();
        }
    }

    pub fn current_entries(&self) -> Option<&Vec<Entry>> {
        self.cwd.as_ref().and_then(|c| self.cache.get(c))
    }

    pub fn set_comparison(&mut self, marks: HashMap<String, Mark>, hidden: HashSet<String>) {
        if self.marks != marks || self.hidden != hidden {
            self.marks = marks;
            self.hidden = hidden;
            self.rebuild_rows();
        }
    }

    pub fn has_parent(&self) -> bool {
        self.cwd.as_ref().and_then(|c| c.parent_dir()).is_some()
    }

    pub fn offset(&self) -> usize {
        usize::from(self.has_parent())
    }

    pub fn navigate(&mut self, path: P) -> bool {
        let same = self.cwd.as_ref() == Some(&path);
        self.cwd = Some(path.clone());
        self.path_text = path.display();
        self.history.retain(|h| h != &path);
        self.history.insert(0, path.clone());
        self.history.truncate(HISTORY_LEN);
        for a in path.ancestors_inclusive() {
            self.expanded.insert(a);
        }
        if !same {
            self.sel.clear();
            self.scroll_to = Some(0);
        }
        self.tree_scroll_to_cwd = true;
        self.tree_scroll_tries = 0;
        self.listing_gen += 1;
        self.rebuild_rows();
        !self.cache.contains_key(&path)
    }

    pub fn set_listing(&mut self, path: P, entries: Vec<Entry>) {
        self.pending.remove(&path);
        self.errors.remove(&path);
        self.cache.insert(path.clone(), entries);
        if self.cwd.as_ref() == Some(&path) {
            self.listing_gen += 1;
            self.rebuild_rows();
        }
    }

    pub fn set_error(&mut self, path: P, message: String) {
        self.pending.remove(&path);
        if self.cwd.as_ref() == Some(&path) {
            self.errors.insert(path, message);
        }
    }

    pub fn invalidate(&mut self, path: &P) {
        self.cache.remove(path);
    }

    pub fn rebuild_rows(&mut self) {
        let entries = self.cwd.as_ref().and_then(|c| self.cache.get(c));
        let mut filtered = 0;
        self.rows = entries
            .map(|e| {
                e.iter()
                    .filter(|e| e.name != "." && e.name != ".." && !self.hidden.contains(&e.name))
                    .filter(|e| {
                        let hide = self.filter.hides(&e.name, e.is_dir());
                        filtered += usize::from(hide);
                        !hide
                    })
                    .cloned()
                    .map(Row::new)
                    .collect()
            })
            .unwrap_or_default();
        self.filtered = filtered;
        sort_rows(&mut self.rows, self.sort);
        self.rebuild_order();
    }

    fn rebuild_order(&mut self) {
        let mut order = Vec::with_capacity(self.rows.len() + 1);
        if self.has_parent() {
            order.push(UP.to_string());
        }
        order.extend(self.rows.iter().map(|r| r.entry.name.clone()));
        self.order = order;
        self.sel.retain_present(&self.order);
    }

    pub fn set_sort(&mut self, sort: SortSpec) {
        self.sort = sort;
        sort_rows(&mut self.rows, sort);
        self.rebuild_order();
    }

    pub fn row(&self, name: &str) -> Option<&Row> {
        self.rows.iter().find(|r| r.entry.name == name)
    }

    pub fn selected_names(&self) -> Vec<String> {
        self.sel.selected_in_order(&self.order).into_iter().filter(|n| n != UP).collect()
    }

    pub fn items(&self, names: &[String]) -> Vec<XferItem> {
        names.iter().filter_map(|n| self.row(n)).map(|r| XferItem::from_entry(&r.entry)).collect()
    }

    pub fn tree_children(&self, path: &P) -> Option<Vec<P>> {
        let entries = self.cache.get(path)?;
        let mut names: Vec<&str> =
            entries.iter().filter(|e| e.is_dir() && e.name != "." && e.name != "..").map(|e| e.name.as_str()).collect();
        names.sort_by(|a, b| crate::model::natural_cmp(a, b));
        Some(names.into_iter().map(|n| path.join_name(n)).collect())
    }

    pub fn summary(&self, connecting: bool) -> String {
        if self.cwd.is_none() {
            return if connecting { "Connecting...".to_string() } else { "Not connected.".to_string() };
        }
        let selected = self.selected_names();
        if selected.is_empty() {
            let (f, d, b) = summarize(self.rows.iter());
            let text = fmt::listing_summary(f, d, b, false);
            if self.filtered > 0 {
                format!("{text} ({} hidden by filters)", fmt::thousands(self.filtered as u64))
            } else {
                text
            }
        } else {
            let set: HashSet<&String> = selected.iter().collect();
            let (f, d, b) = summarize(self.rows.iter().filter(|r| set.contains(&r.entry.name)));
            fmt::listing_summary(f, d, b, true)
        }
    }

    pub fn is_loading(&self) -> bool {
        self.cwd.as_ref().is_some_and(|c| self.pending.contains(c) && !self.cache.contains_key(c))
    }
}

#[derive(Clone, Copy)]
enum RowEvent {
    Click(usize, Mods),
    Double(usize),
    Secondary(usize),
    Drag(usize),
}

fn columns(side: Side) -> &'static [SortColumn] {
    match side {
        Side::Local => &[SortColumn::Name, SortColumn::Size, SortColumn::Type, SortColumn::Modified],
        Side::Remote => &[
            SortColumn::Name,
            SortColumn::Size,
            SortColumn::Type,
            SortColumn::Modified,
            SortColumn::Permissions,
            SortColumn::Owner,
        ],
    }
}

fn mods(m: &Modifiers) -> Mods {
    Mods { ctrl: m.command || m.ctrl, shift: m.shift }
}

pub fn list_widget<P: PathKey>(ui: &mut egui::Ui, pane: &mut Pane<P>, lc: ListCtx<'_>) -> Vec<PaneAction<P>> {
    let mut actions: Vec<PaneAction<P>> = Vec::new();
    let full = ui.max_rect();
    let side = pane.side;
    ui.painter().rect_filled(full, CornerRadius::ZERO, theme::list_bg(ui.visuals()));
    let Some(cwd) = pane.cwd.clone() else {
        ui.allocate_ui_with_layout(full.size(), Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
            ui.label(
                RichText::new(if lc.connected { "Connecting..." } else { "Not connected to any server" })
                    .color(theme::weak(ui.visuals())),
            );
        });
        return actions;
    };
    lc.zones.push(DropZone { rect: full, kind: ZoneKind::Pane, dir: cwd.to_dir_ref() });
    let pal = Palette::for_visuals(ui.visuals());
    let offset = pane.offset();
    let n = pane.order.len();
    let cols = columns(side);
    let mut events: Vec<RowEvent> = Vec::new();
    let mut header_clicked: Option<SortColumn> = None;
    let selected_names = pane.selected_names();
    let sel_count = selected_names.len();
    let input_mods = ui.input(|i| i.modifiers);
    let focused = lc.focused;
    let cursor_stroke = Stroke::new(1.0, ui.visuals().selection.stroke.color.gamma_multiply(0.8));
    egui::ScrollArea::horizontal().id_salt(("filelist_h", side)).auto_shrink([false, false]).show(ui, |ui| {
        ui.set_max_width((ui.available_width() - 4.0).max(0.0));
        let dark = ui.visuals().dark_mode;
        let mut table = TableBuilder::new(ui)
            .id_salt(("filelist", side))
            .striped(false)
            .resizable(true)
            .sense(Sense::click_and_drag())
            .cell_layout(Layout::left_to_right(Align::Center))
            .auto_shrink([false, true])
            .max_scroll_height(f32::INFINITY);
        for (i, c) in cols.iter().enumerate() {
            let col = match c {
                SortColumn::Name => Column::initial(if side == Side::Local { 220.0 } else { 140.0 }).at_least(80.0),
                SortColumn::Size => Column::initial(96.0).at_least(40.0),
                SortColumn::Type => Column::initial(if side == Side::Local { 72.0 } else { 62.0 }).at_least(40.0),
                SortColumn::Modified => Column::initial(108.0).at_least(40.0),
                SortColumn::Permissions => Column::initial(76.0).at_least(40.0),
                SortColumn::Owner => Column::initial(90.0).at_least(40.0),
            };
            let col = if i + 1 == cols.len() { Column::remainder().at_least(40.0) } else { col };
            table = table.column(col.clip(true));
        }
        if let Some(i) = pane.scroll_to.take() {
            table = table.scroll_to_row(i, None);
        }
        let zones = lc.zones;
        let sort = pane.sort;
        let order = &pane.order;
        let rows = &pane.rows;
        let sel = &pane.sel;
        let marks = &pane.marks;
        table
            .header(ROW_H + 2.0, |mut h| {
                for c in cols {
                    let (_, resp) = h.col(|ui| {
                        ui.add_space(2.0);
                        ui.label(RichText::new(c.label()).strong());
                        if sort.column == *c {
                            let r = ui.max_rect();
                            let arrow = egui::Rect::from_center_size(
                                egui::pos2(r.right() - 8.0, r.center().y),
                                vec2(10.0, 10.0),
                            );
                            icons::sort_arrow(ui.painter(), arrow, sort.ascending, theme::weak(ui.visuals()));
                        }
                    });
                    if resp.clicked() {
                        header_clicked = Some(*c);
                    }
                }
            })
            .body(|body| {
                body.rows(ROW_H, n, |mut row| {
                    let i = row.index();
                    let name = &order[i];
                    let is_up = offset == 1 && i == 0;
                    let r = if is_up { None } else { rows.get(i - offset) };
                    let selected = sel.is_selected(name);
                    row.set_selected(selected);
                    let tint = if selected { None } else { marks.get(name).map(|m| theme::compare_tint(*m, dark)) };
                    for c in cols {
                        row.col(|ui| {
                            if let Some(t) = tint {
                                let r = ui.max_rect().expand2(vec2(4.0, 1.0));
                                ui.painter().rect_filled(r, CornerRadius::ZERO, t);
                            }
                            match c {
                                SortColumn::Name => {
                                    let icon = match r {
                                        None => Icon::FolderUp,
                                        Some(r) if r.is_dir() => Icon::Folder,
                                        Some(r) if r.entry.is_link => Icon::FileLink,
                                        Some(_) => Icon::File,
                                    };
                                    let (ir, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                    icons::paint(ui.painter(), ir, icon, &pal);
                                    ui.add(egui::Label::new(name.as_str()).truncate());
                                }
                                SortColumn::Size => {
                                    if let Some(r) = r {
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.add_space(4.0);
                                            ui.label(&r.size_text);
                                        });
                                    }
                                }
                                SortColumn::Type => {
                                    if let Some(r) = r {
                                        ui.add(egui::Label::new(&r.type_text).truncate());
                                    }
                                }
                                SortColumn::Modified => {
                                    if let Some(r) = r {
                                        ui.add(egui::Label::new(&r.modified_text).truncate());
                                    }
                                }
                                SortColumn::Permissions => {
                                    if let Some(r) = r {
                                        ui.add(
                                            egui::Label::new(RichText::new(&r.perms_text).monospace().size(12.0))
                                                .truncate(),
                                        );
                                    }
                                }
                                SortColumn::Owner => {
                                    if let Some(r) = r {
                                        ui.add(egui::Label::new(&r.owner_text).truncate());
                                    }
                                }
                            }
                        });
                    }
                    let resp = row.response();
                    if focused && sel.cursor() == Some(name) {
                        let painter = resp.ctx.layer_painter(resp.layer_id).with_clip_rect(resp.rect.expand(1.0));
                        painter.rect_stroke(
                            resp.rect.shrink(0.5),
                            CornerRadius::ZERO,
                            cursor_stroke,
                            StrokeKind::Inside,
                        );
                    }
                    let is_dir_row = is_up || r.is_some_and(Row::is_dir);
                    if is_dir_row {
                        let dir =
                            if is_up { cwd.parent_dir().unwrap_or_else(|| cwd.clone()) } else { cwd.join_name(name) };
                        zones.push(DropZone { rect: resp.rect, kind: ZoneKind::Row, dir: dir.to_dir_ref() });
                    }
                    if resp.double_clicked() {
                        events.push(RowEvent::Double(i));
                    } else if resp.clicked() {
                        events.push(RowEvent::Click(i, mods(&input_mods)));
                    } else if resp.secondary_clicked() {
                        events.push(RowEvent::Secondary(i));
                    }
                    if resp.drag_started() && !is_up {
                        events.push(RowEvent::Drag(i));
                    }
                    let enter = if r.is_some_and(Row::is_dir) { Some(cwd.join_name(name)) } else { None };
                    let count = if selected { sel_count.max(1) } else { 1 };
                    let mc = MenuCtx {
                        side,
                        is_up,
                        count,
                        can_chmod: lc.can_chmod,
                        other_ready: lc.other_ready,
                        connected: lc.connected,
                    };
                    resp.context_menu(|ui| {
                        row_menu(ui, mc, enter, &mut actions, name);
                    });
                });
            });
        let rest = ui.available_rect_before_wrap();
        if rest.height() > 2.0 {
            let resp = ui.allocate_rect(rest, Sense::click());
            if resp.clicked() || resp.secondary_clicked() {
                pane.sel.clear();
                actions.push(PaneAction::Focus);
            }
            resp.context_menu(|ui| {
                create_items(ui, &mut actions);
                if ui.button("Refresh").clicked() {
                    actions.push(PaneAction::Refresh);
                    ui.close();
                }
            });
        }
    });
    if let Some(c) = header_clicked {
        let spec = pane.sort.clicked(c);
        pane.set_sort(spec);
    }
    for ev in events {
        actions.push(PaneAction::Focus);
        match ev {
            RowEvent::Click(i, m) => pane.sel.click(&pane.order, i, m),
            RowEvent::Secondary(i) => pane.sel.press(&pane.order, i),
            RowEvent::Double(i) => {
                pane.sel.select_only(&pane.order, i);
                activate(pane, i, &mut actions, false);
            }
            RowEvent::Drag(i) => {
                pane.sel.press(&pane.order, i);
                let names = pane.selected_names();
                if !names.is_empty() {
                    actions.push(PaneAction::DragStart(names));
                }
            }
        }
    }
    if focused {
        keyboard(ui, pane, &mut actions);
    }
    actions
}

fn activate<P: PathKey>(pane: &Pane<P>, i: usize, actions: &mut Vec<PaneAction<P>>, use_selection: bool) {
    let Some(name) = pane.order.get(i) else { return };
    if name == UP && pane.offset() == 1 && i == 0 {
        actions.push(PaneAction::Up);
        return;
    }
    let Some(cwd) = &pane.cwd else { return };
    match pane.row(name) {
        Some(r) if r.is_dir() && !use_selection => actions.push(PaneAction::Navigate(cwd.join_name(name))),
        Some(r) if r.is_dir() && pane.selected_names().len() <= 1 => {
            actions.push(PaneAction::Navigate(cwd.join_name(name)))
        }
        Some(_) => {
            let names = if use_selection { pane.selected_names() } else { vec![name.clone()] };
            actions.push(PaneAction::Transfer { names, start: true });
        }
        None => {}
    }
}

fn keyboard<P: PathKey>(ui: &egui::Ui, pane: &mut Pane<P>, actions: &mut Vec<PaneAction<P>>) {
    if ui.ctx().egui_wants_keyboard_input() {
        return;
    }
    let (down, up, pgdn, pgup, home, end, enter, back, del, f2, all, shift) = ui.input_mut(|i| {
        (
            i.key_pressed(Key::ArrowDown),
            i.key_pressed(Key::ArrowUp),
            i.key_pressed(Key::PageDown),
            i.key_pressed(Key::PageUp),
            i.key_pressed(Key::Home),
            i.key_pressed(Key::End),
            i.key_pressed(Key::Enter),
            i.key_pressed(Key::Backspace),
            i.key_pressed(Key::Delete),
            i.key_pressed(Key::F2),
            i.consume_key(Modifiers::COMMAND, Key::A),
            i.modifiers.shift,
        )
    });
    let order = pane.order.clone();
    let delta: Option<isize> = if down {
        Some(1)
    } else if up {
        Some(-1)
    } else if pgdn {
        Some(20)
    } else if pgup {
        Some(-20)
    } else {
        None
    };
    if let Some(d) = delta {
        pane.scroll_to = pane.sel.move_cursor(&order, d, shift);
    } else if home {
        pane.scroll_to = pane.sel.jump(&order, 0, shift);
    } else if end {
        pane.scroll_to = pane.sel.jump(&order, order.len().saturating_sub(1), shift);
    }
    if all {
        let off = pane.offset();
        pane.sel.select_all(&order[off.min(order.len())..]);
    }
    if enter && let Some(i) = pane.sel.cursor_index(&order) {
        activate(pane, i, actions, true);
    }
    if back {
        actions.push(PaneAction::Up);
    }
    let names = pane.selected_names();
    if del && !names.is_empty() {
        actions.push(PaneAction::Delete(names.clone()));
    }
    if f2 && let Some(name) = pane.sel.cursor().cloned().filter(|n| n != UP) {
        actions.push(PaneAction::Rename(name));
    }
}

fn create_items<P: PathKey>(ui: &mut egui::Ui, actions: &mut Vec<PaneAction<P>>) {
    if ui.button("Create directory...").clicked() {
        actions.push(PaneAction::Mkdir { enter: false });
        ui.close();
    }
    if ui.button("Create directory and enter it...").clicked() {
        actions.push(PaneAction::Mkdir { enter: true });
        ui.close();
    }
    if ui.button("Create new file...").clicked() {
        actions.push(PaneAction::NewFile);
        ui.close();
    }
}

fn row_menu<P: PathKey>(
    ui: &mut egui::Ui,
    mc: MenuCtx,
    enter: Option<P>,
    actions: &mut Vec<PaneAction<P>>,
    name: &str,
) {
    let MenuCtx { side, is_up, count, can_chmod, other_ready, connected } = mc;
    if is_up {
        if ui.button("Enter directory").clicked() {
            actions.push(PaneAction::Up);
            ui.close();
        }
        ui.separator();
        create_items(ui, actions);
        if ui.button("Refresh").clicked() {
            actions.push(PaneAction::Refresh);
            ui.close();
        }
        return;
    }
    let is_file = enter.is_none();
    let what = if side == Side::Local { "Upload" } else { "Download" };
    if ui.add_enabled(other_ready, egui::Button::new(what)).clicked() {
        actions.push(PaneAction::Transfer { names: Vec::new(), start: true });
        ui.close();
    }
    if ui.add_enabled(other_ready, egui::Button::new("Add files to queue")).clicked() {
        actions.push(PaneAction::Transfer { names: Vec::new(), start: false });
        ui.close();
    }
    if let Some(path) = enter.filter(|_| count == 1)
        && ui.button("Enter directory").clicked()
    {
        actions.push(PaneAction::Navigate(path));
        ui.close();
    }
    if is_file && count == 1 {
        match side {
            Side::Local => {
                if ui.button("Open").clicked() {
                    actions.push(PaneAction::Open(name.to_string()));
                    ui.close();
                }
                if ui.button("Edit").clicked() {
                    actions.push(PaneAction::Edit(name.to_string()));
                    ui.close();
                }
            }
            Side::Remote => {
                if ui.add_enabled(connected, egui::Button::new("View/Edit")).clicked() {
                    actions.push(PaneAction::Edit(name.to_string()));
                    ui.close();
                }
            }
        }
    }
    ui.separator();
    create_items(ui, actions);
    if ui.button("Refresh").clicked() {
        actions.push(PaneAction::Refresh);
        ui.close();
    }
    let mut push = |ui: &mut egui::Ui, a: PaneAction<P>| {
        actions.push(a);
        ui.close();
    };
    ui.separator();
    if ui.add_enabled(count == 1, egui::Button::new("Rename")).clicked() {
        push(ui, PaneAction::Rename(name.to_string()));
    }
    if ui.button("Delete").clicked() {
        push(ui, PaneAction::Delete(Vec::new()));
    }
    let copy_label = if side == Side::Local { "Copy path to clipboard" } else { "Copy URL(s) to clipboard" };
    if ui.button(copy_label).clicked() {
        push(ui, PaneAction::CopyPath(Vec::new()));
    }
    if side == Side::Remote {
        ui.separator();
        if ui.add_enabled(can_chmod, egui::Button::new("File permissions...")).clicked() {
            push(ui, PaneAction::Chmod(Vec::new()));
        }
    }
}

pub fn tree_widget<P: PathKey>(
    ui: &mut egui::Ui,
    pane: &mut Pane<P>,
    focused: bool,
    zones: &mut Vec<DropZone>,
) -> Vec<PaneAction<P>> {
    let mut actions = Vec::new();
    let full = ui.max_rect();
    ui.painter().rect_filled(full, CornerRadius::ZERO, theme::list_bg(ui.visuals()));
    let Some(cwd) = pane.cwd.clone() else {
        ui.allocate_space(ui.available_size());
        return actions;
    };
    let root = cwd.root_of();
    let mut flat: Vec<(P, usize, bool, Option<bool>)> = Vec::new();
    let mut stack = vec![(root, 0usize)];
    while let Some((p, depth)) = stack.pop() {
        let expanded = pane.expanded.contains(&p);
        let children = pane.tree_children(&p);
        let has_children = children.as_ref().map(|c| !c.is_empty());
        flat.push((p.clone(), depth, expanded, has_children));
        if expanded && let Some(ch) = children {
            for c in ch.into_iter().rev() {
                stack.push((c, depth + 1));
            }
        }
    }
    let pal = Palette::for_visuals(ui.visuals());
    let sel_fill = theme::selected_row(ui.visuals(), focused);
    let text_color = ui.visuals().text_color();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let cwd_index = flat.iter().position(|(p, ..)| *p == cwd);
    let scroll_to_cwd = pane.tree_scroll_to_cwd && cwd_index.is_some();
    if scroll_to_cwd {
        pane.tree_scroll_to_cwd = false;
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut area = egui::ScrollArea::both().id_salt(("tree", pane.side)).auto_shrink([false, false]);
    if let (true, Some(i)) = (scroll_to_cwd, cwd_index) {
        area = area.vertical_scroll_offset(tree_offset_for(i, full.height(), flat.len()));
    }
    let out = area.show_rows(ui, ROW_H, flat.len(), |ui, range| {
        for idx in range {
            let (p, depth, expanded, has_children) = &flat[idx];
            let label = p.leaf();
            let indent = 6.0 + *depth as f32 * 16.0;
            let galley = ui.painter().layout_no_wrap(label, font.clone(), text_color);
            let width = (indent + 40.0 + galley.size().x).max(ui.available_width());
            let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click_and_drag());
            if *p == cwd {
                ui.painter().rect_filled(rect, CornerRadius::ZERO, sel_fill);
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::ZERO, theme::hover_row(ui.visuals()));
            }
            let arrow = egui::Rect::from_min_size(egui::pos2(rect.left() + indent, rect.top() + 2.0), vec2(14.0, 14.0));
            if *has_children != Some(false) {
                icons::chevron(ui.painter(), arrow, *expanded, theme::weak(ui.visuals()));
            }
            let icon_rect =
                egui::Rect::from_min_size(egui::pos2(arrow.right() + 2.0, rect.top() + 1.0), vec2(16.0, 16.0));
            icons::paint(ui.painter(), icon_rect, if *p == root_of(p) { Icon::Server } else { Icon::Folder }, &pal);
            ui.painter().galley(
                egui::pos2(icon_rect.right() + 4.0, rect.center().y - galley.size().y / 2.0),
                galley,
                text_color,
            );
            zones.push(DropZone { rect, kind: ZoneKind::Tree, dir: p.to_dir_ref() });
            if resp.clicked() {
                actions.push(PaneAction::Focus);
                let on_arrow = resp.interact_pointer_pos().is_some_and(|pos| pos.x < arrow.right() + 1.0);
                if on_arrow {
                    if *expanded {
                        pane.expanded.remove(p);
                    } else {
                        pane.expanded.insert(p.clone());
                        if !pane.cache.contains_key(p) {
                            actions.push(PaneAction::Load(p.clone()));
                        }
                    }
                } else if *p != cwd {
                    actions.push(PaneAction::Navigate(p.clone()));
                }
            }
            if resp.double_clicked() && !(*expanded) {
                pane.expanded.insert(p.clone());
                if !pane.cache.contains_key(p) {
                    actions.push(PaneAction::Load(p.clone()));
                }
            }
            let path = p.clone();
            resp.context_menu(|ui| {
                if ui.button("Enter directory").clicked() {
                    actions.push(PaneAction::Navigate(path.clone()));
                    ui.close();
                }
                if ui.button("Refresh").clicked() {
                    actions.push(PaneAction::Load(path.clone()));
                    ui.close();
                }
            });
        }
    });
    if let (true, Some(i)) = (scroll_to_cwd, cwd_index) {
        let top = out.state.clamped_offset().y;
        let shown = top..=top + out.inner_rect.height();
        let row = i as f32 * ROW_H;
        if !(shown.contains(&row) && shown.contains(&(row + ROW_H))) && pane.tree_scroll_tries < TREE_SCROLL_TRIES {
            pane.tree_scroll_tries += 1;
            pane.tree_scroll_to_cwd = true;
            ui.ctx().request_repaint();
        } else {
            pane.tree_scroll_tries = 0;
        }
    }
    for (p, _, expanded, has_children) in &flat {
        if *expanded && has_children.is_none() && !pane.pending.contains(p) {
            actions.push(PaneAction::Load(p.clone()));
        }
    }
    actions
}

const TREE_SCROLL_TRIES: u8 = 8;

fn tree_offset_for(index: usize, visible: f32, rows: usize) -> f32 {
    let centered = index as f32 * ROW_H - visible / 2.0 + ROW_H;
    let last = ((rows as f32 * ROW_H - visible) / ROW_H).floor().max(0.0);
    (centered / ROW_H).round().clamp(0.0, last) * ROW_H
}

fn root_of<P: PathKey>(p: &P) -> P {
    p.root_of()
}

pub fn dir_ref_display(d: &DirRef) -> String {
    match d {
        DirRef::Local(p) => p.display().to_string(),
        DirRef::Remote(s) => s.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_hide_rows_and_survive_a_reset() {
        use wherry_core::{Entry, EntryKind};
        let mut pane: Pane<String> = Pane::new(Side::Remote);
        let entry = |name: &str, kind: EntryKind| Entry::new(name, kind, 1);
        pane.navigate("/site".to_string());
        pane.set_listing(
            "/site".to_string(),
            vec![
                entry("index.html", EntryKind::File),
                entry(".DS_Store", EntryKind::File),
                entry(".git", EntryKind::Dir),
            ],
        );
        assert_eq!(pane.rows.len(), 3);
        let mut f = crate::filters::FilterSettings::default();
        f.remote.set(crate::filters::Builtin::SystemFiles, true);
        f.remote.set(crate::filters::Builtin::VersionControl, true);
        pane.set_filter(crate::filters::Matcher::new(&f, Side::Remote));
        let names: Vec<&str> = pane.rows.iter().map(|r| r.entry.name.as_str()).collect();
        assert_eq!(names, vec!["index.html"]);
        assert!(pane.summary(false).ends_with("(2 hidden by filters)"), "{}", pane.summary(false));
        pane.reset();
        assert!(pane.filter.is_active());
    }

    #[test]
    fn revealing_a_tree_row_starts_on_a_whole_row() {
        for (index, visible, rows) in [(4, 90.0, 40), (17, 133.0, 60), (2, 300.0, 5), (55, 97.0, 56)] {
            let off = tree_offset_for(index, visible, rows);
            assert_eq!(off % ROW_H, 0.0, "offset {off} for row {index}");
            assert!(off >= 0.0);
            assert!(index as f32 * ROW_H >= off && (index as f32 + 1.0) * ROW_H <= off + visible.max(ROW_H) + ROW_H);
        }
    }
}
