use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use wherry_core::{Caps, ConnectCtx, Connector};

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

    pub(crate) fn move_tab(&mut self, from: usize, to: usize) {
        if from < self.tabs.order.len() && to < self.tabs.order.len() && from != to {
            let id = self.tabs.order.remove(from);
            self.tabs.order.insert(to, id);
        }
    }

    pub(crate) fn disconnect_all_tabs(&mut self) {
        for st in self.tabs.parked.values() {
            st.browser.disconnect(st.conn.session + 1);
        }
    }
}
