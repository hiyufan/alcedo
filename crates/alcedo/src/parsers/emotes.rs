//! Public emote and sticker catalogs.
use super::assets::{cdn, collection, digits};
use crate::http::Http;
use crate::{util, AssetKind, Error, MediaAsset, Result, VideoInfo};
use serde_json::Value;

fn parts(url: &url::Url) -> Vec<&str> {
    url.path().trim_matches('/').split('/').collect()
}
fn bounded(rows: &[Value]) -> Result<&[Value]> {
    if rows.len() > 200 {
        Err(Error::restricted("表情集合超过 200 项"))
    } else {
        Ok(rows)
    }
}
fn hex_id(s: &str) -> bool {
    s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn seven_id(s: &str) -> bool {
    hex_id(s)
        || (s.len() == 26
            && s.bytes()
                .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b)))
}
fn seven_asset(row: &Value) -> Result<MediaAsset> {
    let d = row.get("data").unwrap_or(row);
    let animated = d["animated"] == true;
    let file = util::arr_at(d, &["host", "files"])
        .iter()
        .filter(|v| v["format"] == "WEBP" || (!animated && v["format"] == "PNG"))
        .max_by_key(|v| {
            (
                util::u32_at(v, &["width"]),
                util::u32_at(v, &["height"]),
                v["format"] == "PNG",
            )
        })
        .ok_or_else(Error::empty)?;
    let name = util::str_at(file, &["name"]);
    if name.contains('/') || name.contains("..") {
        return Err(Error::parse("7TV 文件名无效"));
    }
    Ok(MediaAsset {
        kind: if animated {
            AssetKind::Animation
        } else {
            AssetKind::Image
        },
        url: cdn(
            &format!("{}/{name}", util::str_at(d, &["host", "url"])),
            &["cdn.7tv.app"],
        )?,
        label: util::str_at(d, &["name"]),
    })
}

/// Parse a 7TV emote or set.
pub async fn seven(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = url::Url::parse(link)?;
    let p = parts(&u);
    let (kind, id) = match p.as_slice() {
        ["emotes", id] if seven_id(id) => ("emotes", *id),
        ["sets" | "emote-sets", id] if seven_id(id) || *id == "global" => ("emote-sets", *id),
        _ => return Err(Error::unsupported("请提供 7TV 表情或集合链接")),
    };
    let d = http
        .get_json(&format!("https://7tv.io/v3/{kind}/{id}"))
        .await?;
    let assets = if kind == "emotes" {
        if d["id"] != id {
            return Err(Error::parse("7TV 编号不匹配"));
        }
        vec![seven_asset(&d)?]
    } else {
        bounded(util::arr_at(&d, &["emotes"]))?
            .iter()
            .map(seven_asset)
            .collect::<Result<_>>()?
    };
    collection(util::str_at(&d, &["name"]), assets)
}

fn bttv_asset(d: &Value) -> Result<MediaAsset> {
    let id = util::str_at(d, &["id"]);
    if !hex_id(&id) || !matches!(d["imageType"].as_str(), Some("png" | "gif" | "webp")) {
        return Err(Error::parse("BTTV 表情数据无效"));
    }
    Ok(MediaAsset {
        label: util::str_at(d, &["code"]),
        kind: if d["animated"] == true || d["imageType"] == "gif" {
            AssetKind::Animation
        } else {
            AssetKind::Image
        },
        url: format!("https://cdn.betterttv.net/emote/{id}/3x"),
    })
}

/// Parse a BetterTTV emote or global catalog.
pub async fn bttv(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = url::Url::parse(link)?;
    let p = parts(&u);
    let ["emotes", id] = p.as_slice() else {
        return Err(Error::unsupported("请提供 BTTV 表情链接"));
    };
    let global = "https://api.betterttv.net/3/cached/emotes/global";
    if *id == "global" {
        let d = http.get_json(global).await?;
        return collection(
            "BTTV".into(),
            bounded(util::arr_at(&d, &[]))?
                .iter()
                .map(bttv_asset)
                .collect::<Result<_>>()?,
        );
    }
    if !hex_id(id) {
        return Err(Error::unsupported("BTTV 编号无效"));
    }
    let response = http
        .send(crate::http::Req::get(format!(
            "https://api.betterttv.net/3/emotes/{id}"
        )))
        .await?;
    let d = if matches!(response.status.as_u16(), 403 | 404) {
        let list = http.get_json(global).await?;
        util::arr_at(&list, &[])
            .iter()
            .find(|v| v["id"] == **id)
            .cloned()
            .ok_or_else(|| Error::restricted("表情未公开"))?
    } else {
        response.error_for_status()?;
        response.json()?
    };
    if d["id"] != **id {
        return Err(Error::parse("BTTV 编号不匹配"));
    }
    collection(util::str_at(&d, &["code"]), vec![bttv_asset(&d)?])
}

fn ffz_asset(row: &Value) -> Result<MediaAsset> {
    let variants = row["animated"].as_object().filter(|m| !m.is_empty());
    let files = variants
        .or_else(|| row["urls"].as_object())
        .ok_or_else(Error::empty)?;
    let raw = files
        .iter()
        .filter_map(|(k, v)| Some((k.parse::<u16>().ok()?, v.as_str()?)))
        .max_by_key(|(k, _)| *k)
        .ok_or_else(Error::empty)?
        .1;
    Ok(MediaAsset {
        kind: if variants.is_some() {
            AssetKind::Animation
        } else {
            AssetKind::Image
        },
        url: cdn(raw, &["cdn.frankerfacez.com"])?,
        label: util::str_at(row, &["name"]),
    })
}

/// Parse a FrankerFaceZ emote or set.
pub async fn ffz(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = url::Url::parse(link)?;
    let p = parts(&u);
    let [kind, slug] = p.as_slice() else {
        return Err(Error::unsupported("请提供 FFZ 表情链接"));
    };
    let id = slug.split('-').next().unwrap_or_default();
    let endpoint = match *kind {
        "emoticon" if digits(id, 13) => "emote",
        "set" if id == "global" || digits(id, 13) => "set",
        _ => return Err(Error::unsupported("FFZ 编号无效")),
    };
    let d = http
        .get_json(&format!("https://api.frankerfacez.com/v1/{endpoint}/{id}"))
        .await?;
    let mut assets = Vec::new();
    if endpoint == "emote" {
        if util::id_at(&d, &["emote", "id"]) != id {
            return Err(Error::parse("FFZ 编号不匹配"));
        }
        assets.push(ffz_asset(&d["emote"])?);
    } else {
        let groups: Vec<_> = d["sets"]
            .as_object()
            .map_or_else(|| vec![&d["set"]], |m| m.values().collect());
        for group in groups {
            for row in util::arr_at(group, &["emoticons"]) {
                if assets.len() == 200 {
                    return Err(Error::restricted("集合超过 200 项"));
                }
                assets.push(ffz_asset(row)?);
            }
        }
    }
    collection("FrankerFaceZ".into(), assets)
}
