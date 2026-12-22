use std::sync::Arc;
use std::time::{Duration, Instant};

use wherry_core::{Backend, Error, Result, Site, path};

use crate::engine::Inner;
use crate::state::{IdleConn, SiteKey, site_key};

pub(crate) struct Conn {
    inner: Arc<Inner>,
    pub key: SiteKey,
    pub no: usize,
    pub source: String,
    pub reused: bool,
    pub broken: bool,
    backend: Option<Box<dyn Backend>>,
    done: bool,
}

enum Got {
    Reuse(Box<dyn Backend>, usize),
    New(usize),
    Wait(Arc<tokio::sync::Notify>),
}

impl Conn {
    fn new(inner: &Arc<Inner>, key: SiteKey, no: usize, backend: Option<Box<dyn Backend>>, reused: bool) -> Conn {
        Conn {
            inner: inner.clone(),
            key,
            no,
            source: format!("transfer {no}"),
            reused,
            broken: false,
            backend,
            done: false,
        }
    }

    pub fn backend(&mut self) -> &mut (dyn Backend + 'static) {
        self.backend.as_deref_mut().expect("connection")
    }

    pub fn release(mut self) {
        self.done = true;
        let b = self.backend.take();
        let key = self.key.clone();
        let (no, broken) = (self.no, self.broken);
        self.inner.with_state(move |s, fx| {
            let parallel = s.config.parallel.max(1);
            let active = s.active > 0;
            let Some(pool) = s.pools.get_mut(&key) else {
                if let Some(b) = b {
                    fx.close.push(b);
                }
                return;
            };
            match b {
                Some(b) if !broken && active && pool.open <= parallel => {
                    pool.idle.push(IdleConn { backend: b, no, since: Instant::now() });
                    pool.released.notify_one();
                    fx.wake = true;
                }
                Some(b) => {
                    pool.forget(no);
                    fx.close.push(b);
                }
                None => pool.forget(no),
            }
        });
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        drop(self.backend.take());
        let key = self.key.clone();
        let no = self.no;
        self.inner.with_state(|s, _| {
            if let Some(pool) = s.pools.get_mut(&key) {
                pool.forget(no);
            }
        });
    }
}

pub(crate) async fn acquire(inner: &Arc<Inner>, site: &Arc<Site>) -> Result<Conn> {
    let key = site_key(site);
    loop {
        let got = inner.with_state(|s, _| {
            let parallel = s.config.parallel.max(1);
            let pool = s.pools.entry(key.clone()).or_default();
            if let Some(ic) = pool.idle.pop() {
                return Got::Reuse(ic.backend, ic.no);
            }
            if pool.open < parallel {
                pool.open += 1;
                return Got::New(pool.take_number());
            }
            Got::Wait(pool.released.clone())
        });
        match got {
            Got::Reuse(b, no) => return Ok(Conn::new(inner, key, no, Some(b), true)),
            Got::New(no) => {
                let mut c = Conn::new(inner, key, no, None, false);
                let ctx = inner.ctx.with_source(c.source.clone());
                let b = inner.connector.connect(site, &ctx).await?;
                c.backend = Some(b);
                return Ok(c);
            }
            Got::Wait(n) => {
                let _ = tokio::time::timeout(Duration::from_millis(250), n.notified()).await;
            }
        }
    }
}

pub(crate) async fn ensure_dir(inner: &Arc<Inner>, conn: &mut Conn, dir: &str) -> Result<()> {
    let dir = path::normalize(dir);
    if dir == "/" {
        return Ok(());
    }
    let key = conn.key.clone();
    let mut prefixes = Vec::new();
    let mut cur = String::from("/");
    for c in path::components(&dir) {
        cur = path::join(&cur, &c);
        prefixes.push(cur.clone());
    }
    let known: Vec<(bool, bool)> = {
        let s = inner.lock();
        let pool = s.pools.get(&key);
        prefixes
            .iter()
            .map(|p| pool.map_or((false, false), |pool| (pool.dirs.contains(p), pool.fresh.contains(p))))
            .collect()
    };
    if known.last().is_none_or(|k| k.0) {
        return Ok(());
    }
    let mut existing = Vec::new();
    let mut created = Vec::new();
    let mut parent_created = false;
    for (i, p) in prefixes.iter().enumerate() {
        if known[i].0 {
            parent_created = known[i].1;
            continue;
        }
        if !parent_created {
            match conn.backend().stat(p).await {
                Ok(e) if e.is_dir() => {
                    existing.push(p.clone());
                    continue;
                }
                Ok(_) => return Err(Error::AlreadyExists(format!("{p} exists and is not a directory"))),
                Err(e) if e.is_not_found() => {}
                Err(e) => return Err(e),
            }
        }
        match conn.backend().mkdir(p).await {
            Ok(()) => {
                created.push(p.clone());
                parent_created = true;
            }
            Err(Error::AlreadyExists(_)) => {
                existing.push(p.clone());
                parent_created = false;
            }
            Err(e) => return Err(e),
        }
    }
    let mut s = inner.lock();
    if let Some(pool) = s.pools.get_mut(&key) {
        pool.dirs.extend(existing);
        for c in created {
            pool.dirs.insert(c.clone());
            pool.fresh.insert(c);
        }
    }
    Ok(())
}

pub(crate) fn claim_if_fresh(inner: &Arc<Inner>, conn: &Conn, remote: &str) -> bool {
    let Some(parent) = path::parent(remote) else { return false };
    let mut s = inner.lock();
    let Some(pool) = s.pools.get_mut(&conn.key) else { return false };
    pool.fresh.contains(&parent) && pool.written.insert(remote.to_string())
}
