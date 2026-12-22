mod control;
mod errors;
mod feat;
mod listing;
mod reply;
mod secure;
mod stream;
mod time;

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use wherry_core::{
    AuthKind, Backend, Caps, Checksum, ConnectCtx, Entry, EntryKind, Error, FtpMode, HashKind, Log, ProgressFn,
    Protocol, Result, Site, path, tls,
};

use crate::control::Control;
use crate::errors::{arg, reply_error};
use crate::feat::Features;
use crate::listing::{Listed, parse_list_line, parse_mlsx};
use crate::reply::{Reply, decode};
use crate::secure::TlsSetup;
use crate::stream::Stream;

const BUF: usize = 256 * 1024;
const MAX_LISTING: usize = 512 * 1024 * 1024;

pub async fn connect(site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>> {
    if !site.protocol.is_ftp() {
        return Err(Error::Unsupported(format!("{} is not FTP", site.protocol.label())));
    }
    let host = site.host.trim().to_string();
    if host.is_empty() {
        return Err(Error::Other("missing host name".into()));
    }
    let port = site.effective_port();
    let setup = TlsSetup::new(ctx, &host, port)?;
    let mut accepted = 0;
    loop {
        match open(site, ctx, &host, port, setup.for_new_session()).await {
            Ok(b) => return Ok(Box::new(b)),
            Err(Open::Fail(e)) => return Err(e),
            Err(Open::Tls(e)) => {
                if accepted < 2 && tls::ask_about_rejected_cert(ctx, &setup.verifier).await? {
                    accepted += 1;
                    ctx.log.status(&ctx.source, "Certificate accepted, connecting again");
                    continue;
                }
                return Err(Error::Connection(format!("TLS handshake with {host}:{port} failed: {e}")));
            }
        }
    }
}

enum Open {
    Tls(io::Error),
    Fail(Error),
}

impl From<Error> for Open {
    fn from(e: Error) -> Self {
        Open::Fail(e)
    }
}

async fn connect_tcp(host: &str, port: u16, to: Duration) -> Result<TcpStream> {
    match timeout(to, TcpStream::connect((host, port))).await {
        Err(_) => Err(Error::Timeout(format!("connecting to {host}:{port}"))),
        Ok(Err(e)) => Err(Error::Connection(format!("connecting to {host}:{port}: {e}"))),
        Ok(Ok(s)) => {
            let _ = s.set_nodelay(true);
            Ok(s)
        }
    }
}

async fn tls_upgrade(setup: &TlsSetup, tcp: TcpStream, ctx: &ConnectCtx) -> std::result::Result<Stream, Open> {
    ctx.log.status(&ctx.source, "Initializing TLS...");
    match timeout(ctx.timeout, setup.handshake(tcp)).await {
        Err(_) => Err(Open::Fail(Error::Timeout("TLS handshake".into()))),
        Ok(Err(e)) => Err(Open::Tls(e)),
        Ok(Ok(s)) => {
            ctx.log.status(&ctx.source, format!("TLS connection established ({})", secure::describe(&s)));
            Ok(Stream::Tls(Box::new(s)))
        }
    }
}

async fn welcome(ctrl: &mut Control) -> Result<()> {
    loop {
        let r = ctrl.reply().await?;
        match r.code {
            220 => return Ok(()),
            120 => continue,
            _ => return Err(reply_error(&r, "welcome message")),
        }
    }
}

async fn credentials(site: &Site, ctx: &ConnectCtx, host: &str) -> Result<(String, String)> {
    if site.auth == AuthKind::Anonymous || site.user.is_empty() {
        return Ok(("anonymous".into(), "anonymous@".into()));
    }
    let user = site.user.clone();
    let pass = match (site.auth, site.secret_str()) {
        (_, Some(s)) => s.to_string(),
        (AuthKind::Ask, None) => ctx
            .prompter
            .secret(&site.display_name(), &format!("Password for {user}@{host}"))
            .await
            .ok_or(Error::Cancelled)?,
        (_, None) => String::new(),
    };
    if user.contains(['\r', '\n']) || pass.contains(['\r', '\n']) {
        return Err(Error::Auth("line breaks are not allowed in the user name or password".into()));
    }
    Ok((user, pass))
}

fn login_error(r: &Reply) -> Error {
    let msg = format!("login failed: {} {}", r.code, r.message());
    match r.code {
        421 => Error::Connection(msg),
        400..=499 => Error::Protocol(msg),
        _ => Error::Auth(msg),
    }
}

async fn login(ctrl: &mut Control, site: &Site, ctx: &ConnectCtx, host: &str) -> Result<()> {
    let (user, pass) = credentials(site, ctx, host).await?;
    let r = ctrl.cmd(&format!("USER {user}")).await?;
    let r = match r.code {
        230 => return Ok(()),
        331 => ctrl.cmd(&format!("PASS {pass}")).await?,
        332 => return Err(Error::Unsupported("the server requires an account (ACCT) to log in".into())),
        _ => return Err(login_error(&r)),
    };
    match r.code {
        230 | 202 => Ok(()),
        332 => Err(Error::Unsupported("the server requires an account (ACCT) to log in".into())),
        _ => Err(login_error(&r)),
    }
}

fn parse_pwd(r: &Reply) -> Option<String> {
    let text = r.first_text();
    let start = text.find('"')? + 1;
    let mut out = String::new();
    let mut chars = text[start..].chars().peekable();
    loop {
        match chars.next()? {
            '"' if chars.peek() == Some(&'"') => {
                chars.next();
                out.push('"');
            }
            '"' => break,
            c => out.push(c),
        }
    }
    out.starts_with('/').then(|| path::normalize(&out))
}

async fn open(
    site: &Site,
    ctx: &ConnectCtx,
    host: &str,
    port: u16,
    setup: TlsSetup,
) -> std::result::Result<FtpBackend, Open> {
    let log = ctx.log.clone();
    let src = ctx.source.clone();
    let to = ctx.timeout;
    let protocol = site.protocol;
    log.status(&src, format!("Connecting to {host}:{port}..."));
    let tcp = connect_tcp(host, port, to).await?;
    let peer = tcp.peer_addr().map_err(|e| Error::Connection(e.to_string()))?;
    let local = tcp.local_addr().map_err(|e| Error::Connection(e.to_string()))?;
    log.status(&src, format!("Connection established with {peer}, waiting for welcome message..."));
    let stream = if protocol == Protocol::Ftps { tls_upgrade(&setup, tcp, ctx).await? } else { Stream::Plain(tcp) };
    let mut ctrl = Control::new(stream, log.clone(), src.clone(), to);
    welcome(&mut ctrl).await?;
    if protocol != Protocol::Ftps {
        let r = ctrl.cmd("AUTH TLS").await?;
        if r.code == 234 {
            let tcp = ctrl.into_stream()?.into_tcp().ok_or_else(|| Error::Protocol("already using TLS".into()))?;
            ctrl = Control::new(tls_upgrade(&setup, tcp, ctx).await?, log.clone(), src.clone(), to);
        } else if protocol == Protocol::Ftpes {
            return Err(Error::Unsupported(format!(
                "the server does not support explicit FTP over TLS (AUTH TLS: {} {})",
                r.code,
                r.message()
            ))
            .into());
        } else if r.code == 421 {
            return Err(reply_error(&r, "AUTH TLS").into());
        } else {
            log.status(
                &src,
                "Warning: insecure server, it does not support FTP over TLS. Continuing without encryption.",
            );
        }
    }
    let secure = ctrl.stream().is_tls();
    login(&mut ctrl, site, ctx, host).await?;
    log.status(&src, "Logged in");
    let r = ctrl.cmd("FEAT").await?;
    let feat = if r.code == 211 { Features::parse(&r) } else { Features::default() };
    if feat.utf8 {
        ctrl.cmd("OPTS UTF8 ON").await?;
    }
    if let Some(opts) = feat.mlst_opts() {
        ctrl.cmd(&opts).await?;
    }
    let mut data_tls = None;
    if secure {
        ctrl.cmd("PBSZ 0").await?;
        let r = ctrl.cmd("PROT P").await?;
        if r.is_success() {
            data_tls = Some(setup.clone());
        } else if protocol == Protocol::Ftp {
            log.status(&src, "Warning: the server refused PROT P, data connections are not encrypted");
        } else {
            return Err(Error::Unsupported(format!(
                "the server refused to protect data connections (PROT P: {} {})",
                r.code,
                r.message()
            ))
            .into());
        }
    }
    let r = ctrl.cmd("TYPE I").await?;
    if !r.is_success() {
        return Err(reply_error(&r, "TYPE I").into());
    }
    let r = ctrl.cmd("PWD").await?;
    let home = if r.code == 257 { parse_pwd(&r).unwrap_or_else(|| "/".into()) } else { "/".into() };
    let hash_current = feat.hash_current.clone();
    Ok(FtpBackend {
        protocol,
        ctrl,
        data_tls,
        mode: site.ftp_mode,
        feat,
        home,
        epsv_failed: false,
        appe_failed: false,
        mlsd_failed: false,
        hash_current,
        peer,
        local,
        timeout: to,
        log,
        source: src,
        broken: false,
        in_flight: false,
    })
}

pub struct FtpBackend {
    protocol: Protocol,
    ctrl: Control,
    data_tls: Option<TlsSetup>,
    mode: FtpMode,
    feat: Features,
    home: String,
    epsv_failed: bool,
    appe_failed: bool,
    mlsd_failed: bool,
    hash_current: Option<String>,
    peer: SocketAddr,
    local: SocketAddr,
    timeout: Duration,
    log: Log,
    source: String,
    broken: bool,
    in_flight: bool,
}

enum DataPlan {
    Passive(TcpStream),
    Active(TcpListener),
}

enum Started {
    Data(Stream),
    Done(Reply),
    Refused(Reply),
}

#[derive(Clone, Copy)]
enum HashVia {
    Hash(&'static str),
    X(&'static str),
}

struct Pending(Option<JoinHandle<Result<(Stream, bool)>>>);

impl Pending {
    async fn join(mut self) -> Result<(Stream, bool)> {
        let Some(h) = self.0.as_mut() else { return Err(Error::Other("no data connection".into())) };
        match h.await {
            Ok(r) => r,
            Err(e) => Err(Error::Connection(format!("data connection failed: {e}"))),
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            h.abort();
        }
    }
}

fn parse_pasv(text: &str) -> Option<SocketAddr> {
    let b = text.as_bytes();
    for i in 0..b.len() {
        if !b[i].is_ascii_digit() || (i > 0 && b[i - 1].is_ascii_digit()) {
            continue;
        }
        let run: String = text[i..].chars().take_while(|c| c.is_ascii_digit() || *c == ',' || *c == ' ').collect();
        let nums: Vec<u32> = run.split(',').map(str::trim).map_while(|s| s.parse::<u32>().ok()).collect();
        if nums.len() >= 6 && nums[..6].iter().all(|&n| n <= 255) {
            let ip = Ipv4Addr::new(nums[0] as u8, nums[1] as u8, nums[2] as u8, nums[3] as u8);
            return Some(SocketAddr::new(IpAddr::V4(ip), (nums[4] * 256 + nums[5]) as u16));
        }
    }
    None
}

fn parse_epsv(text: &str) -> Option<u16> {
    let inner = match (text.find('('), text.rfind(')')) {
        (Some(a), Some(z)) if z > a => &text[a + 1..z],
        _ => &text[text.find("|||")?..],
    };
    let d = inner.chars().next()?;
    let parts: Vec<&str> = inner.split(d).collect();
    if parts.len() < 5 {
        return None;
    }
    parts[3].trim().parse().ok().filter(|&p| p != 0)
}

async fn accept_data(l: TcpListener, peer: IpAddr, to: Duration) -> Result<TcpStream> {
    let peer = peer.to_canonical();
    let fut = async {
        loop {
            let (s, addr) = l.accept().await?;
            if addr.ip().to_canonical() == peer {
                return Ok::<TcpStream, io::Error>(s);
            }
        }
    };
    match timeout(to, fut).await {
        Err(_) => Err(Error::Timeout("waiting for the server to open the data connection".into())),
        Ok(Err(e)) => Err(Error::Connection(format!("accepting the data connection: {e}"))),
        Ok(Ok(s)) => {
            let _ = s.set_nodelay(true);
            Ok(s)
        }
    }
}

async fn read_chunk(data: &mut Stream, buf: &mut [u8], to: Duration) -> Result<usize> {
    match timeout(to, data.read(buf)).await {
        Err(_) => Err(Error::Timeout("no data from the server".into())),
        Ok(Ok(n)) => Ok(n),
        Ok(Err(e)) if e.kind() == io::ErrorKind::UnexpectedEof && data.is_tls() => Ok(0),
        Ok(Err(e)) => Err(Error::Connection(format!("data connection: {e}"))),
    }
}

async fn write_chunk(data: &mut Stream, buf: &[u8], to: Duration) -> Result<()> {
    match timeout(to, data.write_all(buf)).await {
        Err(_) => Err(Error::Timeout("the server stopped accepting data".into())),
        Ok(Err(e)) => Err(Error::Connection(format!("data connection: {e}"))),
        Ok(Ok(())) => Ok(()),
    }
}

async fn close_data(data: &mut Stream, to: Duration) -> Result<()> {
    match timeout(to, data.shutdown()).await {
        Err(_) => return Err(Error::Timeout("closing the data connection".into())),
        Ok(Err(e)) => return Err(Error::Connection(format!("closing the data connection: {e}"))),
        Ok(Ok(())) => {}
    }
    if data.is_tls() {
        let mut scratch = [0u8; 4096];
        let drain = async {
            while let Ok(n) = data.read(&mut scratch).await {
                if n == 0 {
                    break;
                }
            }
        };
        let _ = timeout(to.min(Duration::from_secs(5)), drain).await;
    }
    Ok(())
}

fn hex_len(kind: HashKind) -> usize {
    match kind {
        HashKind::Sha256 => 64,
        HashKind::Sha1 => 40,
        _ => 32,
    }
}

fn name_of(p: &str) -> String {
    if p == "/" { "/".into() } else { path::file_name(p).to_string() }
}

impl FtpBackend {
    fn enter(&mut self) -> Result<()> {
        if self.in_flight {
            self.broken = true;
        }
        if self.broken {
            return Err(Error::Connection("the FTP connection is no longer usable".into()));
        }
        self.in_flight = true;
        Ok(())
    }

    fn leave<T>(&mut self, r: Result<T>) -> Result<T> {
        self.in_flight = false;
        if let Err(e) = &r
            && e.needs_new_connection()
        {
            self.broken = true;
        }
        r
    }

    async fn simple(&mut self, cmd: String, subject: &str) -> Result<Reply> {
        let r = self.ctrl.cmd(&cmd).await?;
        if r.is_success() { Ok(r) } else { Err(reply_error(&r, subject)) }
    }

    async fn data_connect(&self, addr: SocketAddr) -> Result<TcpStream> {
        connect_tcp(&addr.ip().to_string(), addr.port(), self.timeout).await
    }

    async fn passive(&mut self) -> Result<TcpStream> {
        if !self.epsv_failed {
            let r = self.ctrl.cmd("EPSV").await?;
            if r.code == 229 {
                match parse_epsv(&r.message()) {
                    Some(port) => {
                        let addr = SocketAddr::new(self.peer.ip(), port);
                        match self.data_connect(addr).await {
                            Ok(s) => return Ok(s),
                            Err(e) => {
                                self.log.status(
                                    &self.source,
                                    format!("Data connection after EPSV failed ({e}), trying PASV"),
                                );
                                self.epsv_failed = true;
                            }
                        }
                    }
                    None => self.epsv_failed = true,
                }
            } else if r.code / 100 == 5 {
                self.epsv_failed = true;
            } else {
                return Err(reply_error(&r, "EPSV"));
            }
        }
        let r = self.ctrl.cmd("PASV").await?;
        if r.code != 227 {
            return Err(reply_error(&r, "PASV"));
        }
        let addr = parse_pasv(&r.message())
            .ok_or_else(|| Error::Protocol(format!("cannot read the address in the PASV reply: {}", r.message())))?;
        let ip = if addr.ip() == self.peer.ip() {
            addr.ip()
        } else {
            self.log.status(
                &self.source,
                format!(
                    "Server sent passive reply with address {}, using the server address {} instead",
                    addr.ip(),
                    self.peer.ip()
                ),
            );
            self.peer.ip()
        };
        self.data_connect(SocketAddr::new(ip, addr.port())).await
    }

    async fn active(&mut self) -> Result<TcpListener> {
        let ip = self.local.ip();
        let l = TcpListener::bind(SocketAddr::new(ip, 0))
            .await
            .map_err(|e| Error::Connection(format!("cannot listen for the data connection on {ip}: {e}")))?;
        let port = l.local_addr().map_err(|e| Error::Connection(e.to_string()))?.port();
        let r = match ip {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                let r = self
                    .ctrl
                    .cmd(&format!("PORT {},{},{},{},{},{}", o[0], o[1], o[2], o[3], port >> 8, port & 0xff))
                    .await?;
                if matches!(r.code, 500 | 502 | 504) {
                    self.ctrl.cmd(&format!("EPRT |1|{ip}|{port}|")).await?
                } else {
                    r
                }
            }
            IpAddr::V6(_) => self.ctrl.cmd(&format!("EPRT |2|{ip}|{port}|")).await?,
        };
        if !r.is_success() {
            return Err(reply_error(&r, "PORT"));
        }
        Ok(l)
    }

    async fn start(&mut self, cmd: &str, rest: Option<u64>) -> Result<Started> {
        let plan = match self.mode {
            FtpMode::Passive => DataPlan::Passive(self.passive().await?),
            FtpMode::Active => DataPlan::Active(self.active().await?),
        };
        let tls = self.data_tls.clone();
        let to = self.timeout;
        let peer = self.peer.ip();
        let pending = Pending(Some(tokio::spawn(async move {
            let tcp = match plan {
                DataPlan::Passive(s) => s,
                DataPlan::Active(l) => accept_data(l, peer, to).await?,
            };
            match tls {
                None => Ok((Stream::Plain(tcp), false)),
                Some(t) => match timeout(to, t.handshake(tcp)).await {
                    Err(_) => Err(Error::Timeout("TLS handshake on the data connection".into())),
                    Ok(Err(e)) => Err(Error::Connection(format!("TLS handshake on the data connection failed: {e}"))),
                    Ok(Ok(s)) => {
                        let resumed = secure::resumed(&s);
                        Ok((Stream::Tls(Box::new(s)), resumed))
                    }
                },
            }
        })));
        if let Some(off) = rest {
            let r = self.ctrl.cmd(&format!("REST {off}")).await?;
            if r.code != 350 {
                return Ok(Started::Refused(r));
            }
        }
        let r = self.ctrl.cmd(cmd).await?;
        if !r.is_preliminary() {
            return Ok(if r.is_success() { Started::Done(r) } else { Started::Refused(r) });
        }
        let (stream, resumed) = pending.join().await?;
        if self.data_tls.is_some() && !resumed {
            self.log
                .status(&self.source, "The data connection did not resume the TLS session of the control connection");
        }
        Ok(Started::Data(stream))
    }

    async fn finish(&mut self, subject: &str) -> Result<()> {
        let r = self.ctrl.reply().await?;
        if r.is_success() { Ok(()) } else { Err(reply_error(&r, subject)) }
    }

    async fn recover(&mut self) {
        let limit = self.timeout.min(Duration::from_secs(10));
        if self.ctrl.reply_within(limit).await.is_err() {
            self.broken = true;
        }
    }

    async fn read_listing(&mut self, cmd: &str) -> Result<Vec<String>> {
        let mut data = match self.start(cmd, None).await? {
            Started::Data(d) => d,
            Started::Done(_) => return Ok(Vec::new()),
            Started::Refused(r) => {
                if matches!(r.code, 450 | 550) && r.message().to_ascii_lowercase().contains("no files") {
                    return Ok(Vec::new());
                }
                return Err(reply_error(&r, cmd));
            }
        };
        let mut raw = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        let outcome: Result<()> = loop {
            match read_chunk(&mut data, &mut buf, self.timeout).await {
                Ok(0) => break Ok(()),
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if raw.len() > MAX_LISTING {
                        break Err(Error::Other("the directory listing is too large".into()));
                    }
                }
                Err(e) => break Err(e),
            }
        };
        drop(data);
        if let Err(e) = outcome {
            self.recover().await;
            return Err(e);
        }
        self.finish(cmd).await?;
        Ok(raw
            .split(|&b| b == b'\n')
            .map(|l| decode(l.strip_suffix(b"\r").unwrap_or(l)))
            .filter(|l| !l.trim().is_empty())
            .collect())
    }

    async fn cwd(&mut self, p: &str) -> Result<()> {
        self.simple(format!("CWD {p}"), p).await.map(|_| ())
    }

    async fn list_raw(&mut self, p: &str) -> Result<Vec<Listed>> {
        self.cwd(p).await?;
        let mut mlsd = self.feat.mlst && !self.mlsd_failed;
        let lines = match self.read_listing(if mlsd { "MLSD" } else { "LIST" }).await {
            Err(Error::Unsupported(_)) if mlsd => {
                self.mlsd_failed = true;
                mlsd = false;
                self.read_listing("LIST").await?
            }
            other => other?,
        };
        let now = time::now();
        Ok(lines.iter().filter_map(|l| if mlsd { parse_mlsx(l) } else { parse_list_line(l, now) }).collect())
    }

    async fn resolve(&mut self, full: &str, l: &mut Listed) -> Result<()> {
        if !l.resolve {
            return Ok(());
        }
        let r = self.ctrl.cmd(&format!("CWD {full}")).await?;
        if r.is_success() {
            l.entry.kind = EntryKind::Dir;
            l.entry.size = 0;
        } else {
            l.entry.kind = EntryKind::File;
            if self.feat.size {
                let r = self.ctrl.cmd(&format!("SIZE {full}")).await?;
                if r.code == 213
                    && let Ok(n) = r.first_text().trim().parse()
                {
                    l.entry.size = n;
                }
            }
        }
        l.resolve = false;
        Ok(())
    }

    async fn list_inner(&mut self, p: &str) -> Result<Vec<Entry>> {
        let mut items = self.list_raw(p).await?;
        for l in items.iter_mut() {
            let full = path::join(p, &l.entry.name);
            self.resolve(&full, l).await?;
        }
        Ok(items.into_iter().map(|l| l.entry).collect())
    }

    async fn stat_inner(&mut self, p: &str) -> Result<Entry> {
        if self.feat.mlst {
            let r = self.ctrl.cmd(&format!("MLST {p}")).await?;
            if r.code == 250 {
                if let Some(mut l) = r.inner_lines().iter().find_map(|l| parse_mlsx(l)) {
                    l.entry.name = name_of(p);
                    self.resolve(p, &mut l).await?;
                    return Ok(l.entry);
                }
            } else if !matches!(r.code, 500 | 502 | 504) {
                return Err(reply_error(&r, p));
            }
        }
        if p == "/" {
            return Ok(Entry::new("/", EntryKind::Dir, 0));
        }
        let parent = path::parent(p).unwrap_or_else(|| "/".into());
        let name = name_of(p);
        let mut items = self.list_raw(&parent).await?;
        let i = items.iter().position(|l| l.entry.name == name).ok_or_else(|| Error::NotFound(p.to_string()))?;
        let mut l = items.swap_remove(i);
        self.resolve(p, &mut l).await?;
        Ok(l.entry)
    }

    async fn remote_size(&mut self, p: &str) -> Result<u64> {
        if self.feat.size {
            let r = self.ctrl.cmd(&format!("SIZE {p}")).await?;
            if r.code == 213 {
                if let Ok(n) = r.first_text().trim().parse() {
                    return Ok(n);
                }
            } else if r.code / 100 == 5 && !matches!(r.code, 500 | 502 | 504) {
                return Err(reply_error(&r, p));
            }
        }
        Ok(self.stat_inner(p).await?.size)
    }

    async fn download_inner(
        &mut self,
        p: &str,
        offset: u64,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let rest = (offset > 0).then_some(offset);
        let mut data = match self.start(&format!("RETR {p}"), rest).await? {
            Started::Data(d) => d,
            Started::Done(r) => {
                return Err(Error::Protocol(format!(
                    "{p}: no data connection was opened ({} {})",
                    r.code,
                    r.message()
                )));
            }
            Started::Refused(r) => return Err(reply_error(&r, p)),
        };
        let mut buf = vec![0u8; BUF];
        let mut total = 0u64;
        let outcome: Result<()> = loop {
            let n = match read_chunk(&mut data, &mut buf, self.timeout).await {
                Ok(0) => break Ok(()),
                Ok(n) => n,
                Err(e) => break Err(e),
            };
            if let Err(e) = sink.write_all(&buf[..n]).await {
                break Err(Error::Io(e));
            }
            total += n as u64;
            progress(n as u64);
        };
        drop(data);
        if let Err(e) = outcome {
            self.recover().await;
            return Err(e);
        }
        self.finish(p).await?;
        sink.flush().await?;
        Ok(total)
    }

    async fn upload_inner(
        &mut self,
        p: &str,
        offset: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let started = if offset == 0 {
            self.start(&format!("STOR {p}"), None).await?
        } else {
            let remote = self.remote_size(p).await?;
            if remote != offset {
                return Err(Error::Other(format!(
                    "cannot resume the upload of {p}: the server has {remote} bytes, expected {offset}"
                )));
            }
            let mut started = None;
            if !self.appe_failed {
                match self.start(&format!("APPE {p}"), None).await? {
                    Started::Refused(r) if matches!(r.code, 500 | 502 | 504) => self.appe_failed = true,
                    s => started = Some(s),
                }
            }
            match started {
                Some(s) => s,
                None => self.start(&format!("STOR {p}"), Some(offset)).await?,
            }
        };
        let mut data = match started {
            Started::Data(d) => d,
            Started::Done(r) => {
                return Err(Error::Protocol(format!(
                    "{p}: no data connection was opened ({} {})",
                    r.code,
                    r.message()
                )));
            }
            Started::Refused(r) => return Err(reply_error(&r, p)),
        };
        let mut buf = vec![0u8; BUF];
        let mut total = 0u64;
        let outcome: Result<()> = loop {
            let n = match source.read(&mut buf).await {
                Ok(0) => break Ok(()),
                Ok(n) => n,
                Err(e) => break Err(Error::Io(e)),
            };
            if let Err(e) = write_chunk(&mut data, &buf[..n], self.timeout).await {
                break Err(e);
            }
            total += n as u64;
            progress(n as u64);
        };
        let outcome = match outcome {
            Ok(()) => close_data(&mut data, self.timeout).await,
            Err(e) => Err(e),
        };
        drop(data);
        if let Err(e) = outcome {
            self.recover().await;
            return Err(e);
        }
        self.finish(p).await?;
        Ok(total)
    }

    async fn mkdir_inner(&mut self, p: &str) -> Result<()> {
        let r = self.ctrl.cmd(&format!("MKD {p}")).await?;
        if r.is_success() {
            return Ok(());
        }
        let err = reply_error(&r, p);
        if r.code == 550 && !matches!(err, Error::AlreadyExists(_)) && self.stat_inner(p).await.is_ok() {
            return Err(Error::AlreadyExists(format!("{p}: {} {}", r.code, r.message())));
        }
        Err(err)
    }

    async fn rename_inner(&mut self, from: &str, to: &str) -> Result<()> {
        let r = self.ctrl.cmd(&format!("RNFR {from}")).await?;
        if r.code != 350 {
            return Err(reply_error(&r, from));
        }
        self.simple(format!("RNTO {to}"), to).await.map(|_| ())
    }

    fn hash_choice(&self) -> Option<(HashKind, HashVia)> {
        for (kind, name) in [(HashKind::Sha256, "SHA-256"), (HashKind::Sha1, "SHA-1"), (HashKind::Md5, "MD5")] {
            if self.feat.hash.iter().any(|a| a == name) {
                return Some((kind, HashVia::Hash(name)));
            }
        }
        if self.feat.xsha256 {
            Some((HashKind::Sha256, HashVia::X("XSHA256")))
        } else if self.feat.xsha1 {
            Some((HashKind::Sha1, HashVia::X("XSHA1")))
        } else if self.feat.xmd5 {
            Some((HashKind::Md5, HashVia::X("XMD5")))
        } else {
            None
        }
    }

    async fn checksum_inner(&mut self, p: &str) -> Result<Option<Checksum>> {
        let Some((kind, via)) = self.hash_choice() else { return Ok(None) };
        let limit = self.timeout.saturating_mul(15);
        let r = match via {
            HashVia::Hash(name) => {
                if self.hash_current.as_deref() != Some(name) {
                    self.simple(format!("OPTS HASH {name}"), "OPTS HASH").await?;
                    self.hash_current = Some(name.to_string());
                }
                self.ctrl.send(&format!("HASH {p}")).await?;
                self.ctrl.reply_within(limit).await?
            }
            HashVia::X(cmd) => {
                self.ctrl.send(&format!("{cmd} {p}")).await?;
                self.ctrl.reply_within(limit).await?
            }
        };
        if !r.is_success() {
            return Err(reply_error(&r, p));
        }
        let want = hex_len(kind);
        let msg = r.message();
        let hex = msg
            .split_whitespace()
            .find(|t| t.len() == want && t.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| Error::Protocol(format!("cannot read the checksum in the reply: {msg}")))?;
        Ok(Some(Checksum::new(kind, hex)))
    }
}

macro_rules! guarded {
    ($self:ident, $op:expr) => {{
        $self.enter()?;
        let r = $op.await;
        $self.leave(r)
    }};
}

#[async_trait]
impl Backend for FtpBackend {
    fn protocol(&self) -> Protocol {
        self.protocol
    }

    fn caps(&self) -> Caps {
        let resume = self.feat.rest_stream || !self.feat.known;
        Caps {
            chmod: true,
            resume_download: resume,
            resume_upload: resume,
            rename_dirs: true,
            set_mtime: self.feat.mfmt,
            checksum: self.hash_choice().map(|(k, _)| k),
            empty_dirs: true,
        }
    }

    async fn home(&mut self) -> Result<String> {
        Ok(self.home.clone())
    }

    async fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let p = arg(path)?;
        guarded!(self, self.list_inner(&p))
    }

    async fn stat(&mut self, path: &str) -> Result<Entry> {
        let p = arg(path)?;
        guarded!(self, self.stat_inner(&p))
    }

    async fn download(
        &mut self,
        path: &str,
        offset: u64,
        sink: &mut (dyn AsyncWrite + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let p = arg(path)?;
        guarded!(self, self.download_inner(&p, offset, sink, progress))
    }

    async fn upload(
        &mut self,
        path: &str,
        offset: u64,
        _size: u64,
        source: &mut (dyn AsyncRead + Send + Unpin),
        progress: ProgressFn<'_>,
    ) -> Result<u64> {
        let p = arg(path)?;
        guarded!(self, self.upload_inner(&p, offset, source, progress))
    }

    async fn mkdir(&mut self, path: &str) -> Result<()> {
        let p = arg(path)?;
        guarded!(self, self.mkdir_inner(&p))
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let (a, b) = (arg(from)?, arg(to)?);
        guarded!(self, self.rename_inner(&a, &b))
    }

    async fn remove_file(&mut self, path: &str) -> Result<()> {
        let p = arg(path)?;
        guarded!(self, async { self.simple(format!("DELE {p}"), &p).await.map(|_| ()) })
    }

    async fn remove_dir(&mut self, path: &str) -> Result<()> {
        let p = arg(path)?;
        guarded!(self, async { self.simple(format!("RMD {p}"), &p).await.map(|_| ()) })
    }

    async fn chmod(&mut self, path: &str, mode: u32) -> Result<()> {
        let p = arg(path)?;
        guarded!(self, async { self.simple(format!("SITE CHMOD {:03o} {p}", mode & 0o7777), &p).await.map(|_| ()) })
    }

    async fn set_mtime(&mut self, path: &str, mtime: i64) -> Result<()> {
        let p = arg(path)?;
        if !self.feat.mfmt {
            return Err(Error::Unsupported("the server does not support MFMT".into()));
        }
        guarded!(self, async { self.simple(format!("MFMT {} {p}", time::format_compact(mtime)), &p).await.map(|_| ()) })
    }

    async fn checksum(&mut self, path: &str) -> Result<Option<Checksum>> {
        let p = arg(path)?;
        if self.hash_choice().is_none() {
            return Ok(None);
        }
        guarded!(self, self.checksum_inner(&p))
    }

    async fn close(&mut self) -> Result<()> {
        if !self.broken && !self.in_flight {
            let _ = self.ctrl.cmd("QUIT").await;
        }
        self.ctrl.shutdown().await;
        self.broken = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(code: u16, text: &str) -> Reply {
        Reply { code, lines: vec![format!("{code} {text}")] }
    }

    #[test]
    fn pasv_and_epsv() {
        assert_eq!(parse_pasv("Entering Passive Mode (127,0,0,1,195,80)."), Some("127.0.0.1:50000".parse().unwrap()));
        assert_eq!(parse_pasv("=10,1,2,3,4,5"), Some("10.1.2.3:1029".parse().unwrap()));
        assert_eq!(
            parse_pasv("Entering Passive Mode 192, 168, 1, 2, 7, 138"),
            Some("192.168.1.2:1930".parse().unwrap())
        );
        assert_eq!(parse_pasv("Entering Passive Mode (1,2,3)"), None);
        assert_eq!(parse_pasv("(300,0,0,1,1,1)"), None);
        assert_eq!(parse_epsv("Entering Extended Passive Mode (|||6446|)"), Some(6446));
        assert_eq!(parse_epsv("Entering Extended Passive Mode (!!!6446!)"), Some(6446));
        assert_eq!(parse_epsv("Entering Extended Passive Mode |||6446|"), Some(6446));
        assert_eq!(parse_epsv("Entering Extended Passive Mode (|||x|)"), None);
    }

    #[test]
    fn pwd() {
        assert_eq!(parse_pwd(&reply(257, "\"/home/bob\" is current directory.")), Some("/home/bob".into()));
        assert_eq!(parse_pwd(&reply(257, "\"/a \"\"q\"\" b/\" ok")), Some("/a \"q\" b".into()));
        assert_eq!(parse_pwd(&reply(257, "\"C:/x\"")), None);
        assert_eq!(parse_pwd(&reply(257, "no quotes")), None);
    }
}
