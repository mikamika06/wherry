use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wherry_core::site::AppPaths;
use wherry_core::{AuthKind, ConnectCtx, Protocol, Site};
use wherry_xfer::{ConflictAction, EngineConfig};

pub const HISTORY_LEN: usize = 10;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryEntry {
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub insecure_http: bool,
    pub remote_dir: String,
}

impl Default for HistoryEntry {
    fn default() -> Self {
        HistoryEntry {
            protocol: Protocol::Sftp,
            host: String::new(),
            port: 0,
            user: String::new(),
            insecure_http: false,
            remote_dir: String::new(),
        }
    }
}

impl HistoryEntry {
    pub fn from_site(site: &Site) -> HistoryEntry {
        HistoryEntry {
            protocol: site.protocol,
            host: site.host.clone(),
            port: site.port,
            user: site.user.clone(),
            insecure_http: site.insecure_http,
            remote_dir: site.remote_dir.clone(),
        }
    }

    pub fn label(&self) -> String {
        let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
        let port = if self.port == 0 { String::new() } else { format!(":{}", self.port) };
        let scheme =
            if self.protocol == Protocol::S3 && self.insecure_http { "s3+http" } else { self.protocol.scheme() };
        format!("{scheme}://{user}{}{port}", self.host)
    }

    pub fn to_site(&self) -> Site {
        let mut site = Site {
            protocol: self.protocol,
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            insecure_http: self.insecure_http,
            remote_dir: self.remote_dir.clone(),
            ..Site::default()
        };
        if site.protocol == Protocol::S3 {
            site.s3_region = "us-east-1".into();
        }
        site.auth = if site.protocol.is_ftp() && site.user.is_empty() { AuthKind::Anonymous } else { AuthKind::Ask };
        site
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Overwrite {
    #[default]
    Ask,
    Overwrite,
    OverwriteIfNewer,
    OverwriteIfDifferentSize,
    Resume,
    Rename,
    Skip,
}

impl Overwrite {
    pub const ALL: [Overwrite; 7] = [
        Overwrite::Ask,
        Overwrite::Overwrite,
        Overwrite::OverwriteIfNewer,
        Overwrite::OverwriteIfDifferentSize,
        Overwrite::Resume,
        Overwrite::Rename,
        Overwrite::Skip,
    ];

    pub fn action(self) -> ConflictAction {
        match self {
            Overwrite::Ask => ConflictAction::Ask,
            Overwrite::Overwrite => ConflictAction::Overwrite,
            Overwrite::OverwriteIfNewer => ConflictAction::OverwriteIfNewer,
            Overwrite::OverwriteIfDifferentSize => ConflictAction::OverwriteIfDifferentSize,
            Overwrite::Resume => ConflictAction::Resume,
            Overwrite::Rename => ConflictAction::Rename,
            Overwrite::Skip => ConflictAction::Skip,
        }
    }

    pub fn label(self) -> &'static str {
        self.action().label()
    }

    pub fn request_conflict(self) -> Option<ConflictAction> {
        match self {
            Overwrite::Ask => None,
            other => Some(other.action()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub parallel: usize,
    pub verify_checksums: bool,
    pub default_overwrite: Overwrite,
    pub preserve_timestamps: bool,
    pub speed_limits: bool,
    pub download_limit_kib: u64,
    pub upload_limit_kib: u64,
    pub show_log: bool,
    pub show_local_tree: bool,
    pub show_remote_tree: bool,
    pub show_queue: bool,
    pub history: Vec<HistoryEntry>,
    pub last_local_dir: Option<PathBuf>,
    pub editor: String,
    pub compare_mode: crate::compare::CompareMode,
    pub compare_hide_identical: bool,
    pub import_offer_dismissed: bool,
    pub filters: crate::filters::FilterSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            parallel: 4,
            verify_checksums: true,
            default_overwrite: Overwrite::Ask,
            preserve_timestamps: true,
            speed_limits: false,
            download_limit_kib: 1024,
            upload_limit_kib: 512,
            show_log: true,
            show_local_tree: true,
            show_remote_tree: true,
            show_queue: true,
            history: Vec::new(),
            last_local_dir: None,
            editor: String::new(),
            compare_mode: crate::compare::CompareMode::default(),
            compare_hide_identical: false,
            import_offer_dismissed: false,
            filters: crate::filters::FilterSettings::default(),
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Settings {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)
    }

    pub fn push_history(&mut self, entry: HistoryEntry) {
        self.history.retain(|h| {
            !(h.protocol == entry.protocol && h.host == entry.host && h.port == entry.port && h.user == entry.user)
        });
        self.history.insert(0, entry);
        self.history.truncate(HISTORY_LEN);
    }

    pub fn limit_bytes(&self, kib: u64) -> u64 {
        if self.speed_limits { kib.saturating_mul(1024) } else { 0 }
    }

    pub fn engine_config(&self, transfer_log: Option<PathBuf>) -> EngineConfig {
        EngineConfig {
            parallel: self.parallel.clamp(1, 10),
            verify_checksums: self.verify_checksums,
            default_conflict: self.default_overwrite.action(),
            preserve_mtime: self.preserve_timestamps,
            transfer_log,
            download_limit: self.limit_bytes(self.download_limit_kib),
            upload_limit: self.limit_bytes(self.upload_limit_kib),
            ..EngineConfig::default()
        }
    }
}

pub fn app_paths(config_dir: Option<&Path>) -> AppPaths {
    let base = ConnectCtx::app_paths();
    match (config_dir, base) {
        (Some(dir), base) => AppPaths {
            config: dir.to_path_buf(),
            sites: dir.join("sites.json"),
            known_hosts: dir.join("known_hosts"),
            user_known_hosts: base.and_then(|b| b.user_known_hosts),
            trusted_certs: dir.join("trusted_certs.json"),
            transfer_log: dir.join("transfers.log"),
            settings: dir.join("settings.json"),
        },
        (None, Some(b)) => b,
        (None, None) => {
            let dir = std::env::temp_dir().join("wherry");
            app_paths(Some(&dir))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_history() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cfg/settings.json");
        assert_eq!(Settings::load(&p), Settings::default());
        let mut s = Settings { parallel: 7, default_overwrite: Overwrite::Skip, ..Settings::default() };
        for i in 0..12 {
            let site = Site::from_url(&format!("sftp://u@h{i}.example:22")).unwrap();
            s.push_history(HistoryEntry::from_site(&site));
        }
        let mut again = Site::from_url("sftp://u@h5.example:22").unwrap();
        again.secret = None;
        s.push_history(HistoryEntry::from_site(&again));
        assert_eq!(s.history.len(), HISTORY_LEN);
        assert_eq!(s.history[0].host, "h5.example");
        assert_eq!(s.history.iter().filter(|h| h.host == "h5.example").count(), 1);
        s.save(&p).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("secret"));
        assert_eq!(Settings::load(&p), s);
        assert_eq!(s.engine_config(None).parallel, 7);
        assert_eq!(s.engine_config(None).default_conflict, ConflictAction::Skip);
        assert_eq!(Overwrite::Ask.request_conflict(), None);
        assert_eq!(Overwrite::Resume.request_conflict(), Some(ConflictAction::Resume));
    }

    #[test]
    fn speed_limits_survive_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let off = Settings::default();
        assert!(!off.speed_limits);
        assert_eq!((off.engine_config(None).download_limit, off.engine_config(None).upload_limit), (0, 0));
        let s = Settings { speed_limits: true, download_limit_kib: 1500, upload_limit_kib: 0, ..Settings::default() };
        s.save(&p).unwrap();
        let back = Settings::load(&p);
        assert_eq!(back, s);
        let cfg = back.engine_config(None);
        assert_eq!((cfg.download_limit, cfg.upload_limit), (1500 * 1024, 0));
        let off = Settings { speed_limits: false, ..back };
        off.save(&p).unwrap();
        let back = Settings::load(&p);
        assert_eq!((back.download_limit_kib, back.upload_limit_kib), (1500, 0));
        assert_eq!(back.engine_config(None).download_limit, 0);
        let old = r#"{"parallel": 3, "verify_checksums": false}"#;
        std::fs::write(&p, old).unwrap();
        let back = Settings::load(&p);
        assert_eq!(back.parallel, 3);
        assert!(!back.speed_limits);
        assert_eq!((back.download_limit_kib, back.upload_limit_kib), (1024, 512));
    }

    #[test]
    fn history_has_no_password() {
        let site = Site::from_url("s3+http://AKIA:topsecret@127.0.0.1:9000/bucket").unwrap();
        let h = HistoryEntry::from_site(&site);
        assert_eq!(h.label(), "s3+http://AKIA@127.0.0.1:9000");
        let json = serde_json::to_string(&h).unwrap();
        assert!(!json.contains("topsecret"));
        let back = h.to_site();
        assert!(back.secret.is_none());
        assert!(back.insecure_http);
        assert_eq!(back.remote_dir, "/bucket");
        assert_eq!(back.auth, AuthKind::Ask);
    }

    #[test]
    fn config_dir_override() {
        let p = app_paths(Some(Path::new("/tmp/wh-test")));
        assert_eq!(p.settings, PathBuf::from("/tmp/wh-test/settings.json"));
        assert_eq!(p.sites, PathBuf::from("/tmp/wh-test/sites.json"));
        assert_eq!(p.trusted_certs, PathBuf::from("/tmp/wh-test/trusted_certs.json"));
    }
}
