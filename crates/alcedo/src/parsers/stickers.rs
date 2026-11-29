//! Public sticker packs and Noto emoji originals.
use super::assets::{cdn, collection, digits};
use crate::{
    http::{Http, Req},
    util, AssetKind, Error, MediaAsset, Result, VideoInfo,
};
use scraper::{Html, Selector};
use serde_json::Value;

pub(super) fn selector(css: &'static str) -> Selector {
    Selector::parse(css).expect("static CSS selector")
}
pub(super) fn identifier(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Resolve the sticker or pack through the anonymous Discord catalog.
pub async fn discord(http: &Http, link: &str) -> Result<VideoInfo> {
    let url = url::Url::parse(link)?;
    let path: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let (key, id) = match path.as_slice() {
        ["stickers", file] => ("sticker", file.split('.').next().unwrap_or_default()),
        ["sticker-packs", id] | ["api", "v10", "sticker-packs", id] => ("id", *id),
        ["store", "skus", id, ..] => ("sku_id", *id),
        _ => return Err(Error::unsupported("请提供 Discord 贴纸或贴纸包链接")),
    };
    if id.len() < 15 || !digits(id, 20) {
        return Err(Error::unsupported("Discord 编号无效"));
    }
    let data = http
        .get_json("https://discord.com/api/v10/sticker-packs")
        .await?;
    for pack in util::arr_at(&data, &["sticker_packs"]) {
        if key != "sticker" && pack[key] != id {
            continue;
        }
        let mut assets = Vec::new();
        for row in util::arr_at(pack, &["stickers"]) {
            let sid = util::str_at(row, &["id"]);
            if (key == "sticker" && sid != id) || !digits(&sid, 20) || row["available"] == false {
                continue;
            }
            let (ext, kind) = match row["format_type"].as_u64() {
                Some(1) => ("png", AssetKind::Image),
                Some(2) => ("png", AssetKind::Animation),
                Some(3) => ("json", AssetKind::Animation),
                Some(4) => ("gif", AssetKind::Animation),
                _ => continue,
            };
            assets.push(MediaAsset {
                url: format!("https://cdn.discordapp.com/stickers/{sid}.{ext}"),
                label: util::str_at(row, &["name"]),
                kind,
            });
        }
        if !assets.is_empty() {
            return collection(util::str_at(pack, &["name"]), assets);
        }
    }
    Err(Error::restricted("Discord 公开目录没有收录该贴纸"))
}

/// Fetch only sticker previews shown in the public LINE store.
pub async fn line(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = url::Url::parse(link)?;
    let p: Vec<_> = u.path().trim_matches('/').split('/').collect();
    let id = match p.as_slice() {
        ["stickershop", "product", id, ..] | ["S", "sticker", id, ..] if digits(id, 20) => *id,
        _ => return Err(Error::unsupported("请提供 LINE 贴图包链接")),
    };
    let html = http
        .get_text(&format!(
            "https://store.line.me/stickershop/product/{id}/en"
        ))
        .await?;
    let doc = Html::parse_document(&html);
    let mut assets = Vec::new();
    for (i, el) in doc.select(&selector("[data-preview]")).enumerate() {
        if i > 200 {
            return Err(Error::restricted("贴纸包超过 200 项"));
        }
        let row: Value = serde_json::from_str(el.attr("data-preview").unwrap_or_default())
            .map_err(|_| Error::parse("LINE 贴图数据无效"))?;
        let label = util::id_at(&row, &["id"]);
        if label == id {
            continue;
        }
        let raw = util::first_str(&row, &[&["animationUrl"], &["popupUrl"], &["staticUrl"]]);
        if raw.is_empty() {
            continue;
        }
        let url = cdn(&raw, &["stickershop.line-scdn.net"])?;
        if assets.iter().any(|a: &MediaAsset| a.url == url) {
            continue;
        }
        let kind = if row["staticUrl"] == raw {
            AssetKind::Image
        } else {
            AssetKind::Animation
        };
        assets.push(MediaAsset { url, label, kind });
    }
    collection(super::meta::meta_content(&html, "og:title"), assets)
}

/// Return available Google Noto variants with attribution.
pub async fn noto(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = url::Url::parse(link)?;
    let p: Vec<_> = u.path().trim_matches('/').split('/').collect();
    let ["s", "e", "notoemoji", "latest", code, "512.webp" | "512.gif" | "lottie.json" | "emoji.svg"] =
        p.as_slice()
    else {
        return Err(Error::unsupported("请提供 Noto 动态 emoji 链接"));
    };
    let mut emoji = String::new();
    for (i, s) in code.split('_').enumerate() {
        if i > 12 || !(4..=6).contains(&s.len()) {
            return Err(Error::unsupported("无效的 emoji 编号"));
        }
        emoji.push(
            u32::from_str_radix(s, 16)
                .ok()
                .and_then(char::from_u32)
                .ok_or_else(|| Error::unsupported("无效的 Unicode 编号"))?,
        );
    }
    let mut assets = Vec::new();
    for (file, kind) in [
        ("512.webp", AssetKind::Animation),
        ("512.gif", AssetKind::Animation),
        ("lottie.json", AssetKind::File),
    ] {
        let url = format!("https://fonts.gstatic.com/s/e/notoemoji/latest/{code}/{file}");
        let r = http.send(Req::head(&url)).await?;
        if r.status.as_u16() == 404 {
            continue;
        }
        r.error_for_status()?;
        assets.push(MediaAsset {
            kind,
            url,
            label: file.into(),
        });
    }
    let mut info = collection(format!("{emoji} · Noto Emoji"), assets)?;
    info.notice =
        "Animated Noto Emoji © Google, CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/)"
            .into();
    Ok(info)
}
