use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use wherry_core::{EntryKind, Error, LogLevel, Result, Site, path};

use crate::api::*;
use crate::engine::Inner;
use crate::pool::{self, Conn};
use crate::worker::{backoff, io_err, mtime_secs};

const MAX_LINK_DEPTH: u32 = 32;
const LIST_BATCH: usize = 32;

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(crate) struct Child {
    pub remote: String,
    pub local: PathBuf,
    pub size: u64,
    pub modified: Option<i64>,
}

struct ScanCtx {
    site: Arc<Site>,
    direction: Direction,
    local: PathBuf,
    remote: String,
    known: HashSet<String>,
    retries: u32,
    retry_delay: Duration,
}

struct Walk {
    files: u64,
    dirs: u64,
    errors: u32,
    attempts: u32,
    source: String,
}

pub(crate) async fn run(inner: &Arc<Inner>, id: JobId, epoch: u64) {
    let sc = inner.with_state(|s, _| {
        let retries = s.config.retries;
        let retry_delay = s.config.retry_delay;
        let j = s.current(id, epoch)?;
        let children = j.dir.as_ref().map(|d| d.children.clone()).unwrap_or_default();
        let (site, direction, local, remote, attempts, source) = (
            j.site.clone(),
            j.view.direction,
            j.view.local.clone(),
            j.view.remote.clone(),
            j.view.attempts,
            j.source.clone(),
        );
        let known = children.iter().filter_map(|c| s.jobs.get(c)).map(|c| c.view.remote.clone()).collect();
        Some((ScanCtx { site, direction, local, remote, known, retries, retry_delay }, attempts, source))
    });
    let Some((sc, attempts, source)) = sc else { return };
    let mut w = Walk { files: 0, dirs: 0, errors: 0, attempts, source };
    let what = match sc.direction {
        Direction::Upload => sc.local.display().to_string(),
        Direction::Download => sc.remote.clone(),
    };
    inner.log(LogLevel::Status, &w.source, format!("Scanning directory {what}"));
    let mut conn: Option<Conn> = None;
    let res = match sc.direction {
        Direction::Download => download_tree(inner, id, epoch, &sc, &mut conn, &mut w).await,
        Direction::Upload => upload_tree(inner, id, epoch, &sc, &mut conn, &mut w).await,
    };
    if let Some(c) = conn.take() {
        c.release();
    }
    if matches!(res, Err(Error::Cancelled)) && !inner.is_current(id, epoch) {
        return;
    }
    inner.with_state(|s, fx| {
        let Some(j) = s.current(id, epoch) else { return };
        j.view.attempts = w.attempts;
        j.source = w.source.clone();
        j.view.state = JobState::Running;
        if let Some(d) = j.dir.as_mut() {
            d.scanned = true;
            d.scan_errors += w.errors;
            if let Err(e) = &res {
                d.scan_error = Some(format!("scan failed: {e}"));
            }
            j.view.size = Some(d.bytes_total);
        }
        let text = match &res {
            Ok(()) => format!("Directory scan of {what} finished: {} files in {} directories", w.files, w.dirs),
            Err(e) => format!("Directory scan of {what} failed after {} files: {e}", w.files),
        };
        let level = if res.is_ok() { LogLevel::Status } else { LogLevel::Error };
        fx.log(level, &w.source, text);
        fx.changed = true;
        s.check_dir(id, fx);
    });
}

async fn remote_op<T, F>(
    inner: &Arc<Inner>,
    id: JobId,
    epoch: u64,
    sc: &ScanCtx,
    conn: &mut Option<Conn>,
    w: &mut Walk,
    mut op: F,
) -> Result<T>
where
    F: for<'c> FnMut(&'c mut Conn) -> BoxFut<'c, Result<T>>,
{
    let mut free = true;
    let mut n = 0u32;
    loop {
        if !inner.is_current(id, epoch) {
            return Err(Error::Cancelled);
        }
        let mut reused = false;
        let r = if conn.is_none() {
            match pool::acquire(inner, &sc.site).await {
                Ok(c) => {
                    w.source = c.source.clone();
                    *conn = Some(c);
                    Ok(())
                }
                Err(e) => Err(e),
            }
        } else {
            Ok(())
        };
        let r = match r {
            Ok(()) => {
                let c = conn.as_mut().expect("connection");
                reused = c.reused;
                let r = op(c).await;
                c.reused = false;
                r
            }
            Err(e) => Err(e),
        };
        match r {
            Ok(v) => return Ok(v),
            Err(e) => {
                if e.needs_new_connection() {
                    *conn = None;
                }
                if reused && free && e.needs_new_connection() {
                    free = false;
                    continue;
                }
                if e.is_retryable() && n < sc.retries {
                    let delay = backoff(sc.retry_delay, n);
                    n += 1;
                    w.attempts += 1;
                    let attempts = w.attempts;
                    let still = inner.with_state(|s, fx| match s.current(id, epoch) {
                        Some(j) => {
                            j.view.attempts = attempts;
                            fx.changed = true;
                            true
                        }
                        None => false,
                    });
                    if !still {
                        return Err(Error::Cancelled);
                    }
                    inner.log(
                        LogLevel::Transfer,
                        &w.source,
                        format!(
                            "Retrying directory operation in {:.1} s (attempt {n} of {}): {e}",
                            delay.as_secs_f64(),
                            sc.retries
                        ),
                    );
                    tokio::time::sleep(delay).await;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

fn add_children(inner: &Arc<Inner>, id: JobId, epoch: u64, files: Vec<Child>) -> Result<()> {
    if inner.with_state(|s, fx| s.add_children(id, epoch, files, fx)) { Ok(()) } else { Err(Error::Cancelled) }
}

fn safe_name(name: &str) -> bool {
    !(name.is_empty() || name == "." || name == ".." || name.contains('/') || (cfg!(windows) && name.contains('\\')))
}

struct Node {
    remote: String,
    real: String,
    local: PathBuf,
    links: u32,
}

async fn download_tree(
    inner: &Arc<Inner>,
    id: JobId,
    epoch: u64,
    sc: &ScanCtx,
    conn: &mut Option<Conn>,
    w: &mut Walk,
) -> Result<()> {
    let mut queue = VecDeque::new();
    let mut deferred = VecDeque::new();
    queue.push_back(Node { remote: sc.remote.clone(), real: sc.remote.clone(), local: sc.local.clone(), links: 0 });
    let mut visited = HashSet::new();
    let mut root = true;
    loop {
        let mut batch = Vec::new();
        while batch.len() < LIST_BATCH {
            let Some(node) = queue.pop_front().or_else(|| if batch.is_empty() { deferred.pop_front() } else { None })
            else {
                break;
            };
            if !visited.insert(node.real.clone()) {
                inner.log(
                    LogLevel::Status,
                    &w.source,
                    format!("Skipping {}: the directory it links to is already part of this transfer", node.remote),
                );
                continue;
            }
            if let Err(e) = tokio::fs::create_dir_all(&node.local).await {
                let e = io_err(e, &node.local);
                if root {
                    return Err(e);
                }
                w.errors += 1;
                inner.log(LogLevel::Error, &w.source, format!("Could not create {}: {e}", node.local.display()));
                continue;
            }
            batch.push(node);
            if root {
                break;
            }
        }
        if batch.is_empty() {
            if queue.is_empty() && deferred.is_empty() {
                break;
            }
            continue;
        }
        let dirs: Vec<String> = batch.iter().map(|n| n.remote.clone()).collect();
        let listed = remote_op(inner, id, epoch, sc, conn, w, |c| {
            let ds = dirs.clone();
            Box::pin(async move {
                let mut rs = c.backend().list_many(&ds).await;
                match rs.iter().position(|r| r.as_ref().is_err_and(|e| e.needs_new_connection() || e.is_retryable())) {
                    Some(i) => Err(rs.swap_remove(i).unwrap_err()),
                    None => Ok(rs),
                }
            })
        })
        .await;
        for (node, listed) in batch.into_iter().zip(listed?) {
            scan_listing(inner, id, epoch, sc, w, node, listed, root, &mut queue, &mut deferred)?;
            root = false;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn scan_listing(
    inner: &Arc<Inner>,
    id: JobId,
    epoch: u64,
    sc: &ScanCtx,
    w: &mut Walk,
    node: Node,
    listed: Result<Vec<wherry_core::Entry>>,
    root: bool,
    queue: &mut VecDeque<Node>,
    deferred: &mut VecDeque<Node>,
) -> Result<()> {
    let mut entries = match listed {
        Ok(v) => v,
        Err(e) if root || e.needs_new_connection() || matches!(e, Error::Cancelled) => return Err(e),
        Err(e) => {
            w.errors += 1;
            inner.log(LogLevel::Error, &w.source, format!("Could not list {}: {e}", node.remote));
            return Ok(());
        }
    };
    w.dirs += 1;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let mut files = Vec::new();
    for e in entries {
        if !safe_name(&e.name) {
            continue;
        }
        let remote = path::join(&node.remote, &e.name);
        let local = node.local.join(&e.name);
        match e.kind {
            EntryKind::Dir if e.is_link => {
                if node.links >= MAX_LINK_DEPTH {
                    inner.log(
                        LogLevel::Status,
                        &w.source,
                        format!("Skipping {remote}: too many nested symbolic links"),
                    );
                    continue;
                }
                let real = match &e.link_target {
                    Some(t) if !t.is_empty() => path::join(&node.real, t),
                    _ => path::join(&node.real, &e.name),
                };
                deferred.push_back(Node { remote, real, local, links: node.links + 1 });
            }
            EntryKind::Dir => {
                let real = path::join(&node.real, &e.name);
                queue.push_back(Node { remote, real, local, links: node.links });
            }
            EntryKind::File => {
                if !sc.known.contains(&remote) {
                    files.push(Child { remote, local, size: e.size, modified: e.modified });
                }
            }
            EntryKind::Other => {
                inner.log(LogLevel::Status, &w.source, format!("Skipping {remote}: not a regular file or directory"));
            }
        }
    }
    w.files += files.len() as u64;
    add_children(inner, id, epoch, files)
}

#[derive(Default)]
struct Batch {
    dir: Option<String>,
    files: Vec<Child>,
    notes: Vec<(bool, String)>,
}

async fn upload_tree(
    inner: &Arc<Inner>,
    id: JobId,
    epoch: u64,
    sc: &ScanCtx,
    conn: &mut Option<Conn>,
    w: &mut Walk,
) -> Result<()> {
    let (tx, mut rx) = mpsc::channel::<Batch>(8);
    let root = sc.local.clone();
    let remote_root = sc.remote.clone();
    let walker = tokio::task::spawn_blocking(move || walk_local(&root, &remote_root, &tx));
    let mut first = true;
    while let Some(batch) = rx.recv().await {
        for (is_err, text) in batch.notes {
            if is_err {
                w.errors += 1;
                inner.log(LogLevel::Error, &w.source, text);
            } else {
                inner.log(LogLevel::Status, &w.source, text);
            }
        }
        let Some(dir) = batch.dir else { continue };
        let made = {
            let d = dir.clone();
            let i = inner.clone();
            remote_op(inner, id, epoch, sc, conn, w, move |c| {
                let d = d.clone();
                let i = i.clone();
                Box::pin(async move { pool::ensure_dir(&i, c, &d).await })
            })
            .await
        };
        match made {
            Ok(()) => {}
            Err(e) if first || e.needs_new_connection() || matches!(e, Error::Cancelled) => return Err(e),
            Err(e) => {
                w.errors += 1;
                inner.log(LogLevel::Error, &w.source, format!("Could not create directory {dir}: {e}"));
                continue;
            }
        }
        first = false;
        w.dirs += 1;
        let files: Vec<Child> = batch.files.into_iter().filter(|c| !sc.known.contains(&c.remote)).collect();
        w.files += files.len() as u64;
        add_children(inner, id, epoch, files)?;
    }
    walker.await.map_err(|e| Error::Other(e.to_string()))?
}

fn walk_local(root: &Path, remote_root: &str, tx: &mpsc::Sender<Batch>) -> Result<()> {
    let meta = std::fs::metadata(root).map_err(|e| io_err(e, root))?;
    if !meta.is_dir() {
        return Err(Error::Other(format!("{} is not a directory", root.display())));
    }
    let real_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut queue = VecDeque::new();
    let mut deferred = VecDeque::new();
    queue.push_back((root.to_path_buf(), real_root, remote_root.to_string(), 0u32));
    let mut visited = HashSet::new();
    let mut first = true;
    while let Some((dir, real, remote, links)) = queue.pop_front().or_else(|| deferred.pop_front()) {
        let mut b = Batch::default();
        if !visited.insert(real.clone()) {
            b.notes.push((
                false,
                format!("Skipping {}: the directory it links to is already part of this transfer", dir.display()),
            ));
            if tx.blocking_send(b).is_err() {
                return Ok(());
            }
            continue;
        }
        let rd = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(e) => {
                if first {
                    return Err(io_err(e, &dir));
                }
                b.notes.push((true, format!("Could not read {}: {e}", dir.display())));
                if tx.blocking_send(b).is_err() {
                    return Ok(());
                }
                continue;
            }
        };
        first = false;
        b.dir = Some(remote.clone());
        let mut items = Vec::new();
        for item in rd {
            match item {
                Ok(i) => items.push(i),
                Err(e) => b.notes.push((true, format!("Could not read an entry of {}: {e}", dir.display()))),
            }
        }
        items.sort_by_key(|i| i.file_name());
        for item in items {
            let name_os = item.file_name();
            let name = name_os.to_string_lossy().into_owned();
            let p = item.path();
            let r = path::join(&remote, &name);
            let ft = match item.file_type() {
                Ok(t) => t,
                Err(e) => {
                    b.notes.push((true, format!("Could not read {}: {e}", p.display())));
                    continue;
                }
            };
            if ft.is_symlink() {
                match std::fs::metadata(&p) {
                    Ok(m) if m.is_dir() => {
                        if links >= MAX_LINK_DEPTH {
                            b.notes.push((false, format!("Skipping {}: too many nested symbolic links", p.display())));
                        } else {
                            let realp = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                            deferred.push_back((p, realp, r, links + 1));
                        }
                    }
                    Ok(m) if m.is_file() => {
                        b.files.push(Child { remote: r, local: p, size: m.len(), modified: mtime_secs(&m) })
                    }
                    Ok(_) => {
                        b.notes.push((false, format!("Skipping {}: not a regular file or directory", p.display())))
                    }
                    Err(_) => b.notes.push((false, format!("Skipping broken symbolic link {}", p.display()))),
                }
            } else if ft.is_dir() {
                queue.push_back((p, real.join(&name_os), r, links));
            } else if ft.is_file() {
                match item.metadata() {
                    Ok(m) => b.files.push(Child { remote: r, local: p, size: m.len(), modified: mtime_secs(&m) }),
                    Err(e) => b.notes.push((true, format!("Could not read {}: {e}", p.display()))),
                }
            } else {
                b.notes.push((false, format!("Skipping {}: not a regular file or directory", p.display())));
            }
        }
        if tx.blocking_send(b).is_err() {
            return Ok(());
        }
    }
    Ok(())
}
