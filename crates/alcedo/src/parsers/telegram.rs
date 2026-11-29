//! Telegram public post embeds and indexed sticker packs.
use super::assets::{cdn, collection, digits};
use super::stickers::{identifier, selector};
use crate::{http::Http, util, AssetKind, Error, MediaAsset, Result, VideoInfo};
use scraper::Html;
use serde_json::Value;

/// Resolve only public posts and indexed sticker packs.
pub async fn parse(http: &Http, link: &str) -> Result<VideoInfo> {
    let url = url::Url::parse(link)?;
    let path: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let catalog = url.host_str() == Some("stickers.wiki");
    if let (true, ["telegram", name]) | (false, ["addstickers", name]) = (catalog, path.as_slice())
    {
        if !identifier(name, 64) {
            return Err(Error::unsupported("贴纸包名称无效"));
        }
        return stickers(http, name).await;
    }
    if catalog {
        return Err(Error::unsupported("请提供 Telegram 贴纸包链接"));
    }
    if path.first() == Some(&"c") {
        return Err(Error::restricted("这是 Telegram 私有消息"));
    }
    let (channel, id) = match path.as_slice() {
        ["s", channel, id] | [channel, id] => (*channel, *id),
        ["s", channel, topic, id] | [channel, topic, id] if digits(topic, 20) => (*channel, *id),
        _ => return Err(Error::unsupported("请提供 Telegram 单条帖子链接")),
    };
    if !identifier(channel, 32) || !digits(id, 20) {
        return Err(Error::unsupported("Telegram 帖子编号无效"));
    }
    let single = if url.query_pairs().any(|(k, _)| k == "single") {
        "&single=1"
    } else {
        ""
    };
    let endpoint = format!("https://t.me/{channel}/{id}?embed=1&mode=tme{single}");
    let request =
        |url: &str| crate::http::Req::get(url).header("User-Agent", crate::http::ua::DESKTOP_FIXED);
    let mut response = http.send(request(&endpoint)).await?;
    if response.status.as_u16() == 404 && single.is_empty() {
        response = http
            .send(request(&format!("https://t.me/s/{channel}/{id}")))
            .await?;
    }
    response.error_for_status()?;
    let page = response.text();
    let doc = Html::parse_document(&page);
    let key = format!("{channel}/{id}");
    let el = doc
        .select(&selector(".tgme_widget_message"))
        .find(|e| e.attr("data-post") == Some(key.as_str()))
        .ok_or_else(|| Error::restricted("Telegram 没有公开这条帖子"))?;
    let mut assets = Vec::new();
    let media_nodes = selector(".tgme_widget_message_photo_wrap, .tgme_widget_message_video_player video[src], .tgme_widget_message_roundvideo_player video[src]");
    for node in el.select(&media_nodes) {
        let (kind, raw) = if let Some(src) = node.attr("src") {
            (AssetKind::Video, src)
        } else {
            let src = node
                .attr("style")
                .and_then(|style| style.split_once("url("))
                .and_then(|(_, value)| value.split_once(')'))
                .map(|(v, _)| v.trim_matches(['\'', '"']))
                .unwrap_or_default();
            (AssetKind::Image, src)
        };
        if !raw.is_empty() {
            assets.push(MediaAsset::new(
                kind,
                cdn(raw, &["telesco.pe", "telegram.org", "t.me"])?,
            ));
        }
    }
    let title = el
        .select(&selector(".tgme_widget_message_text"))
        .next()
        .map(|e| e.text().collect())
        .unwrap_or(key);
    collection(title, assets)
}

async fn stickers(http: &Http, name: &str) -> Result<VideoInfo> {
    let html = http
        .get_text(&format!(
            "https://stickers.wiki/telegram/{}/",
            name.to_ascii_lowercase()
        ))
        .await?;
    let doc = Html::parse_document(&html);
    let raw = doc
        .select(&selector("#sticker-dialog[data-pack-data]"))
        .next()
        .and_then(|n| n.attr("data-pack-data"))
        .ok_or_else(|| Error::restricted("公开目录没有收录贴纸包"))?;
    let pack: Value = serde_json::from_str(raw).map_err(|_| Error::parse("贴纸目录格式无效"))?;
    if !util::str_at(&pack, &["slug"]).eq_ignore_ascii_case(name) {
        return Err(Error::parse("贴纸包名称不匹配"));
    }
    let rows = util::arr_at(&pack, &["items"]);
    if rows.len() > 200 {
        return Err(Error::restricted("贴纸包超过 200 项"));
    }
    let mut assets = Vec::new();
    for row in rows {
        let key = util::str_at(row, &["storageKey"]);
        let ext = util::str_at(row, &["format"]);
        if !(16..=64).contains(&key.len())
            || !key.bytes().all(|b| b.is_ascii_hexdigit())
            || !matches!(ext.as_str(), "webp" | "tgs")
        {
            continue;
        }
        assets.push(MediaAsset {
            url: format!("https://assets.stickers.wiki/img/{key}.{ext}"),
            label: util::str_at(row, &["emoji"]),
            kind: if ext == "tgs" {
                AssetKind::Animation
            } else {
                AssetKind::Image
            },
        });
    }
    collection(name.into(), assets)
}
