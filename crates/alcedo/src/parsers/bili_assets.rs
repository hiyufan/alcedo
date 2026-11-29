//! Bilibili public profile decorations and digital collection cards.
use super::assets::{cdn, collection, digits};
use crate::{
    http::{Http, Req},
    util, AssetKind, Error, MediaAsset, Result, VideoInfo,
};
use serde_json::Value;
const SUIT: &str = "/h5/mall/suit/detail";
const CARD: &str = "/h5/mall/digital-card/home";
pub(crate) fn matches(u: &url::Url) -> bool {
    matches!(
        u.host_str(),
        Some("www.bilibili.com" | "m.bilibili.com" | "bilibili.com")
    ) && matches!(u.path().trim_end_matches('/'), SUIT | CARD)
}
fn add(assets: &mut Vec<MediaAsset>, raw: &str, kind: AssetKind, label: &str) -> Result<()> {
    if raw.is_empty() {
        return Ok(());
    }
    let url = cdn(
        &raw.replacen("http:", "https:", 1),
        &[
            "hdslb.com",
            "bilivideo.com",
            "upos-hz-mirrorakam.akamaized.net",
        ],
    )?;
    if !assets.iter().any(|v| v.url == url) {
        assets.push(MediaAsset {
            url,
            label: label.into(),
            kind,
        });
    }
    Ok(())
}
fn properties(assets: &mut Vec<MediaAsset>, row: &Value) -> Result<()> {
    for key in [
        "head_myself_mp4_bg",
        "head_myself_bg",
        "head_myself_squared_bg",
        "head_bg",
        "head_tab_bg",
        "image",
        "image_cover",
        "image_preview",
        "image_enhance",
        "image_ani",
        "image_ani_cut",
        "image_animate",
        "image_gif",
    ] {
        let Some(raw) = row["properties"][key].as_str() else {
            continue;
        };
        let ext = raw
            .split('?')
            .next()
            .unwrap_or(raw)
            .rsplit('.')
            .next()
            .unwrap_or("");
        let kind = match ext {
            "mp4" | "webm" => AssetKind::Video,
            "gif" | "pag" | "svga" => AssetKind::Animation,
            "bin" if key.starts_with("image_ani") => AssetKind::Animation,
            "jpg" | "jpeg" | "png" | "webp" => AssetKind::Image,
            _ => continue,
        };
        add(
            assets,
            raw,
            kind,
            &format!("{} · {key}", util::str_at(row, &["name"])),
        )?;
    }
    Ok(())
}
/// Resolve a selected suit or collection, checking the returned item identity.
pub async fn parse(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = url::Url::parse(link)?;
    let suit = u.path().trim_end_matches('/') == SUIT;
    let get = |key| {
        util::query_param(link, key).and_then(|v| {
            if digits(&v, 20) {
                Ok(v)
            } else {
                Err(Error::unsupported("B站素材编号无效"))
            }
        })
    };
    let id = get(if suit { "id" } else { "lottery_id" })?;
    let api = if suit {
        format!("https://api.bilibili.com/x/garb/v2/mall/suit/detail?item_id={id}&part=suit")
    } else {
        format!(
            "https://api.bilibili.com/x/vas/dlc_act/lottery_home_detail?act_id={}&lottery_id={id}",
            get("act_id")?
        )
    };
    let r = http
        .send(Req::get(api).referer("https://www.bilibili.com/"))
        .await?;
    r.error_for_status()?;
    let reply = r.json()?;
    if reply["code"] != 0 {
        return Err(Error::restricted("B站未公开这份素材"));
    }
    let d = &reply["data"];
    let mut assets = Vec::new();
    let title = if suit {
        let item = d.get("item").unwrap_or(d);
        if util::id_at(item, &["item_id"]) != id {
            return Err(Error::parse("装扮编号不匹配"));
        }
        properties(&mut assets, item)?;
        for rows in d["suit_items"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
        {
            for row in util::arr_at(rows, &[]) {
                properties(&mut assets, row)?;
                for child in util::arr_at(row, &["items"]) {
                    properties(&mut assets, child)?;
                }
            }
        }
        util::str_at(item, &["name"])
    } else {
        if util::id_at(d, &["lottery_id"]) != id {
            return Err(Error::parse("收藏集编号不匹配"));
        }
        for row in util::arr_at(d, &["item_list"]) {
            let card = &row["card_info"];
            let name = util::str_at(card, &["card_name"]);
            add(
                &mut assets,
                &util::str_at(card, &["card_img"]),
                AssetKind::Image,
                &name,
            )?;
            add(
                &mut assets,
                &util::str_at(card, &["video_list", "0"]),
                AssetKind::Video,
                &name,
            )?;
        }
        util::str_at(d, &["name"])
    };
    let mut info = collection(title, assets)?;
    info.set_header("Referer", "https://www.bilibili.com/");
    Ok(info)
}
