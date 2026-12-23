pub mod filezilla;
pub mod folders;
pub mod secrets;
pub mod session;
pub mod store;
pub mod window;

use wherry_core::{AuthKind, Protocol, Site};

pub use filezilla::{filezilla_default_paths, import_filezilla_file};
pub use secrets::{
    FileSecretStore, KEYCHAIN_SERVICE, KdfParams, KeyringSecretStore, LayeredSecretStore, MemorySecretStore,
    SecretStore, UnavailableSecretStore,
};
pub use session::{EditorTab, ImportDialog, ManagerSession, Selection, parse_port};
pub use store::{SiteStore, new_site_id};
pub use window::SiteManagerWindow;

#[derive(Debug, Default)]
pub struct ImportReport {
    pub imported: usize,
    pub updated: usize,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
    pub ids: Vec<String>,
}

impl ImportReport {
    pub fn summary(&self) -> String {
        let mut s = format!("Imported {} {}", self.imported, if self.imported == 1 { "site" } else { "sites" });
        if self.updated > 0 {
            s.push_str(&format!(" ({} updated)", self.updated));
        }
        if !self.skipped.is_empty() {
            s.push_str(&format!(", skipped {}", self.skipped.len()));
        }
        if !self.warnings.is_empty() {
            s.push_str(&format!(
                ", {} {}",
                self.warnings.len(),
                if self.warnings.len() == 1 { "warning" } else { "warnings" }
            ));
        }
        s
    }
}

#[derive(Debug)]
pub enum SiteManagerAction {
    Connect(Site),
}

pub fn auth_kinds(protocol: Protocol) -> &'static [AuthKind] {
    match protocol {
        Protocol::Sftp => &[AuthKind::Password, AuthKind::Ask, AuthKind::KeyFile, AuthKind::Agent],
        Protocol::Ftp | Protocol::Ftpes | Protocol::Ftps => &[AuthKind::Anonymous, AuthKind::Password, AuthKind::Ask],
        Protocol::S3 => &[AuthKind::Password, AuthKind::Ask],
        Protocol::WebDav | Protocol::WebDavs => &[AuthKind::Anonymous, AuthKind::Password, AuthKind::Ask],
    }
}
