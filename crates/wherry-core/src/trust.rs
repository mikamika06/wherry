use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::error::Result;

#[derive(Default)]
struct Data {
    certs: BTreeMap<String, Vec<String>>,
    session_certs: HashSet<(String, String)>,
    session_host_keys: HashSet<(String, String)>,
}

pub struct TrustStore {
    certs_path: Option<PathBuf>,
    data: Mutex<Data>,
}

impl std::fmt::Debug for TrustStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrustStore").field("certs_path", &self.certs_path).finish()
    }
}

fn key(host: &str, port: u16) -> String {
    format!("{}:{}", host.to_ascii_lowercase(), port)
}

impl TrustStore {
    pub fn in_memory() -> Self {
        TrustStore { certs_path: None, data: Mutex::new(Data::default()) }
    }

    pub fn load(certs_path: &Path) -> Self {
        let certs = std::fs::read_to_string(certs_path)
            .ok()
            .and_then(|s| serde_json::from_str::<BTreeMap<String, Vec<String>>>(&s).ok())
            .unwrap_or_default();
        TrustStore { certs_path: Some(certs_path.to_path_buf()), data: Mutex::new(Data { certs, ..Data::default() }) }
    }

    pub fn is_cert_trusted(&self, host: &str, port: u16, fingerprint: &str) -> bool {
        let k = key(host, port);
        let d = self.data.lock().unwrap();
        d.session_certs.contains(&(k.clone(), fingerprint.to_string()))
            || d.certs.get(&k).is_some_and(|v| v.iter().any(|f| f == fingerprint))
    }

    pub fn trust_cert(&self, host: &str, port: u16, fingerprint: &str, persist: bool) -> Result<()> {
        let k = key(host, port);
        let mut d = self.data.lock().unwrap();
        d.session_certs.insert((k.clone(), fingerprint.to_string()));
        if persist {
            let list = d.certs.entry(k).or_default();
            if !list.iter().any(|f| f == fingerprint) {
                list.push(fingerprint.to_string());
            }
            if let Some(path) = &self.certs_path {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                let json = serde_json::to_string_pretty(&d.certs).map_err(|e| crate::Error::Other(e.to_string()))?;
                std::fs::write(path, json)?;
            }
        }
        Ok(())
    }

    pub fn is_host_key_session_trusted(&self, host: &str, port: u16, fingerprint: &str) -> bool {
        self.data.lock().unwrap().session_host_keys.contains(&(key(host, port), fingerprint.to_string()))
    }

    pub fn trust_host_key_session(&self, host: &str, port: u16, fingerprint: &str) {
        self.data.lock().unwrap().session_host_keys.insert((key(host, port), fingerprint.to_string()));
    }
}
