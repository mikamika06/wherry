mod auth;
mod backend;
mod checksum;
mod clock;
mod connect;
mod errors;
mod keyfile;
pub mod known_hosts;
mod transfer;

use wherry_core::{Backend, ConnectCtx, Result, Site};

pub async fn connect(site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>> {
    connect::connect(site, ctx).await
}
