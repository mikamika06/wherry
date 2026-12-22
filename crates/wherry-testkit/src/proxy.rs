use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

pub struct FaultProxy {
    pub port: u16,
    cut_tx: watch::Sender<u64>,
    bytes: Arc<AtomicU64>,
    cut_after: Arc<AtomicU64>,
    refuse_until: Arc<AtomicU64>,
    hold_tx: watch::Sender<u64>,
    held: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl FaultProxy {
    pub async fn start(target: SocketAddr) -> FaultProxy {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (cut_tx, cut_rx) = watch::channel(0u64);
        let bytes = Arc::new(AtomicU64::new(0));
        let cut_after = Arc::new(AtomicU64::new(u64::MAX));
        let refuse_until = Arc::new(AtomicU64::new(0));
        let (hold_tx, hold_rx) = watch::channel(u64::MAX);
        let held = Arc::new(AtomicBool::new(false));
        let (b2, ca2, tx2, ru2) = (bytes.clone(), cut_after.clone(), cut_tx.clone(), refuse_until.clone());
        let hold = Hold { rx: hold_rx, held: held.clone() };
        let task = tokio::spawn(async move {
            loop {
                let Ok((inbound, _)) = listener.accept().await else { break };
                if now_ms() < ru2.load(Ordering::SeqCst) {
                    drop(inbound);
                    continue;
                }
                let Ok(outbound) = TcpStream::connect(target).await else { continue };
                let rx = cut_rx.clone();
                tokio::spawn(pipe(inbound, outbound, rx, b2.clone(), ca2.clone(), tx2.clone(), hold.clone()));
            }
        });
        FaultProxy { port, cut_tx, bytes, cut_after, refuse_until, hold_tx, held, task }
    }

    pub fn hold_at(&self, total_bytes: u64) {
        self.held.store(false, Ordering::SeqCst);
        self.hold_tx.send_replace(total_bytes);
    }

    pub fn release(&self) {
        self.hold_at(u64::MAX);
    }

    pub fn held(&self) -> bool {
        self.held.load(Ordering::SeqCst) && self.bytes() >= *self.hold_tx.borrow()
    }

    pub fn outage(&self, duration: Duration) {
        self.refuse_until.store(now_ms() + duration.as_millis() as u64, Ordering::SeqCst);
        self.cut_all();
    }

    pub fn cut_all(&self) {
        self.cut_tx.send_modify(|v| *v += 1);
    }

    pub fn cut_after_bytes(&self, n: u64) {
        self.cut_after.store(self.bytes.load(Ordering::SeqCst) + n, Ordering::SeqCst);
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::SeqCst)
    }
}

impl Drop for FaultProxy {
    fn drop(&mut self) {
        self.task.abort();
        self.cut_all();
    }
}

#[derive(Clone)]
struct Hold {
    rx: watch::Receiver<u64>,
    held: Arc<AtomicBool>,
}

impl Hold {
    async fn wait(&mut self, total: u64) {
        loop {
            if total < *self.rx.borrow_and_update() {
                return;
            }
            self.held.store(true, Ordering::SeqCst);
            if self.rx.changed().await.is_err() {
                return;
            }
        }
    }
}

async fn pipe(
    a: TcpStream,
    b: TcpStream,
    mut cut: watch::Receiver<u64>,
    bytes: Arc<AtomicU64>,
    cut_after: Arc<AtomicU64>,
    cut_tx: watch::Sender<u64>,
    hold: Hold,
) {
    let start = *cut.borrow();
    let (mut ar, mut aw) = a.into_split();
    let (mut br, mut bw) = b.into_split();
    let (b1, c1, t1) = (bytes.clone(), cut_after.clone(), cut_tx.clone());
    let (mut h1, mut h2) = (hold.clone(), hold);
    let up = async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = match ar.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if bw.write_all(&buf[..n]).await.is_err() {
                break;
            }
            let total = b1.fetch_add(n as u64, Ordering::SeqCst) + n as u64;
            if total >= c1.load(Ordering::SeqCst) {
                c1.store(u64::MAX, Ordering::SeqCst);
                t1.send_modify(|v| *v += 1);
                break;
            }
            h1.wait(total).await;
        }
    };
    let down = async move {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = match br.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if aw.write_all(&buf[..n]).await.is_err() {
                break;
            }
            let total = bytes.fetch_add(n as u64, Ordering::SeqCst) + n as u64;
            if total >= cut_after.load(Ordering::SeqCst) {
                cut_after.store(u64::MAX, Ordering::SeqCst);
                cut_tx.send_modify(|v| *v += 1);
                break;
            }
            h2.wait(total).await;
        }
    };
    let cutter = async move {
        loop {
            if cut.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
            if *cut.borrow() != start {
                break;
            }
        }
    };
    tokio::select! {
        _ = async { tokio::join!(up, down) } => {}
        _ = cutter => {}
    }
}
