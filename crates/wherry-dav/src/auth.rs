use base64::Engine;
use md5::Md5;
use sha2::{Digest, Sha256, Sha512_256};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    pub scheme: String,
    pub params: Vec<(String, String)>,
    pub token68: Option<String>,
}

impl Challenge {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

fn is_tchar(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

struct Lexer {
    chars: Vec<char>,
    pos: usize,
}

impl Lexer {
    fn new(src: &str) -> Self {
        Lexer { chars: src.chars().collect(), pos: 0 }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.pos += 1;
        }
    }

    fn skip_ws_commas(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | ',')) {
            self.pos += 1;
        }
    }

    fn token(&mut self) -> Option<String> {
        let start = self.pos;
        while self.peek().is_some_and(is_tchar) {
            self.pos += 1;
        }
        (self.pos > start).then(|| self.chars[start..self.pos].iter().collect())
    }

    fn value(&mut self) -> String {
        if self.peek() == Some('"') {
            self.pos += 1;
            let mut out = String::new();
            while let Some(c) = self.peek() {
                self.pos += 1;
                match c {
                    '"' => break,
                    '\\' => {
                        if let Some(n) = self.peek() {
                            out.push(n);
                            self.pos += 1;
                        }
                    }
                    c => out.push(c),
                }
            }
            out
        } else {
            let start = self.pos;
            while self.peek().is_some_and(|c| !matches!(c, ' ' | '\t' | ',' | '"')) {
                self.pos += 1;
            }
            self.chars[start..self.pos].iter().collect()
        }
    }
}

pub fn parse_challenges<'a>(headers: impl IntoIterator<Item = &'a str>) -> Vec<Challenge> {
    let mut out = Vec::new();
    for header in headers {
        let mut lx = Lexer::new(header);
        loop {
            lx.skip_ws_commas();
            let Some(scheme) = lx.token() else {
                if lx.peek().is_none() {
                    break;
                }
                lx.pos += 1;
                continue;
            };
            let mut ch = Challenge { scheme: scheme.to_ascii_lowercase(), params: Vec::new(), token68: None };
            let mut first = true;
            loop {
                let save = lx.pos;
                lx.skip_ws_commas();
                let Some(name) = lx.token() else {
                    if first && lx.peek().is_some_and(|c| c == '/' || c == '=') {
                        let start = lx.pos;
                        while lx.peek().is_some_and(|c| c != ',' && c != ' ') {
                            lx.pos += 1;
                        }
                        ch.token68 = Some(lx.chars[start..lx.pos].iter().collect());
                    }
                    break;
                };
                lx.skip_ws();
                if lx.peek() == Some('=') {
                    lx.pos += 1;
                    if matches!(lx.peek(), None | Some('=') | Some(',')) {
                        while lx.peek() == Some('=') {
                            lx.pos += 1;
                        }
                        let eqs = lx.chars[save..lx.pos].iter().filter(|c| **c == '=').count();
                        ch.token68 = Some(format!("{name}{}", "=".repeat(eqs)));
                        first = false;
                        continue;
                    }
                    lx.skip_ws();
                    let v = lx.value();
                    ch.params.push((name.to_ascii_lowercase(), v));
                    first = false;
                } else if first && matches!(lx.peek(), None | Some(',')) && save != lx.pos {
                    let between: String = lx.chars[save..lx.pos].iter().collect();
                    if between.starts_with(' ') || between.starts_with('\t') {
                        ch.token68 = Some(name);
                        first = false;
                    } else {
                        lx.pos = save;
                        break;
                    }
                } else {
                    lx.pos = save;
                    break;
                }
            }
            out.push(ch);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DigestAlgorithm {
    Md5,
    Sha256,
    Sha512_256,
}

impl DigestAlgorithm {
    fn hash(&self, data: &str) -> String {
        match self {
            DigestAlgorithm::Md5 => hex::encode(Md5::digest(data.as_bytes())),
            DigestAlgorithm::Sha256 => hex::encode(Sha256::digest(data.as_bytes())),
            DigestAlgorithm::Sha512_256 => hex::encode(Sha512_256::digest(data.as_bytes())),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            DigestAlgorithm::Md5 => 1,
            DigestAlgorithm::Sha256 => 2,
            DigestAlgorithm::Sha512_256 => 3,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            DigestAlgorithm::Md5 => "MD5",
            DigestAlgorithm::Sha256 => "SHA-256",
            DigestAlgorithm::Sha512_256 => "SHA-512-256",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct DigestAuth {
    user: String,
    password: String,
    realm: String,
    nonce: String,
    opaque: Option<String>,
    algorithm: DigestAlgorithm,
    algorithm_token: Option<String>,
    sess: bool,
    qop: bool,
    userhash: bool,
    nc: u32,
    since: std::time::Instant,
}

impl std::fmt::Debug for DigestAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DigestAuth").field("realm", &self.realm).field("algorithm", &self.algorithm).finish()
    }
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

fn ext_value(s: &str) -> String {
    let mut out = String::from("UTF-8''");
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl DigestAuth {
    pub fn from_challenge(ch: &Challenge, user: &str, password: &str) -> Option<DigestAuth> {
        if ch.scheme != "digest" {
            return None;
        }
        let realm = ch.param("realm").unwrap_or("").to_string();
        let nonce = ch.param("nonce")?.to_string();
        let algorithm_token = ch.param("algorithm").map(str::to_string);
        let alg = algorithm_token.as_deref().unwrap_or("MD5").to_ascii_uppercase();
        let (base, sess) = match alg.strip_suffix("-SESS") {
            Some(b) => (b.to_string(), true),
            None => (alg.clone(), false),
        };
        let algorithm = match base.as_str() {
            "MD5" => DigestAlgorithm::Md5,
            "SHA-256" => DigestAlgorithm::Sha256,
            "SHA-512-256" => DigestAlgorithm::Sha512_256,
            _ => return None,
        };
        let qop = match ch.param("qop") {
            None => false,
            Some(q) => {
                if q.split(',').any(|t| t.trim().eq_ignore_ascii_case("auth")) {
                    true
                } else {
                    return None;
                }
            }
        };
        let userhash = ch.param("userhash").is_some_and(|v| v.eq_ignore_ascii_case("true"));
        Some(DigestAuth {
            user: user.to_string(),
            password: password.to_string(),
            realm,
            nonce,
            opaque: ch.param("opaque").map(str::to_string),
            algorithm,
            algorithm_token,
            sess,
            qop,
            userhash,
            nc: 0,
            since: std::time::Instant::now(),
        })
    }

    pub fn rank(&self) -> u8 {
        self.algorithm.rank()
    }

    pub fn label(&self) -> String {
        format!("Digest ({}{})", self.algorithm.label(), if self.sess { "-sess" } else { "" })
    }

    pub fn same_realm(&self, ch: &Challenge) -> bool {
        ch.scheme == "digest" && ch.param("realm").unwrap_or("") == self.realm
    }

    pub fn set_nonce(&mut self, nonce: &str) {
        if self.nonce != nonce {
            self.nonce = nonce.to_string();
            self.nc = 0;
            self.since = std::time::Instant::now();
        }
    }

    pub fn nonce_age(&self) -> std::time::Duration {
        self.since.elapsed()
    }

    pub fn touch(&mut self) {
        self.since = std::time::Instant::now();
    }

    pub fn authorization(&mut self, method: &str, uri: &str, cnonce: &str) -> String {
        self.nc = self.nc.wrapping_add(1);
        let nc = format!("{:08x}", self.nc);
        self.compute(method, uri, cnonce, &nc)
    }

    fn compute(&self, method: &str, uri: &str, cnonce: &str, nc: &str) -> String {
        let h = |s: &str| self.algorithm.hash(s);
        let mut ha1 = h(&format!("{}:{}:{}", self.user, self.realm, self.password));
        if self.sess {
            ha1 = h(&format!("{ha1}:{}:{cnonce}", self.nonce));
        }
        let ha2 = h(&format!("{method}:{uri}"));
        let response = if self.qop {
            h(&format!("{ha1}:{}:{nc}:{cnonce}:auth:{ha2}", self.nonce))
        } else {
            h(&format!("{ha1}:{}:{ha2}", self.nonce))
        };
        let mut parts = Vec::new();
        if self.userhash {
            parts.push(format!("username={}", quote(&h(&format!("{}:{}", self.user, self.realm)))));
        } else if self.user.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            parts.push(format!("username={}", quote(&self.user)));
        } else {
            parts.push(format!("username*={}", ext_value(&self.user)));
        }
        parts.push(format!("realm={}", quote(&self.realm)));
        parts.push(format!("uri={}", quote(uri)));
        if let Some(a) = &self.algorithm_token {
            parts.push(format!("algorithm={a}"));
        }
        parts.push(format!("nonce={}", quote(&self.nonce)));
        if self.qop {
            parts.push(format!("nc={nc}"));
            parts.push(format!("cnonce={}", quote(cnonce)));
            parts.push("qop=auth".to_string());
        } else if self.sess {
            parts.push(format!("cnonce={}", quote(cnonce)));
        }
        parts.push(format!("response={}", quote(&response)));
        if let Some(o) = &self.opaque {
            parts.push(format!("opaque={}", quote(o)));
        }
        if self.userhash {
            parts.push("userhash=true".to_string());
        }
        format!("Digest {}", parts.join(", "))
    }
}

#[derive(Clone, Debug, Default)]
pub enum Auth {
    #[default]
    None,
    Basic(String),
    Digest(DigestAuth),
}

impl Auth {
    pub fn label(&self) -> String {
        match self {
            Auth::None => "none".into(),
            Auth::Basic(_) => "Basic".into(),
            Auth::Digest(d) => d.label(),
        }
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Auth::None)
    }
}

pub fn basic(user: &str, password: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")))
}

pub fn choose(challenges: &[Challenge], user: &str, password: &str) -> Option<Auth> {
    let best_digest =
        challenges.iter().filter_map(|c| DigestAuth::from_challenge(c, user, password)).max_by_key(DigestAuth::rank);
    if let Some(d) = best_digest {
        return Some(Auth::Digest(d));
    }
    if challenges.iter().any(|c| c.scheme == "basic") {
        return Some(Auth::Basic(basic(user, password)));
    }
    None
}

pub fn cnonce() -> String {
    let mut buf = [0u8; 16];
    if wherry_core::tls::provider().secure_random.fill(&mut buf).is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        buf.copy_from_slice(&Md5::digest(t.to_le_bytes())[..16]);
    }
    hex::encode(buf)
}

pub fn parse_auth_info(value: &str) -> Vec<(String, String)> {
    parse_challenges([format!("X {value}").as_str()]).into_iter().next().map(|c| c.params).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7616_example() {
        let headers = [
            r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=SHA-256, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#,
            r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=MD5, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#,
        ];
        let chs = parse_challenges(headers);
        assert_eq!(chs.len(), 2);
        let cnonce = "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ";
        let mut md5 = DigestAuth::from_challenge(&chs[1], "Mufasa", "Circle of Life").unwrap();
        let h = md5.authorization("GET", "/dir/index.html", cnonce);
        assert!(h.contains(r#"response="8ca523f5e9506fed4657c9700eebdbec""#), "{h}");
        assert!(h.contains("nc=00000001"));
        assert!(h.contains("algorithm=MD5"));
        assert!(h.contains(r#"opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#));
        let mut sha = DigestAuth::from_challenge(&chs[0], "Mufasa", "Circle of Life").unwrap();
        let h = sha.authorization("GET", "/dir/index.html", cnonce);
        assert!(h.contains(r#"response="753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1""#), "{h}");
        match choose(&chs, "Mufasa", "Circle of Life").unwrap() {
            Auth::Digest(d) => assert_eq!(d.algorithm, DigestAlgorithm::Sha256),
            other => panic!("{other:?}"),
        }
        let h2 = sha.authorization("GET", "/dir/index.html", cnonce);
        assert!(h2.contains("nc=00000002"));
    }

    #[test]
    fn rfc2617_example() {
        let chs = parse_challenges([
            r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#,
        ]);
        let mut d = DigestAuth::from_challenge(&chs[0], "Mufasa", "Circle Of Life").unwrap();
        let h = d.authorization("GET", "/dir/index.html", "0a4f113b");
        assert!(h.contains(r#"response="6629fae49393a05397450978507c4ef1""#), "{h}");
        assert!(!h.contains("algorithm="));
    }

    #[test]
    fn userhash_and_sess() {
        let chs = parse_challenges([
            r#"Digest realm="api@example.org", qop="auth", algorithm=SHA-512-256, nonce="5TsQWLVdgBdmrQ0XsxbDODV+57QdFR34I9HAbC/RVvkK", opaque="HRPCssKJSGjCrkzDg8OhwpzCiGPChXYjwrI2QmXDnsOS", charset=UTF-8, userhash=true"#,
        ]);
        let mut d = DigestAuth::from_challenge(&chs[0], "J\u{e4}s\u{f8}n Doe", "Secret, or not?").unwrap();
        let h = d.authorization("GET", "/doe.json", "NTg6RKcb9boFIAS3KrFK9BGeh+iDa/sm6jUMp2wds69v");
        assert!(h.contains(r#"username="793263caabb707a56211940d90411ea4a575adeccb7e360aeb624ed06ece9b0b""#), "{h}");
        assert!(h.contains("userhash=true"));
        assert!(h.contains(r#"response="#));
        let chs = parse_challenges([r#"Digest realm="r", nonce="n", algorithm=MD5-sess, qop=auth"#]);
        let mut d = DigestAuth::from_challenge(&chs[0], "u", "p").unwrap();
        let h = d.authorization("PUT", "/x", "c");
        let ha1 = hex::encode(Md5::digest(format!("{}:n:c", hex::encode(Md5::digest("u:r:p"))).as_bytes()));
        let ha2 = hex::encode(Md5::digest("PUT:/x"));
        let resp = hex::encode(Md5::digest(format!("{ha1}:n:00000001:c:auth:{ha2}").as_bytes()));
        assert!(h.contains(&format!(r#"response="{resp}""#)), "{h}");
        assert!(h.contains("algorithm=MD5-sess"));
    }

    #[test]
    fn challenge_parsing() {
        let chs = parse_challenges([
            r#"Negotiate, Basic realm="a, b", Digest realm="x", nonce="n=", algorithm=MD5, qop="auth", stale=TRUE"#,
            "Bearer realm=\"oauth\", error=\"invalid_token\"",
            "NTLM TlRMTVNTUAACAAAADAAMADAAAAA1==",
        ]);
        let schemes: Vec<&str> = chs.iter().map(|c| c.scheme.as_str()).collect();
        assert_eq!(schemes, ["negotiate", "basic", "digest", "bearer", "ntlm"]);
        assert_eq!(chs[1].param("realm"), Some("a, b"));
        assert_eq!(chs[2].param("nonce"), Some("n="));
        assert_eq!(chs[2].param("stale"), Some("TRUE"));
        assert_eq!(chs[3].param("error"), Some("invalid_token"));
        assert_eq!(chs[4].token68.as_deref(), Some("TlRMTVNTUAACAAAADAAMADAAAAA1=="));
        match choose(&chs, "u", "p").unwrap() {
            Auth::Digest(d) => assert_eq!(d.algorithm, DigestAlgorithm::Md5),
            other => panic!("{other:?}"),
        }
        let only_int = parse_challenges([r#"Digest realm="x", nonce="n", qop="auth-int""#]);
        assert!(choose(&only_int, "u", "p").is_none());
        let basic_only = parse_challenges([r#"Basic realm="WebDAV""#]);
        match choose(&basic_only, "Aladdin", "open sesame").unwrap() {
            Auth::Basic(h) => assert_eq!(h, "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="),
            other => panic!("{other:?}"),
        }
        let unknown_alg = parse_challenges([r#"Digest realm="x", nonce="n", algorithm=SHA-1"#]);
        assert!(choose(&unknown_alg, "u", "p").is_none());
        assert_eq!(
            parse_auth_info(r#"nextnonce="abc", qop=auth, rspauth="ff""#)[0],
            ("nextnonce".into(), "abc".into())
        );
    }

    #[test]
    fn cnonce_is_random_hex() {
        let a = cnonce();
        assert_eq!(a.len(), 32);
        assert_ne!(a, cnonce());
    }
}
