use std::path::{Path, PathBuf};

use base64::Engine;
use wherry_core::{AuthKind, Error, FtpMode, Protocol, Result, Secret, Site};

use super::store::{SiteStore, uses_secret};
use super::{ImportReport, auth_kinds, folders};

const MAX_NAME_CHARS: usize = 255;

#[derive(Debug, Default)]
pub struct FileZillaSites {
    pub sites: Vec<FileZillaSite>,
    pub folders: Vec<String>,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct FileZillaSite {
    pub site: Site,
    pub password_encrypted: bool,
}

pub fn protocol_from_number(n: i64) -> std::result::Result<Protocol, String> {
    let unsupported = match n {
        0 | 6 => return Ok(Protocol::Ftp),
        1 => return Ok(Protocol::Sftp),
        3 => return Ok(Protocol::Ftps),
        4 => return Ok(Protocol::Ftpes),
        7 => return Ok(Protocol::S3),
        9 => return Ok(Protocol::WebDavs),
        19 => return Ok(Protocol::WebDav),
        2 => "HTTP",
        5 => "HTTPS",
        8 => "Storj (legacy API key)",
        10 => "Microsoft Azure File Storage",
        11 => "Microsoft Azure Blob Storage",
        12 => "OpenStack Swift",
        13 => "Google Cloud Storage",
        14 => "Google Drive",
        15 => "Dropbox",
        16 => "Microsoft OneDrive",
        17 => "Backblaze B2",
        18 => "Box",
        20 => "Rackspace Cloud Storage",
        21 => "Storj",
        22 => "S3 via IAM Identity Center",
        23 => "Google Cloud Storage with a service account",
        24 => "Cloudflare R2",
        other => return Err(format!("unknown FileZilla protocol number {other}")),
    };
    Err(format!("{unsupported} is not supported by Wherry"))
}

pub fn decode_server_path(encoded: &str) -> Option<String> {
    if encoded.trim().is_empty() {
        return None;
    }
    let chars: Vec<char> = encoded.chars().collect();
    let mut pos = 0usize;
    read_number(&chars, &mut pos)?;
    if chars.get(pos) != Some(&' ') {
        return None;
    }
    pos += 1;
    let prefix_len = read_number(&chars, &mut pos)?;
    let mut segments: Vec<String> = Vec::new();
    if pos >= chars.len() {
        return if prefix_len == 0 { Some("/".to_string()) } else { None };
    }
    if chars[pos] != ' ' {
        return None;
    }
    pos += 1;
    if prefix_len > 0 {
        let prefix = take_units(&chars, &mut pos, prefix_len)?;
        segments.push(prefix);
        if pos < chars.len() {
            if chars[pos] != ' ' {
                return None;
            }
            pos += 1;
        }
    }
    while pos < chars.len() {
        let len = read_number(&chars, &mut pos)?;
        if chars.get(pos) != Some(&' ') {
            return None;
        }
        pos += 1;
        let seg = take_units(&chars, &mut pos, len)?;
        segments.push(seg);
        if pos < chars.len() {
            if chars[pos] != ' ' {
                return None;
            }
            pos += 1;
            if pos == chars.len() {
                return None;
            }
        }
    }
    let segments: Vec<String> = segments.into_iter().filter(|s| !s.is_empty()).collect();
    Some(format!("/{}", segments.join("/")))
}

fn read_number(chars: &[char], pos: &mut usize) -> Option<usize> {
    let start = *pos;
    let mut n: usize = 0;
    while let Some(c) = chars.get(*pos).and_then(|c| c.to_digit(10)) {
        n = n.checked_mul(10)?.checked_add(c as usize)?;
        *pos += 1;
        if *pos - start > 9 {
            return None;
        }
    }
    if *pos == start { None } else { Some(n) }
}

fn take_units(chars: &[char], pos: &mut usize, n: usize) -> Option<String> {
    let at_boundary = |end: usize| end == chars.len() || chars.get(end) == Some(&' ');
    let by_chars = *pos + n;
    if by_chars <= chars.len() && at_boundary(by_chars) {
        let s: String = chars[*pos..by_chars].iter().collect();
        *pos = by_chars;
        return Some(s);
    }
    let mut units = 0usize;
    let mut end = *pos;
    while units < n && end < chars.len() {
        units += chars[end].len_utf16();
        end += 1;
    }
    if units == n && at_boundary(end) {
        let s: String = chars[*pos..end].iter().collect();
        *pos = end;
        return Some(s);
    }
    None
}

fn child<'a, 'i>(node: roxmltree::Node<'a, 'i>, tag: &str) -> Option<roxmltree::Node<'a, 'i>> {
    node.children().find(|c| c.is_element() && c.tag_name().name() == tag)
}

fn child_text(node: roxmltree::Node<'_, '_>, tag: &str) -> String {
    child(node, tag).map(element_text).unwrap_or_default()
}

fn element_text(node: roxmltree::Node<'_, '_>) -> String {
    node.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect()
}

fn own_leading_text(node: roxmltree::Node<'_, '_>) -> String {
    node.children().find(|c| c.is_text()).and_then(|c| c.text()).unwrap_or("").to_string()
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

pub fn parse_sitemanager(text: &str) -> Result<FileZillaSites> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let opts = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let doc = roxmltree::Document::parse_with_options(text, opts)
        .map_err(|e| Error::Other(format!("not a valid FileZilla site manager file: {e}")))?;
    let root = doc.root_element();
    if root.tag_name().name() != "FileZilla3" {
        return Err(Error::Other(format!(
            "not a FileZilla site manager file: the root element is <{}>, expected <FileZilla3>",
            root.tag_name().name()
        )));
    }
    let mut out = FileZillaSites::default();
    let mut encrypted: Vec<String> = Vec::new();
    match child(root, "Servers") {
        Some(servers) => walk(servers, "", &mut out, &mut encrypted),
        None => {
            out.warnings.push("The file contains no <Servers> element, so there are no sites to import".to_string())
        }
    }
    if !encrypted.is_empty() {
        out.warnings.push(format!(
            "{} {} a password protected by a FileZilla master password; imported without the password, Wherry will ask for it when connecting: {}",
            encrypted.len(),
            if encrypted.len() == 1 { "site has" } else { "sites have" },
            encrypted.join(", ")
        ));
    }
    Ok(out)
}

fn walk(node: roxmltree::Node<'_, '_>, folder: &str, out: &mut FileZillaSites, encrypted: &mut Vec<String>) {
    for c in node.children().filter(|c| c.is_element()) {
        match c.tag_name().name() {
            "Folder" => {
                let name = truncate_chars(own_leading_text(c).trim(), MAX_NAME_CHARS);
                let sub = if name.is_empty() { folder.to_string() } else { folders::join(folder, &name) };
                if !sub.is_empty() && !out.folders.contains(&sub) {
                    out.folders.push(sub.clone());
                }
                walk(c, &sub, out, encrypted);
            }
            "Server" => match parse_server(c, folder, &mut out.warnings) {
                Ok(s) => {
                    if s.password_encrypted {
                        encrypted.push(qualified(folder, &s.site.name));
                    }
                    out.sites.push(s);
                }
                Err(reason) => out.skipped.push(reason),
            },
            _ => {}
        }
    }
}

fn qualified(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") }
}

fn parse_server(
    node: roxmltree::Node<'_, '_>,
    folder: &str,
    warnings: &mut Vec<String>,
) -> std::result::Result<FileZillaSite, String> {
    let host = child_text(node, "Host").trim().to_string();
    let mut name = truncate_chars(child_text(node, "Name").trim(), MAX_NAME_CHARS);
    if name.is_empty() {
        name = truncate_chars(own_leading_text(node).trim(), MAX_NAME_CHARS);
    }
    if name.is_empty() {
        name = host.clone();
    }
    let label = qualified(folder, if name.is_empty() { "(unnamed site)" } else { &name });
    if host.is_empty() {
        return Err(format!("{label}: the site has no host"));
    }
    let port_text = child_text(node, "Port");
    let port_text = port_text.trim();
    let port: u16 = if port_text.is_empty() {
        0
    } else {
        match port_text.parse::<u32>() {
            Ok(p) if (1..=65535).contains(&p) => p as u16,
            _ => return Err(format!("{label}: invalid port \"{port_text}\"")),
        }
    };
    let proto_text = child_text(node, "Protocol");
    let proto_text = proto_text.trim();
    let proto_num: i64 = if proto_text.is_empty() {
        0
    } else {
        proto_text.parse().map_err(|_| format!("{label}: invalid protocol \"{proto_text}\""))?
    };
    let protocol = protocol_from_number(proto_num).map_err(|r| format!("{label}: {r}"))?;
    let logon_text = child_text(node, "Logontype");
    let logon_text = logon_text.trim();
    let logon: i64 = if logon_text.is_empty() {
        0
    } else {
        logon_text.parse().map_err(|_| format!("{label}: invalid logon type \"{logon_text}\""))?
    };
    let mut auth = match logon {
        0 => AuthKind::Anonymous,
        1 | 4 => AuthKind::Password,
        2 | 3 => AuthKind::Ask,
        5 => AuthKind::KeyFile,
        6 => {
            warnings.push(format!(
                "{label}: uses an AWS credentials profile, which Wherry does not read; Wherry will ask for the secret key"
            ));
            AuthKind::Ask
        }
        7 => {
            warnings
                .push(format!("{label}: uses Google application default credentials, which Wherry does not support"));
            AuthKind::Ask
        }
        other => return Err(format!("{label}: unknown logon type {other}")),
    };
    let mut site =
        Site { name: name.clone(), folder: folder.to_string(), protocol, host, port, auth, ..Site::default() };
    if auth != AuthKind::Anonymous {
        site.user = child_text(node, "User");
    }
    let mut password_encrypted = false;
    if logon == 1 || logon == 4 {
        if let Some(pass) = child(node, "Pass") {
            let raw = element_text(pass);
            match pass.attribute("encoding").unwrap_or("") {
                "base64" => {
                    let cleaned: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
                    match base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()) {
                        Ok(bytes) => match String::from_utf8(bytes) {
                            Ok(p) => site.secret = Some(Secret::new(p)),
                            Err(_) => {
                                warnings.push(format!(
                                    "{label}: the stored password is not valid UTF-8; Wherry will ask for it"
                                ));
                                auth = AuthKind::Ask;
                            }
                        },
                        Err(_) => {
                            warnings.push(format!(
                                "{label}: the stored password is not valid base64; Wherry will ask for it"
                            ));
                            auth = AuthKind::Ask;
                        }
                    }
                }
                "crypt" => {
                    password_encrypted = true;
                    auth = AuthKind::Ask;
                }
                "" => site.secret = Some(Secret::new(raw)),
                other => {
                    warnings.push(format!(
                        "{label}: the password uses an unknown encoding \"{other}\"; Wherry will ask for it"
                    ));
                    auth = AuthKind::Ask;
                }
            }
        }
        if logon == 4 && !child_text(node, "Account").trim().is_empty() {
            warnings
                .push(format!("{label}: the FTP account (ACCT) value is not supported by Wherry and was not imported"));
        }
    }
    if logon == 5 {
        let key = child_text(node, "Keyfile");
        if !key.trim().is_empty() {
            site.key_file = Some(PathBuf::from(key.trim()));
        }
    }
    if !auth_kinds(protocol).contains(&auth) {
        auth = AuthKind::Ask;
        site.secret = None;
    }
    if site.secret.as_ref().is_some_and(|s| s.expose().is_empty()) {
        site.secret = None;
    }
    site.auth = auth;
    site.ftp_mode = match child_text(node, "PasvMode").trim() {
        "MODE_ACTIVE" => FtpMode::Active,
        _ => FtpMode::Passive,
    };
    site.comments = child_text(node, "Comments");
    site.local_dir = child_text(node, "LocalDir");
    let remote = child_text(node, "RemoteDir");
    if !remote.is_empty() {
        match decode_server_path(&remote) {
            Some(p) => site.remote_dir = p,
            None => {
                warnings.push(format!("{label}: the default remote directory could not be read and was left empty"))
            }
        }
    }
    if protocol == Protocol::S3 {
        let region = node
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == "Parameter")
            .find(|c| c.attribute("Name") == Some("region"))
            .map(element_text)
            .unwrap_or_default();
        site.s3_region = if region.trim().is_empty() { "us-east-1".to_string() } else { region.trim().to_string() };
    }
    Ok(FileZillaSite { site, password_encrypted })
}

fn duplicate_key(s: &Site) -> (Protocol, String, u16, String, String) {
    (s.protocol, s.host.to_ascii_lowercase(), s.effective_port(), s.user.clone(), s.name.clone())
}

pub fn import_filezilla_file(path: &Path, store: &mut SiteStore) -> Result<ImportReport> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8(bytes).map_err(|_| {
        Error::Other(format!("{} is not a UTF-8 text file, so it is not a FileZilla site manager file", path.display()))
    })?;
    let parsed = parse_sitemanager(&text)?;
    let mut report = import_sites(parsed, store);
    if store.path.is_some()
        && let Err(e) = store.save()
    {
        report.warnings.push(format!("The imported sites could not be saved: {e}"));
    }
    report.warnings.extend(store.take_warnings());
    Ok(report)
}

pub fn import_sites(parsed: FileZillaSites, store: &mut SiteStore) -> ImportReport {
    let mut report = ImportReport { skipped: parsed.skipped, warnings: parsed.warnings, ..ImportReport::default() };
    for f in &parsed.folders {
        store.add_folder(f);
    }
    for fz in parsed.sites {
        let mut site = fz.site;
        let key = duplicate_key(&site);
        if let Some(existing) = store.sites.iter().find(|s| duplicate_key(s) == key) {
            site.id = existing.id.clone();
            if fz.password_encrypted && uses_secret(existing.auth) {
                site.auth = existing.auth;
                site.secret = None;
            }
            report.updated += 1;
        }
        let id = store.upsert(site);
        report.ids.push(id);
        report.imported += 1;
    }
    report
}

pub fn filezilla_default_paths() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    filezilla_candidate_paths(env("HOME").as_deref(), env("XDG_CONFIG_HOME").as_deref(), env("APPDATA").as_deref())
        .into_iter()
        .filter(|p| p.is_file())
        .collect()
}

pub fn filezilla_candidate_paths(
    home: Option<&Path>,
    xdg_config: Option<&Path>,
    appdata: Option<&Path>,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        if let Some(a) = appdata {
            out.push(a.join("FileZilla").join("sitemanager.xml"));
        }
    } else {
        if let Some(x) = xdg_config {
            out.push(x.join("filezilla").join("sitemanager.xml"));
        }
        if let Some(h) = home {
            out.push(h.join(".config").join("filezilla").join("sitemanager.xml"));
            out.push(h.join(".filezilla").join("sitemanager.xml"));
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    out
}
