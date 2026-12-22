use async_trait::async_trait;
use wherry_core::{Backend, ConnectCtx, Connector, Protocol, Result, Site};

pub struct ProtocolConnector;

#[async_trait]
impl Connector for ProtocolConnector {
    async fn connect(&self, site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>> {
        match site.protocol {
            Protocol::Sftp => wherry_sftp::connect(site, ctx).await,
            Protocol::Ftp | Protocol::Ftpes | Protocol::Ftps => wherry_ftp::connect(site, ctx).await,
            Protocol::S3 => wherry_s3::connect(site, ctx).await,
            Protocol::WebDav | Protocol::WebDavs => wherry_dav::connect(site, ctx).await,
        }
    }
}
