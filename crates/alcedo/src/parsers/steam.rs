//! Steam game pages, points shop rewards, screenshots and profile artwork.
use super::assets::{cdn, collection, digits};
use super::stickers::selector;
use crate::{
    http::{Http, Req},
    model::ContentEntry,
    util, AssetKind, Error, MediaAsset, Result, VideoInfo,
};
use scraper::Html;
use serde_json::json;
use url::Url;
const STORE: &str = "https://store.steampowered.com";
const CDN: &str = "https://shared.fastly.steamstatic.com/community_assets/images/";
async fn rewards(http: &Http, id: &str, item: bool) -> Result<VideoInfo> {
    let number = id
        .parse::<u64>()
        .map_err(|_| Error::unsupported("Steam 编号无效"))?;
    let query = if item {
        json!({"definitionids":[number],"count":1,"language":"schinese"})
    } else {
        json!({"appids":[number],"count":100,"language":"schinese"})
    };
    let mut api =
        Url::parse("https://api.steampowered.com/ILoyaltyRewardsService/QueryRewardItems/v1/")?;
    api.query_pairs_mut()
        .append_pair("input_json", &query.to_string());
    let d = http.get_json(api.as_str()).await?;
    let rows = util::arr_at(&d, &["response", "definitions"]);
    if !item {
        let entries = rows
            .iter()
            .filter(|row| util::id_at(row, &["appid"]) == id)
            .map(|r| ContentEntry {
                url: format!(
                    "{STORE}/points/shop/app/{id}/reward/{}",
                    util::id_at(r, &["defid"])
                ),
                title: util::first_str(
                    r,
                    &[
                        &["community_item_data", "item_title"],
                        &["community_item_data", "item_name"],
                    ],
                ),
            })
            .collect();
        return Ok(VideoInfo {
            is_directory: true,
            entries,
            title: format!("Steam · {id}"),
            ..Default::default()
        });
    }
    let r = rows
        .iter()
        .find(|r| util::id_at(r, &["defid"]) == id)
        .ok_or_else(|| Error::deleted("Steam 物品不存在"))?;
    let app = util::u64_at(r, &["appid"]);
    let media = &r["community_item_data"];
    let mut assets = Vec::new();
    let animated = media["animated"] == true || r["community_item_class"] == 15;
    for (key, kind) in [
        (
            if animated {
                "item_image_small"
            } else {
                "item_image_large"
            },
            if animated {
                AssetKind::Animation
            } else {
                AssetKind::Image
            },
        ),
        ("item_movie_mp4", AssetKind::Video),
        ("item_movie_webm", AssetKind::Video),
    ] {
        if let Some(file) = media[key]
            .as_str()
            .filter(|s| !s.is_empty() && !s.contains(['/', ':', '?']))
        {
            assets.push(MediaAsset::new(kind, format!("{CDN}items/{app}/{file}")));
        }
    }
    collection(
        util::first_str(media, &[&["item_title"], &["item_name"]]),
        assets,
    )
}
async fn app(http: &Http, id: &str) -> Result<VideoInfo> {
    let d = http
        .get_json(&format!("{STORE}/api/appdetails?appids={id}&l=schinese"))
        .await?;
    if d[id]["success"] != true {
        return Err(Error::deleted("Steam 游戏不存在"));
    }
    let data = &d[id]["data"];
    let mut assets = Vec::new();
    for row in util::arr_at(data, &["screenshots"]).iter().take(50) {
        let raw = util::str_at(row, &["path_full"]);
        let mut u = Url::parse(&cdn(&raw, &["steamstatic.com"])?)?;
        if let Some((stem, sz)) = u
            .path()
            .strip_suffix(".jpg")
            .and_then(|s| s.rsplit_once('.'))
        {
            if sz
                .split_once('x')
                .is_some_and(|(w, h)| digits(w, 5) && digits(h, 5))
            {
                u.set_path(&format!("{stem}.jpg"));
            }
        }
        assets.push(MediaAsset::new(AssetKind::Image, u.as_str()));
    }
    let movies = util::arr_at(data, &["movies"]);
    if let Some(movie) = movies
        .iter()
        .find(|m| m["highlight"] == true)
        .or(movies.first())
    {
        let raw = util::first_str(movie, &[&["hls_h264"], &["mp4", "max"], &["webm", "max"]]);
        if !raw.is_empty() {
            assets.push(MediaAsset::new(
                AssetKind::Video,
                cdn(&raw, &["steamstatic.com"])?,
            ));
        }
    }
    collection(util::str_at(data, &["name"]), assets)
}
async fn profile(http: &Http, section: &str, ident: &str) -> Result<VideoInfo> {
    let xml = http
        .send(
            Req::get(format!(
                "https://steamcommunity.com/{section}/{ident}/?xml=1"
            ))
            .header("Accept-Language", "en-US,en;q=0.9"),
        )
        .await?;
    xml.error_for_status()?;
    let page = xml.text();
    let field = |key: &str| {
        let start = format!("<{key}>");
        let end = format!("</{key}>");
        let raw = page.split_once(&start)?.1.split_once(&end)?.0.trim();
        Some(
            raw.strip_prefix("<![CDATA[")
                .and_then(|v| v.strip_suffix("]]>"))
                .unwrap_or(raw)
                .to_owned(),
        )
    };
    let id = field("steamID64")
        .filter(|s| s.len() == 17 && digits(s, 17))
        .ok_or_else(|| Error::restricted("Steam 没有返回公开资料"))?;
    if section == "profiles" && ident != id {
        return Err(Error::parse("Steam 用户编号不匹配"));
    }
    let mut assets = Vec::new();
    if let Some(url) = field("avatarFull").and_then(|s| cdn(&s, &["steamstatic.com"]).ok()) {
        assets.push(MediaAsset {
            kind: AssetKind::Image,
            url,
            label: "头像".into(),
        });
    }
    let equipped=http.get_json(&format!("https://api.steampowered.com/IPlayerService/GetProfileItemsEquipped/v1/?steamid={id}&language=schinese")).await;
    if let Ok(data) = equipped {
        for (key, label, still, kind) in [
            (
                "animated_avatar",
                "动态头像",
                "image_small",
                AssetKind::Animation,
            ),
            (
                "avatar_frame",
                "头像框",
                "image_small",
                AssetKind::Animation,
            ),
            (
                "profile_background",
                "个人资料背景",
                "image_large",
                AssetKind::Image,
            ),
            (
                "mini_profile_background",
                "迷你资料背景",
                "image_large",
                AssetKind::Image,
            ),
        ] {
            let item = &data["response"][key];
            for (name, kind) in [
                ("movie_mp4", AssetKind::Video),
                ("movie_webm", AssetKind::Video),
                (still, kind),
            ] {
                let Some(file) = item[name].as_str() else {
                    continue;
                };
                let parts: Vec<_> = file.split('/').collect();
                let ["items", app, file_name] = parts.as_slice() else {
                    continue;
                };
                if !digits(app, 12)
                    || !file_name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'.')
                {
                    continue;
                }
                assets.push(MediaAsset {
                    url: format!("{CDN}{file}"),
                    label: label.into(),
                    kind,
                });
                break;
            }
        }
    }
    collection(field("steamID").unwrap_or(id), assets)
}

async fn community(http: &Http, u: &Url) -> Result<VideoInfo> {
    let id = util::query_param(u.as_str(), "id")?;
    if !digits(&id, 20) {
        return Err(Error::unsupported("Steam 社区作品编号无效"));
    }
    let r = http
        .send(Req::get(u.as_str()).header("Accept-Language", "en-US,en;q=0.9"))
        .await?;
    if r.status.as_u16() == 429 {
        let response = http
            .send(
                Req::post(
                    "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/",
                )
                .form_body(format!("itemcount=1&publishedfileids%5B0%5D={id}")),
            )
            .await?;
        response.error_for_status()?;
        let data = response.json()?;
        let row = util::arr_at(&data, &["response", "publishedfiledetails"])
            .iter()
            .find(|v| util::id_at(v, &["publishedfileid"]) == id && v["result"] == 1)
            .ok_or_else(|| Error::restricted("Steam 没有公开预览"))?;
        return collection(
            util::str_at(row, &["title"]),
            vec![MediaAsset::new(
                AssetKind::Image,
                cdn(
                    &util::str_at(row, &["preview_url"]),
                    &["steamusercontent.com"],
                )?,
            )],
        );
    }
    r.error_for_status()?;
    let text = r.text();
    let (assets, embedded) = {
        let doc = Html::parse_document(&text);
        let mut assets = Vec::new();
        for node in doc.select(&selector("a[href], img[src]")) {
            let Some(raw) = node.attr("href").or_else(|| node.attr("src")) else {
                continue;
            };
            let Ok(url) = Url::parse(raw) else { continue };
            if url.host_str() != Some("images.steamusercontent.com")
                || !url.path().starts_with("/ugc/")
            {
                continue;
            }
            let mut url = Url::parse(&cdn(raw, &["images.steamusercontent.com"])?)?;
            url.set_query(None);
            if !assets.iter().any(|v: &MediaAsset| v.url == url.as_str()) {
                assets.push(MediaAsset::new(AssetKind::Image, url.as_str()));
            }
            if assets.len() == 50 {
                break;
            }
        }
        let embedded = doc
            .select(&selector("iframe[src]"))
            .filter_map(|node| node.attr("src"))
            .find(|u| crate::registry::detect(u) == Some(crate::Source::YouTube))
            .map(str::to_string);
        (assets, embedded)
    };
    if assets.is_empty() {
        if let Some(url) = embedded {
            return super::youtube::parse(http, &url).await;
        }
    }
    collection(super::meta::meta_content(&text, "og:title"), assets)
}
/// Parse one game, reward, community item or profile.
pub async fn parse(http: &Http, link: &str) -> Result<VideoInfo> {
    let mut u = Url::parse(link)?;
    if u.host_str() == Some("s.team") {
        u = Url::parse(&http.resolve_redirect(link).await?)?;
    }
    let p: Vec<_> = u.path().trim_matches('/').split('/').collect();
    match (u.host_str(), p.as_slice()) {
        (Some("store.steampowered.com"), ["app", id, ..] | ["agecheck", "app", id, ..])
            if digits(id, 12) =>
        {
            app(http, id).await
        }
        (Some("store.steampowered.com"), ["points", "shop", "app", id]) if digits(id, 12) => {
            rewards(http, id, false).await
        }
        (Some("store.steampowered.com"), ["points", .., "reward", id]) if digits(id, 12) => {
            rewards(http, id, true).await
        }
        (Some("store.steampowered.com"), ["points", "profile", id])
            if id.len() == 17 && digits(id, 17) =>
        {
            profile(http, "profiles", id).await
        }
        (
            Some("steamcommunity.com" | "www.steamcommunity.com"),
            [section @ ("id" | "profiles"), id],
        ) if super::stickers::identifier(id, 32) => profile(http, section, id).await,
        (
            Some("steamcommunity.com" | "www.steamcommunity.com"),
            ["sharedfiles" | "workshop", "filedetails"],
        ) => community(http, &u).await,
        _ => Err(Error::unsupported("请提供 Steam 游戏、奖励或社区作品链接")),
    }
}
