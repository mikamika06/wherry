use std::io;
use std::sync::Arc;

use rustls::client::Resumption;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, HandshakeKind};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use wherry_core::tls::{self, PromptingVerifier};
use wherry_core::{ConnectCtx, Result};

#[derive(Clone)]
pub struct TlsSetup {
    pub verifier: Arc<PromptingVerifier>,
    config: Arc<ClientConfig>,
    name: ServerName<'static>,
}

impl TlsSetup {
    pub fn new(ctx: &ConnectCtx, host: &str, port: u16) -> Result<Self> {
        let verifier = PromptingVerifier::new(ctx.trust.clone(), host, port);
        let name = tls::server_name(host)?;
        Ok(TlsSetup { config: Self::config(&verifier), verifier, name })
    }

    fn config(verifier: &Arc<PromptingVerifier>) -> Arc<ClientConfig> {
        let mut config = tls::client_config_builder(verifier.clone()).with_no_client_auth();
        config.resumption = Resumption::in_memory_sessions(16);
        Arc::new(config)
    }

    pub fn for_new_session(&self) -> Self {
        TlsSetup { verifier: self.verifier.clone(), config: Self::config(&self.verifier), name: self.name.clone() }
    }

    pub async fn handshake(&self, tcp: TcpStream) -> io::Result<TlsStream<TcpStream>> {
        TlsConnector::from(self.config.clone()).connect(self.name.clone(), tcp).await
    }
}

pub fn describe(s: &TlsStream<TcpStream>) -> String {
    let c = s.get_ref().1;
    let version = c.protocol_version().map(|v| format!("{v:?}")).unwrap_or_default();
    let suite = c.negotiated_cipher_suite().map(|s| format!("{:?}", s.suite())).unwrap_or_default();
    format!("{version}, {suite}")
}

pub fn resumed(s: &TlsStream<TcpStream>) -> bool {
    s.get_ref().1.handshake_kind() == Some(HandshakeKind::Resumed)
}
