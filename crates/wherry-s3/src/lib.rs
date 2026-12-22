mod backend;
mod client;
pub mod endpoint;
pub mod sigv4;
pub mod time;
pub mod xml;

pub use backend::{
    HeadInfo, MAX_PARTS, MIB, MIN_PART_SIZE, PART_SIZE_META, PartInfo, S3Backend, S3Options, UploadInfo,
    checksum_from_head, part_size_for,
};
pub use client::S3Error;

use wherry_core::{Backend, ConnectCtx, Result, Site};

pub async fn connect(site: &Site, ctx: &ConnectCtx) -> Result<Box<dyn Backend>> {
    Ok(Box::new(S3Backend::connect(site, ctx, S3Options::default()).await?))
}

pub async fn connect_with(site: &Site, ctx: &ConnectCtx, opts: S3Options) -> Result<S3Backend> {
    S3Backend::connect(site, ctx, opts).await
}
