//! Pinterest。
//!
//! `resource/PinResource/get` 是网页版自己调的接口，公开可读，视频和原图都在里面。
//! 拿不到就退到 OG 标签。

use serde_json::Value;

use crate::error::{Error, Result};
use crate::http::{ua, Http, Req};
use crate::model::{AssetKind, Author, Image, MediaAsset, VideoInfo};
use crate::parsers::meta;
use crate::util;

/// 解析一条Pinterest分享链接。
pub async fn parse(http: &Http, url: &str) -> Result<VideoInfo> {
    // pin.it 是短链
    let url = if util::host_of(url).is_some_and(|h| h == "pin.it") {
        http.resolve_redirect(url)
            .await
            .unwrap_or_else(|_| url.to_owned())
    } else {
        url.to_owned()
    };

    if crate::registry::detect(&url) != Some(crate::Source::Pinterest) {
        return Err(Error::unsupported("无效的 Pinterest 分享链接"));
    }
    let id = pin_id_from_url(&url)
        .ok_or_else(|| Error::unsupported("请提供 Pinterest 单条 Pin 链接"))?;
    if let Ok(info) = resource_api(http, &id).await {
        return Ok(info);
    }
    let page = format!("https://www.pinterest.com/pin/{id}/");
    let resp = http
        .send(Req::get(&page).header("User-Agent", ua::DESKTOP_FIXED))
        .await?;
    resp.error_for_status()?;
    let html = resp.text();
    if let Some(pin) = page_pin(&html, &id) {
        let info = build(&pin);
        if !info.is_empty() {
            return Ok(info);
        }
    }
    let canonical = meta::meta_content(&html, "og:url");
    if pin_id_from_url(&canonical).as_deref() == Some(&id) {
        if let Some(info) = meta::from_og(&html) {
            return Ok(info);
        }
    }
    Err(Error::restricted("Pinterest 没有公开这条 Pin 的媒体"))
}

async fn resource_api(http: &Http, pin_id: &str) -> Result<VideoInfo> {
    let data =
        format!(r#"{{"options":{{"id":"{pin_id}","field_set_key":"detailed"}},"context":{{}}}}"#);
    let encoded = percent_encoding::utf8_percent_encode(&data, percent_encoding::NON_ALPHANUMERIC)
        .to_string();
    let api = format!(
        "https://www.pinterest.com/resource/PinResource/get/?source_url=%2Fpin%2F{pin_id}%2F&data={encoded}"
    );

    let resp = http
        .send(
            Req::get(&api)
                .header("User-Agent", ua::pick(ua::Platform::Desktop))
                .header("Accept", "application/json")
                .header("X-Requested-With", "XMLHttpRequest")
                .referer("https://www.pinterest.com/"),
        )
        .await?;
    resp.error_for_status()?;
    let json = resp.json()?;

    let pin = util::get(&json, &["resource_response", "data"])
        .filter(|v| util::id_at(v, &["id"]) == pin_id)
        .ok_or_else(|| Error::deleted("Pinterest 没有返回这个 Pin"))?;

    let info = build(pin);
    if info.is_empty() {
        return Err(Error::bare(crate::Reason::Empty));
    }
    Ok(info)
}

fn normalize(value: Value) -> Value {
    match value {
        Value::Object(fields) => {
            let mut map = serde_json::Map::new();
            for (key, v) in fields {
                let mut name = String::with_capacity(key.len());
                for ch in key.chars() {
                    if ch.is_ascii_uppercase() {
                        if !name.is_empty() {
                            name.push('_');
                        }
                        name.push(ch.to_ascii_lowercase());
                    } else {
                        name.push(ch);
                    }
                }
                let value = normalize(v);
                if let Some(size) = name.strip_prefix("images_") {
                    map.entry("images").or_insert_with(|| serde_json::json!({}))[size] = value;
                } else {
                    map.insert(name, value);
                }
            }
            Value::Object(map)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
        other => other,
    }
}
fn matched_pin(value: &Value, id: &str) -> Option<Value> {
    let mut pending = vec![value];
    for _ in 0..20_000 {
        let value = pending.pop()?;
        match value {
            Value::Object(m) => {
                if ["id", "entityId", "entity_id"]
                    .iter()
                    .any(|k| util::id_at(value, &[k]) == id)
                    && m.keys().any(|k| {
                        k.starts_with("images")
                            || matches!(
                                k.as_str(),
                                "videos"
                                    | "storyPinData"
                                    | "story_pin_data"
                                    | "carouselData"
                                    | "carousel_data"
                            )
                    })
                {
                    return Some(normalize(value.clone()));
                }
                pending.extend(m.values());
            }
            Value::Array(rows) => pending.extend(rows),
            _ => {}
        }
    }
    None
}
fn page_pin(html: &str, id: &str) -> Option<Value> {
    let doc = scraper::Html::parse_document(html);
    for script in doc.select(&super::stickers::selector("script")) {
        let raw = script.inner_html();
        if !raw.contains(id) {
            continue;
        }
        if script.attr("type") == Some("application/json") {
            if let Ok(value) = serde_json::from_str(&raw) {
                if let Some(pin) = matched_pin(&value, id) {
                    return Some(pin);
                }
            }
        }
        for (_, call) in raw
            .match_indices("window.__PWS_RELAY_REGISTER_COMPLETED_REQUEST__(")
            .map(|(pos, m)| (pos, &raw[pos + m.len()..]))
        {
            let mut first = serde_json::Deserializer::from_str(call.trim_start())
                .into_iter::<serde::de::IgnoredAny>();
            let start = call.trim_start();
            if !matches!(first.next(), Some(Ok(_))) {
                continue;
            }
            let Some(second) = start[first.byte_offset()..].trim_start().strip_prefix(',') else {
                continue;
            };
            if let Some(Ok(value)) = serde_json::Deserializer::from_str(second.trim_start())
                .into_iter::<Value>()
                .next()
            {
                if let Some(pin) = matched_pin(&value, id) {
                    return Some(pin);
                }
            }
        }
    }
    None
}

fn slot_asset(node: &Value) -> Option<MediaAsset> {
    let v = [
        &node["video"],
        &node["videos"],
        &node["video_data_v2"],
        &node["video_data"],
        node,
    ]
    .into_iter()
    .find_map(|v| v["video_list"].as_object())
    .and_then(|m| {
        m.values().filter(|r| r["url"].is_string()).max_by_key(|r| {
            let url = r["url"].as_str().unwrap_or_default();
            (
                !url.contains(".m3u8"),
                util::u32_at(r, &["width"]),
                util::u32_at(r, &["height"]),
            )
        })
    });
    if let Some(row) = v {
        return Some(MediaAsset::new(
            AssetKind::Video,
            super::assets::cdn(row["url"].as_str()?, &["pinimg.com"]).ok()?,
        ));
    }
    let image = node.get("image").unwrap_or(node);
    let images = image["images"].as_object()?;
    let best = ["orig", "originals", "original"]
        .iter()
        .find_map(|key| images.get(*key))
        .or_else(|| images.values().max_by_key(|r| util::u32_at(r, &["width"])))?;
    let url = super::assets::cdn(best["url"].as_str()?, &["pinimg.com"]).ok()?;
    let kind = if url
        .split('?')
        .next()?
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("gif"))
    {
        AssetKind::Animation
    } else {
        AssetKind::Image
    };
    Some(MediaAsset::new(kind, url))
}

fn build(pin: &Value) -> VideoInfo {
    // 视频：video_list 里挑分辨率最高的
    let video_url = ["videos", "story_pin_data"]
        .iter()
        .find_map(|root| {
            let list = util::get(pin, &[root, "video_list"])?.as_object()?;
            list.values()
                .max_by_key(|v| util::u64_at(v, &["width"]) * util::u64_at(v, &["height"]))
                .map(|v| util::str_at(v, &["url"]))
        })
        .unwrap_or_default();

    let cover = util::first_str(
        pin,
        &[
            &["images", "orig", "url"],
            &["images", "736x", "url"],
            &["image_large_url"],
        ],
    );

    let stories = util::arr_at(pin, &["story_pin_data", "pages"]);
    let pages = if stories.is_empty() {
        util::arr_at(pin, &["carousel_data", "carousel_slots"])
    } else {
        stories
    };
    let mut assets = Vec::new();
    for page in pages {
        let blocks = util::arr_at(page, &["blocks"]);
        for block in if blocks.is_empty() {
            std::slice::from_ref(page)
        } else {
            blocks
        } {
            if let Some(asset) = slot_asset(block) {
                assets.push(asset);
            }
        }
    }
    let images = if video_url.is_empty() && !cover.is_empty() {
        vec![Image::new(cover.clone())]
    } else {
        Vec::new()
    };

    VideoInfo {
        assets,
        video_url,
        cover_url: cover,
        title: util::first_str(pin, &[&["title"], &["grid_title"], &["description"]]),
        images,
        author: Author::new(
            util::id_at(pin, &["pinner", "id"]),
            util::first_str(pin, &[&["pinner", "full_name"], &["pinner", "username"]]),
            util::str_at(pin, &["pinner", "image_medium_url"]),
        ),
        ..Default::default()
    }
}

fn pin_id_from_url(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
    let i = segs.iter().position(|s| *s == "pin")?;
    segs.get(i + 1)
        .map(|s| s.to_string())
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()) && !s.is_empty())
}

#[cfg(test)]
// 断言里比较确切的期望值是对的，浮点相等在这儿不是隐患
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_pin_id() {
        assert_eq!(
            pin_id_from_url("https://www.pinterest.com/pin/1234567890123456789/").as_deref(),
            Some("1234567890123456789")
        );
        assert_eq!(pin_id_from_url("https://www.pinterest.com/someuser/"), None);
    }

    #[test]
    fn relay_carousel_matches_requested_pin_and_preserves_mixed_order() {
        let raw = r#"<script>window.__PWS_RELAY_REGISTER_COMPLETED_REQUEST__("query",{"pins":[{"entityId":"9","images_orig":{"url":"https://i.pinimg.com/wrong.jpg"}},{"entityId":"42","carouselData":{"carouselSlots":[{"images_orig":{"url":"https://i.pinimg.com/a.jpg"}},{"videoDataV2":{"videoList":{"high":{"url":"https://v.pinimg.com/b.mp4","width":1000}}}}]}}]})</script>"#;
        let info = build(&page_pin(raw, "42").unwrap());
        assert_eq!(
            info.assets
                .iter()
                .map(|a| a.url.as_str())
                .collect::<Vec<_>>(),
            ["https://i.pinimg.com/a.jpg", "https://v.pinimg.com/b.mp4"]
        );
        assert!(page_pin(raw, "13").is_none());
    }
    #[test]
    fn picks_largest_video() {
        let pin = json!({
            "title": "标题",
            "videos": {"video_list": {
                "V_720P": {"url": "https://v/720.mp4", "width": 720, "height": 1280},
                "V_HLSV4": {"url": "https://v/playlist.m3u8", "width": 480, "height": 854}
            }},
            "images": {"orig": {"url": "https://i/orig.jpg"}},
            "pinner": {"id": 42, "username": "someone"}
        });
        let info = build(&pin);
        assert_eq!(info.video_url, "https://v/720.mp4");
        assert_eq!(info.author.uid, "42");
        assert!(info.images.is_empty());
    }

    #[test]
    fn image_pin_becomes_gallery() {
        let pin = json!({
            "grid_title": "图",
            "images": {"orig": {"url": "https://i/orig.jpg"}},
            "pinner": {"username": "u"}
        });
        let info = build(&pin);
        assert!(info.is_gallery());
        assert_eq!(info.images[0].url, "https://i/orig.jpg");
    }
}
