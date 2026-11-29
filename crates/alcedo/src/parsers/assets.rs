//! Helpers for public single-work and collection APIs.
use crate::{AssetKind, Error, Image, MediaAsset, Result, VideoInfo};
use url::Url;

pub(super) fn collection(title: String, assets: Vec<MediaAsset>) -> Result<VideoInfo> {
    if assets.is_empty() {
        return Err(Error::empty());
    }
    let images = assets
        .iter()
        .filter(|a| a.kind == AssetKind::Image)
        .map(|a| Image::new(&a.url))
        .collect();
    let cover_url = assets
        .iter()
        .find(|a| a.kind == AssetKind::Image)
        .map(|a| a.url.clone())
        .unwrap_or_default();
    let video_url = assets
        .iter()
        .find(|a| a.kind == AssetKind::Video)
        .map(|a| a.url.clone())
        .unwrap_or_default();
    Ok(VideoInfo {
        title,
        assets,
        images,
        cover_url,
        video_url,
        ..Default::default()
    })
}

pub(super) fn digits(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
}

/// Only accept files on the upstream service's media hosts. Preserve signed query strings.
pub(super) fn cdn(raw: &str, domains: &[&str]) -> Result<String> {
    let raw = if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.to_owned()
    };
    let url = Url::parse(&raw).map_err(|_| Error::parse("素材地址无效"))?;
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !domains
            .iter()
            .any(|d| host == *d || host.strip_suffix(d).is_some_and(|s| s.ends_with('.')))
    {
        return Err(Error::parse("平台返回了未知的素材地址"));
    }
    Ok(raw)
}
