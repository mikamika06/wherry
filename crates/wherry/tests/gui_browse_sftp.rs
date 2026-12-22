use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;
use wherry_app::browse::{BrowseEvent, BrowseOp, Browser, OpOutput};
use wherry_app::connect::ProtocolConnector;
use wherry_app::prompt::{GuiPrompter, PromptRequest};
use wherry_core::{AuthKind, ConnectCtx, Log, Protocol, Site, TrustDecision, TrustStore};
use wherry_testkit::asyncssh::{AsyncSshServer, PasswordMode};

struct Answers {
    password: String,
    host_keys: AtomicUsize,
    secrets: AtomicUsize,
}

struct Rig {
    browser: Browser,
    events: mpsc::UnboundedReceiver<BrowseEvent>,
    answers: Arc<Answers>,
}

fn rig(password: &str) -> Rig {
    let answers = Arc::new(Answers {
        password: password.to_string(),
        host_keys: AtomicUsize::new(0),
        secrets: AtomicUsize::new(0),
    });
    let (ptx, mut prx) = mpsc::unbounded_channel::<PromptRequest>();
    let a = answers.clone();
    tokio::spawn(async move {
        while let Some(req) = prx.recv().await {
            match req {
                PromptRequest::HostKey { reply, .. } => {
                    a.host_keys.fetch_add(1, Ordering::SeqCst);
                    let _ = reply.send(TrustDecision::AcceptOnce);
                }
                PromptRequest::Certificate { reply, .. } => {
                    let _ = reply.send(TrustDecision::Reject);
                }
                PromptRequest::Secret { reply, .. } => {
                    a.secrets.fetch_add(1, Ordering::SeqCst);
                    let _ = reply.send(Some(a.password.clone()));
                }
            }
        }
    });
    let trust = Arc::new(TrustStore::in_memory());
    let prompter = Arc::new(GuiPrompter::new(Arc::new(move |r| drop(ptx.send(r))), trust.clone()));
    let ctx = ConnectCtx::new(prompter, trust, Log::new(1000));
    let (etx, events) = mpsc::unbounded_channel();
    let browser = Browser::spawn(
        &tokio::runtime::Handle::current(),
        Arc::new(ProtocolConnector),
        ctx,
        Arc::new(move |e| drop(etx.send(e))),
    );
    Rig { browser, events, answers }
}

fn site(server: &AsyncSshServer) -> Site {
    Site {
        name: "Test SFTP".into(),
        protocol: Protocol::Sftp,
        host: "127.0.0.1".into(),
        port: server.port,
        user: server.user.clone(),
        auth: AuthKind::Ask,
        ..Site::default()
    }
}

async fn next(events: &mut mpsc::UnboundedReceiver<BrowseEvent>) -> BrowseEvent {
    tokio::time::timeout(Duration::from_secs(60), events.recv())
        .await
        .expect("no browse event within 60 s")
        .expect("browser stopped")
}

async fn run(r: &mut Rig, op: BrowseOp) -> OpOutput {
    r.browser.op(1, op.clone());
    match next(&mut r.events).await {
        BrowseEvent::Done { session: 1, op: got, result } => {
            assert_eq!(got, op);
            result.unwrap_or_else(|e| panic!("{} failed: {}", op.describe(), e.message))
        }
        other => panic!("unexpected event for {}: {other:?}", op.describe()),
    }
}

async fn names(r: &mut Rig, dir: &str) -> BTreeSet<String> {
    match run(r, BrowseOp::List(dir.into())).await {
        OpOutput::Listed(entries) => entries.into_iter().map(|e| e.name).collect(),
        OpOutput::Done => panic!("listing returned no entries"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browse_real_sftp_with_gui_prompts() {
    let server = AsyncSshServer::start(PasswordMode::Password);
    std::fs::write(server.root.join("a.txt"), vec![7u8; 1000]).unwrap();
    std::fs::create_dir_all(server.root.join("sub/inner")).unwrap();
    std::fs::write(server.root.join("sub/inner/x.bin"), vec![1u8; 4096]).unwrap();
    let mut r = rig(&server.password);
    r.browser.connect(1, site(&server));
    let caps = match next(&mut r.events).await {
        BrowseEvent::Connected { session: 1, home, caps } => {
            assert_eq!(home, "/");
            caps
        }
        other => panic!("expected Connected, got {other:?}\n{}", server.log()),
    };
    assert_eq!(r.answers.host_keys.load(Ordering::SeqCst), 1);
    assert_eq!(r.answers.secrets.load(Ordering::SeqCst), 1);
    assert_eq!(names(&mut r, "/").await, BTreeSet::from(["a.txt".to_string(), "sub".to_string()]));

    run(&mut r, BrowseOp::Mkdir("/newdir".into())).await;
    assert!(server.root.join("newdir").is_dir());
    run(&mut r, BrowseOp::Rename { from: "/a.txt".into(), to: "/newdir/b.txt".into() }).await;
    assert_eq!(std::fs::read(server.root.join("newdir/b.txt")).unwrap().len(), 1000);
    assert!(!server.root.join("a.txt").exists());
    assert!(caps.chmod, "the SFTP backend should offer chmod");
    run(&mut r, BrowseOp::Chmod { paths: vec!["/newdir/b.txt".into()], mode: 0o640 }).await;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(server.root.join("newdir/b.txt")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
    }
    run(&mut r, BrowseOp::Delete(vec![("/sub".into(), true)])).await;
    assert!(!server.root.join("sub").exists());
    assert_eq!(names(&mut r, "/").await, BTreeSet::from(["newdir".to_string()]));
    assert_eq!(names(&mut r, "/newdir").await, BTreeSet::from(["b.txt".to_string()]));

    r.browser.op(1, BrowseOp::List("/missing".into()));
    match next(&mut r.events).await {
        BrowseEvent::Done { result: Err(e), .. } => assert!(!e.cancelled, "{}", e.message),
        other => panic!("listing a missing folder should fail, got {other:?}"),
    }

    r.browser.disconnect(1);
    match next(&mut r.events).await {
        BrowseEvent::Disconnected { session: 1 } => {}
        other => panic!("expected Disconnected, got {other:?}"),
    }
    assert_eq!(r.answers.host_keys.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_password_is_reported_as_an_auth_failure() {
    let server = AsyncSshServer::start(PasswordMode::Password);
    let mut r = rig("not the password");
    r.browser.connect(1, site(&server));
    match next(&mut r.events).await {
        BrowseEvent::ConnectFailed { session: 1, auth, cancelled, message } => {
            assert!(auth, "expected an authentication failure, got: {message}");
            assert!(!cancelled);
        }
        other => panic!("expected ConnectFailed, got {other:?}"),
    }
    assert!(r.answers.secrets.load(Ordering::SeqCst) >= 1);
}
