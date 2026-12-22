use crate::reply::Reply;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Features {
    pub known: bool,
    pub auth_tls: bool,
    pub utf8: bool,
    pub mlst: bool,
    pub mlst_facts: Vec<(String, bool)>,
    pub size: bool,
    pub mdtm: bool,
    pub mfmt: bool,
    pub rest_stream: bool,
    pub epsv: bool,
    pub eprt: bool,
    pub hash: Vec<String>,
    pub hash_current: Option<String>,
    pub xsha256: bool,
    pub xsha1: bool,
    pub xmd5: bool,
}

const WANTED_FACTS: [&str; 9] =
    ["type", "size", "modify", "perm", "unix.mode", "unix.owner", "unix.group", "unix.uid", "unix.gid"];

impl Features {
    pub fn parse(reply: &Reply) -> Features {
        let mut f = Features { known: true, ..Features::default() };
        for line in reply.inner_lines() {
            let t = line.trim();
            let (name, params) = match t.find([' ', '\t']) {
                Some(i) => (&t[..i], t[i + 1..].trim()),
                None => (t, ""),
            };
            let up = params.to_ascii_uppercase();
            match name.to_ascii_uppercase().as_str() {
                "AUTH" => {
                    if up.split([';', ' ', ',']).any(|p| p == "TLS" || p == "TLS-C") {
                        f.auth_tls = true;
                    }
                }
                "UTF8" => f.utf8 = true,
                "MLST" | "MLSD" => {
                    f.mlst = true;
                    if name.eq_ignore_ascii_case("MLST") {
                        f.mlst_facts = params
                            .split(';')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(|s| match s.strip_suffix('*') {
                                Some(n) => (n.to_ascii_lowercase(), true),
                                None => (s.to_ascii_lowercase(), false),
                            })
                            .collect();
                    }
                }
                "SIZE" => f.size = true,
                "MDTM" => f.mdtm = true,
                "MFMT" => f.mfmt = true,
                "REST" => f.rest_stream = up.contains("STREAM"),
                "EPSV" => f.epsv = true,
                "EPRT" => f.eprt = true,
                "HASH" => {
                    for a in params.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                        let (algo, current) = match a.strip_suffix('*') {
                            Some(n) => (n.to_ascii_uppercase(), true),
                            None => (a.to_ascii_uppercase(), false),
                        };
                        if current {
                            f.hash_current = Some(algo.clone());
                        }
                        f.hash.push(algo);
                    }
                }
                "XSHA256" => f.xsha256 = true,
                "XSHA1" => f.xsha1 = true,
                "XMD5" => f.xmd5 = true,
                _ => {}
            }
        }
        f
    }

    pub fn mlst_opts(&self) -> Option<String> {
        let wanted: Vec<&(String, bool)> =
            self.mlst_facts.iter().filter(|(n, _)| WANTED_FACTS.contains(&n.as_str())).collect();
        if wanted.iter().all(|(_, on)| *on) {
            return None;
        }
        let list: String = wanted.iter().map(|(n, _)| format!("{n};")).collect();
        Some(format!("OPTS MLST {list}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(lines: &[&str]) -> Reply {
        Reply { code: 211, lines: lines.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn parses_common_feat() {
        let f = Features::parse(&reply(&[
            "211-Features supported:",
            " AUTH TLS",
            " EPRT",
            " EPSV",
            " HASH SHA-256;SHA-1*;MD5",
            " MDTM",
            " MFMT",
            " MLST type*;perm*;size*;modify*;unique*;unix.mode;unix.uid;unix.gid;",
            " PBSZ",
            " REST STREAM",
            " SIZE",
            " UTF8",
            " XSHA256",
            "211 End FEAT.",
        ]));
        assert!(f.known && f.auth_tls && f.utf8 && f.mlst && f.size && f.mfmt && f.rest_stream && f.epsv && f.eprt);
        assert_eq!(f.hash, vec!["SHA-256", "SHA-1", "MD5"]);
        assert_eq!(f.hash_current.as_deref(), Some("SHA-1"));
        assert!(f.xsha256 && !f.xmd5);
        assert_eq!(f.mlst_opts().as_deref(), Some("OPTS MLST type;perm;size;modify;unix.mode;unix.uid;unix.gid;"));
    }

    #[test]
    fn auth_variants_and_empty() {
        assert!(Features::parse(&reply(&["211-x", " AUTH SSL;TLS", "211 end"])).auth_tls);
        assert!(!Features::parse(&reply(&["211-x", " AUTH SSL", "211 end"])).auth_tls);
        let f = Features::parse(&Reply { code: 211, lines: vec!["211 No features".into()] });
        assert!(f.known && !f.mlst);
        let f = Features::parse(&reply(&["211-x", " MLST type*;size*;modify*;", "211 end"]));
        assert_eq!(f.mlst_opts(), None);
    }
}
