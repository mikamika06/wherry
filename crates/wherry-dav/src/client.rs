use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue, LOCATION, WWW_AUTHENTICATE};
use reqwest::{Method, Response, StatusCode, Url};
use wherry_core::tls::{PromptingVerifier, client_config_builder};
use wherry_core::{AuthKind, ConnectCtx, Error, Log, Prompter, Result, Site, path};

use crate::auth::{self, Auth};
use crate::endpoint::{Endpoint, request_target};

pub struct Conn {
    pub client: reqwest::Client,
    pub endpoint: Endpoint,
    pub verifier: Arc<PromptingVerifier>,
    pub log: Log,
    pub source: String,
    pub timeout: Duration,
    auth: Auth,
    user: String,
    password: Option<String>,
    anonymous: bool,
    site_name: String,
    prompter: Arc<dyn Prompter>,
}

pub enum Body {
    Empty,
    Bytes(Vec<u8>),
}

pub fn error_chain(e: &dyn std::error::Error) -> String {
    let mut msg = e.to_string();
    let mut cur = e.source();
    while let Some(s) = cur {
        let t = s.to_string();
        if !msg.contains(&t) {
            msg.push_str(": ");
            msg.push_str(&t);
        }
        cur = s.source();
    }
    msg
}

impl Conn {
    pub fn new(site: &Site, ctx: &ConnectCtx) -> Result<Conn> {
        let endpoint = Endpoint::from_site(site)?;
        let verifier = PromptingVerifier::new(ctx.trust.clone(), &endpoint.host, endpoint.port);
        let mut tls = client_config_builder(verifier.clone()).with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(ctx.timeout)
            .pool_idle_timeout(Duration::from_secs(50))
            .pool_max_idle_per_host(2)
            .tcp_nodelay(true)
            .user_agent(concat!("Wherry/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| Error::Other(format!("cannot set up the HTTP client: {}", error_chain(&e))))?;
        let anonymous = site.auth == AuthKind::Anonymous || site.user.is_empty();
        Ok(Conn {
            client,
            endpoint,
            verifier,
            log: ctx.log.clone(),
            source: ctx.source.clone(),
            timeout: ctx.timeout,
            auth: Auth::None,
            user: site.user.clone(),
            password: match (site.secret_str(), site.auth) {
                (Some(p), _) => Some(p.to_string()),
                (None, AuthKind::Ask) => None,
                (None, _) => Some(String::new()),
            },
            anonymous,
            site_name: site.display_name(),
            prompter: ctx.prompter.clone(),
        })
    }

    pub fn auth_label(&self) -> String {
        self.auth.label()
    }

    pub fn digest_nonce_age(&self) -> Option<Duration> {
        match &self.auth {
            Auth::Digest(d) => Some(d.nonce_age()),
            _ => None,
        }
    }

    pub fn digest_touch(&mut self) {
        if let Auth::Digest(d) = &mut self.auth {
            d.touch();
        }
    }

    pub fn url(&self, path: &str, dir: bool) -> String {
        self.endpoint.url(path, dir)
    }

    fn parse_url(&self, s: &str) -> Result<Url> {
        Url::parse(s).map_err(|e| Error::Other(format!("invalid URL {s}: {e}")))
    }

    pub fn map_send_error(&self, e: reqwest::Error, method: &Method, path: &str) -> Error {
        let msg = format!("{method} {path}: {}", error_chain(&e));
        if e.is_timeout() { Error::Timeout(msg) } else { Error::Connection(msg) }
    }

    fn authorization(&mut self, method: &Method, url: &Url) -> Option<HeaderValue> {
        let value = match &mut self.auth {
            Auth::None => return None,
            Auth::Basic(h) => h.clone(),
            Auth::Digest(d) => d.authorization(method.as_str(), &request_target(url), &auth::cnonce()),
        };
        let mut v = HeaderValue::from_str(&value).ok()?;
        v.set_sensitive(true);
        Some(v)
    }

    fn after_response(&mut self, resp: &Response) {
        if let Auth::Digest(d) = &mut self.auth
            && let Some(info) = resp.headers().get("authentication-info").and_then(|v| v.to_str().ok())
            && let Some((_, n)) = auth::parse_auth_info(info).into_iter().find(|(k, _)| k == "nextnonce")
        {
            d.set_nonce(&n);
        }
    }

    async fn password(&mut self) -> Result<String> {
        if let Some(p) = &self.password {
            return Ok(p.clone());
        }
        let prompt = format!("Password for {}@{}", self.user, self.endpoint.host);
        match self.prompter.secret(&self.site_name, &prompt).await {
            Some(p) => {
                self.password = Some(p.clone());
                Ok(p)
            }
            None => Err(Error::Auth(format!("no password given for {}", self.user))),
        }
    }

    pub async fn handle_unauthorized(&mut self, headers: &HeaderMap) -> Result<bool> {
        let raw: Vec<String> =
            headers.get_all(WWW_AUTHENTICATE).iter().filter_map(|v| v.to_str().ok()).map(str::to_string).collect();
        let challenges = auth::parse_challenges(raw.iter().map(String::as_str));
        if self.anonymous {
            return Err(Error::Auth("the server requires a login and no user name is set".into()));
        }
        if let Auth::Digest(d) = &mut self.auth {
            for ch in &challenges {
                let stale = ch.param("stale").is_some_and(|s| s.eq_ignore_ascii_case("true"));
                if stale
                    && d.same_realm(ch)
                    && let Some(n) = ch.param("nonce")
                {
                    d.set_nonce(n);
                    self.log.status(&self.source, "Digest nonce expired; renewing");
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if !self.auth.is_none() {
            return Ok(false);
        }
        let password = self.password().await?;
        match auth::choose(&challenges, &self.user, &password) {
            Some(a) => {
                if matches!(a, Auth::Basic(_)) && !self.endpoint.tls {
                    self.log.status(
                        &self.source,
                        "Server asks for Basic authentication over plain HTTP; the password is sent unencrypted",
                    );
                }
                self.auth = a;
                Ok(true)
            }
            None => {
                let offered: Vec<&str> = challenges.iter().map(|c| c.scheme.as_str()).collect();
                Err(Error::Auth(format!(
                    "the server offers no supported authentication scheme (offered: {})",
                    if offered.is_empty() { "none".to_string() } else { offered.join(", ") }
                )))
            }
        }
    }

    pub fn auth_failed(&self) -> Error {
        if self.anonymous {
            Error::Auth("the server requires a login".into())
        } else {
            Error::Auth(format!("the server rejected the credentials for user {}", self.user))
        }
    }

    pub fn request(&mut self, method: &Method, url: &Url) -> reqwest::RequestBuilder {
        let mut rb = self.client.request(method.clone(), url.clone());
        if let Some(h) = self.authorization(method, url) {
            rb = rb.header(AUTHORIZATION, h);
        }
        rb
    }

    pub fn log_command(&self, method: &Method, path: &str, extra: &str) {
        self.log.command(&self.source, format!("{method} {path}{extra}"));
    }

    pub fn log_status(&self, status: StatusCode) {
        self.log.response(&self.source, format!("{} {}", status.as_u16(), status.canonical_reason().unwrap_or("")));
    }

    pub async fn send(
        &mut self,
        method: Method,
        path: &str,
        dir: bool,
        headers: HeaderMap,
        body: Body,
    ) -> Result<Response> {
        let mut url = self.parse_url(&self.url(path, dir))?;
        let mut redirects = 0;
        let mut auth_rounds = 0;
        let extra =
            headers.get("depth").and_then(|v| v.to_str().ok()).map(|d| format!(" (Depth: {d})")).unwrap_or_default();
        loop {
            let mut rb = self.request(&method, &url).headers(headers.clone());
            if let Body::Bytes(b) = &body {
                rb = rb.body(b.clone());
            }
            self.log_command(&method, path, &extra);
            let resp = match tokio::time::timeout(self.timeout, rb.send()).await {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => return Err(self.map_send_error(e, &method, path)),
                Err(_) => {
                    return Err(Error::Timeout(format!(
                        "{method} {path}: no response within {} s",
                        self.timeout.as_secs()
                    )));
                }
            };
            let status = resp.status();
            self.log_status(status);
            self.after_response(&resp);
            if status == StatusCode::UNAUTHORIZED {
                let headers = resp.headers().clone();
                drain(resp, self.timeout).await;
                if auth_rounds < 2 && self.handle_unauthorized(&headers).await? {
                    auth_rounds += 1;
                    continue;
                }
                return Err(self.auth_failed());
            }
            if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
                let loc = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()).map(str::to_string);
                drain(resp, self.timeout).await;
                let Some(loc) = loc else {
                    return Err(Error::Protocol(format!("{method} {path}: redirect without a Location")));
                };
                let next = url.join(&loc).map_err(|e| Error::Protocol(format!("bad redirect to {loc}: {e}")))?;
                let same_origin = next.scheme() == url.scheme()
                    && next.host_str() == url.host_str()
                    && next.port_or_known_default() == url.port_or_known_default();
                if !same_origin {
                    return Err(Error::Other(format!(
                        "the server redirects {path} to {next}; use that address in the site settings"
                    )));
                }
                if redirects >= 5 {
                    return Err(Error::Protocol(format!("{method} {path}: too many redirects")));
                }
                self.log.status(
                    &self.source,
                    format!("Redirected to {}", path::normalize(&crate::endpoint::percent_decode(next.path()))),
                );
                redirects += 1;
                url = next;
                continue;
            }
            return Ok(resp);
        }
    }
}

pub async fn read_body(resp: &mut Response, timeout: Duration, limit: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        match tokio::time::timeout(timeout, resp.chunk()).await {
            Ok(Ok(Some(c))) => {
                if out.len() + c.len() > limit {
                    return Err(Error::Protocol(format!("response larger than {} MiB", limit >> 20)));
                }
                out.extend_from_slice(&c);
            }
            Ok(Ok(None)) => return Ok(out),
            Ok(Err(e)) => return Err(Error::Connection(format!("reading response: {}", error_chain(&e)))),
            Err(_) => return Err(Error::Timeout(format!("response stalled for {} s", timeout.as_secs()))),
        }
    }
}

pub async fn drain(mut resp: Response, timeout: Duration) {
    let mut left: usize = 256 * 1024;
    while let Ok(Ok(Some(c))) = tokio::time::timeout(timeout, resp.chunk()).await {
        if c.len() >= left {
            return;
        }
        left -= c.len();
    }
}
