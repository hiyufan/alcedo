//! Downloadable public animation files.
use crate::{http::Http, AssetKind, Error, MediaAsset, Result, VideoInfo};
pub(crate) fn extension(u: &url::Url) -> Option<&'static str> {
    if u.password().is_some()
        || !u.username().is_empty()
        || u.port().is_some()
        || !crate::http::ssrf::url_allowed(u)
    {
        return None;
    }
    let path = u.path().to_ascii_lowercase();
    [
        (".spine.zip", "Spine"),
        (".svga", "SVGA"),
        (".vap", "VAP"),
        (".pag", "PAG"),
    ]
    .into_iter()
    .find(|(ext, _)| path.ends_with(ext))
    .map(|(_, name)| name)
}
/// Preserve the original public file. No animation scripts are executed.
pub async fn parse(_http: &Http, link: &str) -> Result<VideoInfo> {
    let u = url::Url::parse(link)?;
    let kind = extension(&u).ok_or_else(|| Error::unsupported("未知动画文件"))?;
    super::assets::collection(
        kind.into(),
        vec![MediaAsset::new(AssetKind::Animation, link)],
    )
}
