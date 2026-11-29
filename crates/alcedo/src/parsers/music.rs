//! Public music artwork. Audio previews are not cover art.
mod netease_guest;
mod qq_artwork;
use super::assets::{cdn, collection, digits};
use super::stickers::{identifier, selector};
use crate::{
    http::{Http, Req},
    model::ContentEntry,
    util, AssetKind, Error, MediaAsset, Result, VideoInfo,
};
use scraper::Html;
use serde_json::{json, Value};
use url::Url;

async fn expand(http: &Http, link: &str, short: &[&str]) -> Result<Url> {
    let u = Url::parse(link)?;
    if u.host_str().is_some_and(|h| short.contains(&h)) {
        Ok(Url::parse(&http.resolve_redirect(link).await?)?)
    } else {
        Ok(u)
    }
}
fn query(u: &Url, key: &str) -> Option<String> {
    u.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}
fn image(url: String) -> MediaAsset {
    MediaAsset::new(AssetKind::Image, url)
}

/// Resolve NetEase song, album and playlist covers.
pub async fn netease(http: &Http, link: &str) -> Result<VideoInfo> {
    let mut u = expand(http, link, &["163cn.tv"]).await?;
    if !u
        .host_str()
        .is_some_and(|h| h == "music.163.com" || h.ends_with(".music.163.com"))
    {
        return Err(Error::unsupported("非网易云音乐作品链接"));
    }
    if let Some(hash) = u.fragment().filter(|s| s.starts_with('/')) {
        u = u.join(hash)?;
    }
    let path = u.path().trim_matches('/').trim_start_matches("m/");
    let mut parts = path.split('/');
    let kind = parts.next().unwrap_or_default();
    let id = parts
        .next()
        .map(str::to_owned)
        .or_else(|| query(&u, "id"))
        .filter(|s| digits(s, 20))
        .ok_or_else(|| Error::unsupported("音乐作品编号无效"))?;
    let api = match kind {
        "song" => format!("song/detail?ids=%5B{id}%5D"),
        "album" => format!("v1/album/{id}"),
        "playlist" => format!("v6/playlist/detail?id={id}&n=0"),
        _ => return Err(Error::unsupported("请提供歌曲、专辑或歌单链接")),
    };
    let data = http
        .get_json(&format!("https://music.163.com/api/{api}"))
        .await?;
    let (detail, cover) = match kind {
        "song" => (&data["songs"][0], &data["songs"][0]["album"]["picUrl"]),
        "album" => (&data["album"], &data["album"]["picUrl"]),
        _ => (&data["playlist"], &data["playlist"]["coverImgUrl"]),
    };
    let src = cover
        .as_str()
        .ok_or_else(|| Error::restricted("网易云未提供这条作品的封面"))?;
    let mut raw = Url::parse(src)?;
    raw.set_query(None);
    raw.set_fragment(None);
    let url = cdn(
        &raw.as_str().replacen("http:", "https:", 1),
        &["music.126.net"],
    )?;
    if util::id_at(detail, &["id"]) != id {
        return Err(Error::parse("网易云作品编号不匹配"));
    }
    let mut assets = vec![image(url)];
    let song = match kind {
        "song" => id,
        "album" => util::id_at(&data, &["songs", "0", "id"]),
        _ => String::new(),
    };
    if digits(&song, 20) {
        if let Ok(Some(url)) = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            netease_guest::motion(http, &song),
        )
        .await
        {
            assets.push(MediaAsset {
                kind: AssetKind::Video,
                url,
                label: "动态封面".into(),
            });
        }
    }
    collection(util::str_at(detail, &["name"]), assets)
}

/// Read the canonical QQ Music artwork page, including app share links.
pub async fn qq(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = expand(http, link, &["c6.y.qq.com", "c.y.qq.com"]).await?;
    if !u
        .host_str()
        .is_some_and(|h| h == "y.qq.com" || h.ends_with(".y.qq.com"))
    {
        return Err(Error::unsupported("无效的 QQ 音乐链接"));
    }
    let p: Vec<_> = u.path().trim_matches('/').split('/').collect();
    let (kind, id) = match p.as_slice() {
        ["n", "ryqq" | "ryqq_v2" | "yqq", kind, id] => {
            (*kind, id.trim_end_matches(".html").to_owned())
        }
        [.., file] => {
            let (kind, keys): (&str, &[&str]) = match *file {
                "song.html" | "playsong.html" => ("song", &["songmid", "songid", "id"]),
                "album.html" => ("album", &["albummid", "albumid", "id"]),
                "taoge.html" | "playlist.html" => ("playlist", &["id", "disstid"]),
                _ => return Err(Error::unsupported("未知 QQ 音乐页面")),
            };
            (
                kind,
                keys.iter().find_map(|k| query(&u, k)).unwrap_or_default(),
            )
        }
        [] => return Err(Error::unsupported("缺少作品编号")),
    };
    let kind = match kind {
        "song" | "songDetail" => "songDetail",
        "album" | "albumDetail" => "albumDetail",
        "playlist" => "playlist",
        _ => return Err(Error::unsupported("未知音乐作品类型")),
    };
    if !identifier(&id, 64) {
        return Err(Error::unsupported("音乐作品编号无效"));
    }
    let response = http
        .send(
            Req::get(format!("https://y.qq.com/n/ryqq_v2/{kind}/{id}"))
                .referer("https://y.qq.com/")
                .header("User-Agent", crate::http::ua::DESKTOP_FIXED),
        )
        .await?;
    response.error_for_status()?;
    let doc = response.text();
    let raw = super::meta::meta_content(&doc, "og:image").replacen("http:", "https:", 1);
    let url = cdn(&raw, &["y.gtimg.cn", "y.qq.com"])?;
    let (cover, motion) = tokio::join!(
        qq_artwork::original(http, &url),
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            qq_artwork::motion(http, kind, &id, &doc, &url)
        )
    );
    let mut assets = vec![image(cover)];
    if let Ok(Ok(mut variants)) = motion {
        assets.append(&mut variants);
    }
    collection(super::meta::meta_content(&doc, "og:title"), assets)
}

/// Read Apple Music static artwork and editorial video artwork.
pub async fn apple(http: &Http, link: &str) -> Result<VideoInfo> {
    let mut u = Url::parse(link)?;
    let parts: Vec<_> = u.path().trim_matches('/').split('/').collect();
    let ([region, kind, id] | [region, kind, _, id]) = parts.as_slice() else {
        return Err(Error::unsupported("请提供 Apple Music 作品链接"));
    };
    if u.host_str() != Some("music.apple.com")
        || region.len() != 2
        || !region.bytes().all(|b| b.is_ascii_alphabetic())
        || !matches!(*kind, "album" | "song" | "playlist")
        || !(digits(id, 20)
            || (*kind == "playlist" && id.strip_prefix("pl.").is_some_and(|v| identifier(v, 100))))
    {
        return Err(Error::unsupported("Apple Music 作品编号无效"));
    }
    let (kind, region, id) = (kind.to_string(), region.to_string(), id.to_string());
    u.set_query(None);
    u.set_fragment(None);
    let response = http.send(Req::get(u.as_str())).await?;
    response.error_for_status()?;
    let landing = Url::parse(&response.url)?;
    let actual = landing
        .path_segments()
        .and_then(|mut parts| parts.rfind(|s| !s.is_empty()));
    if landing.host_str() == Some("music.apple.com") && actual == Some(id.as_str()) {
        if let Ok(info) = apple_header(&response.text()) {
            return Ok(info);
        }
    }
    if kind == "playlist" {
        return Err(Error::restricted("该地区未公开这份 Apple Music 歌单"));
    }
    let data = http
        .get_json(&format!(
            "https://itunes.apple.com/lookup?id={id}&country={region}"
        ))
        .await?;
    let (field, title) = if kind == "song" {
        ("trackId", "trackName")
    } else {
        ("collectionId", "collectionName")
    };
    let item = util::arr_at(&data, &["results"])
        .iter()
        .find(|v| util::id_at(v, &[field]) == id)
        .ok_or_else(|| Error::restricted("该地区未公开这条 Apple Music 作品"))?;
    let original = cdn(&util::str_at(item, &["artworkUrl100"]), &["mzstatic.com"])?;
    let large = original.replace("/100x100bb.", "/3000x3000bb.");
    let url = if large != original
        && http.send(Req::head(&large)).await.is_ok_and(|r| {
            r.status.is_success()
                && r.header("content-type")
                    .is_some_and(|v| v.starts_with("image/"))
        }) {
        large
    } else {
        original
    };
    collection(util::str_at(item, &[title]), vec![image(url)])
}
fn apple_header(text: &str) -> Result<VideoInfo> {
    let doc = Html::parse_document(text);
    let script = doc
        .select(&selector("#serialized-server-data"))
        .next()
        .ok_or_else(|| Error::parse("Apple Music 页面没有封面数据"))?;
    let data: Value = serde_json::from_str(&script.inner_html())
        .map_err(|_| Error::parse("Apple Music 的结构化数据无效"))?;
    let header = util::arr_at(&data, &["data"])
        .iter()
        .flat_map(|r| util::arr_at(r, &["data", "sections"]))
        .filter(|s| {
            matches!(
                s["itemKind"].as_str(),
                Some("containerDetailHeaderLockup" | "songDetailHeader")
            )
        })
        .flat_map(|s| util::arr_at(s, &["items"]))
        .find(|i| i.get("artwork").is_some() && i.get("title").is_some())
        .ok_or_else(Error::empty)?;
    let art = header["artwork"]
        .get("dictionary")
        .unwrap_or(&header["artwork"]);
    let mut cover = util::str_at(art, &["url"]);
    for (field, token) in [("width", "{w}"), ("height", "{h}")] {
        let size = art[field].as_u64().filter(|n| *n > 0).unwrap_or(3000);
        cover = cover.replace(token, &size.to_string());
    }
    let mut assets = vec![image(cdn(&cover.replace("{f}", "jpg"), &["mzstatic.com"])?)];
    for key in ["videoArtwork", "tallVideoArtwork"] {
        for (label, row) in header[key]["dictionary"].as_object().into_iter().flatten() {
            if let Some(raw) = row["video"].as_str() {
                assets.push(MediaAsset {
                    kind: AssetKind::Video,
                    url: cdn(raw, &["itunes.apple.com"])?,
                    label: label.clone(),
                });
            }
        }
    }
    collection(util::str_at(header, &["title"]), assets)
}

const HUAWEI: &str = "https://portal-drcn.music.dbankcloud.cn";
fn hw_picture(item: &Value, key: &str) -> Option<String> {
    item["picture"][key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}
fn huawei_target(route: &Url) -> Result<(&str, String, u32)> {
    let kind = route
        .path()
        .trim_end_matches('/')
        .strip_prefix("/musicshare")
        .ok_or_else(|| Error::unsupported("无效的华为音乐路由"))?;
    let id = matches!(kind, "/4" | "/5")
        .then(|| query(route, "listid"))
        .flatten()
        .or_else(|| query(route, "id"))
        .ok_or_else(|| Error::unsupported("作品编号缺失"))?;
    if id.len() > 64
        || id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(Error::unsupported("作品编号无效"));
    }
    let start = query(route, "start")
        .unwrap_or_else(|| "0".into())
        .parse::<u32>()
        .ok()
        .filter(|v| *v <= 10000)
        .ok_or_else(|| Error::unsupported("页码无效"))?;
    Ok((kind, id, start))
}
/// Resolve Huawei music shares, preserving distinct album and playlist identities.
pub async fn huawei(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = expand(http, link, &["url.cloud.huawei.com"]).await?;
    if !matches!(
        u.host_str(),
        Some(
            "portal-drcn.music.dbankcloud.cn"
                | "portal-drcn.music.cloud.huawei.com"
                | "api-drcn.music.hicloud.com"
                | "portal-drcn.music.hicloud.com"
        )
    ) {
        return Err(Error::unsupported("不是华为音乐页面"));
    }
    if !matches!(
        u.path(),
        "/music-apph5-service/h5/"
            | "/music-apph5-service/musich5/"
            | "/music-apph5-service/h5/index.html"
            | "/music-apph5-service/musich5/index.html"
    ) {
        return Err(Error::unsupported("请提供华为音乐分享页面"));
    }
    let route = Url::parse(HUAWEI)?.join(u.fragment().unwrap_or(""))?;
    let (kind, id, start) = huawei_target(&route)?;
    let (d, field, inner, songs) = match kind {
        "" | "/1" => {
            let api=format!("{HUAWEI}/music-metacontent-service/v1/service/song/detail/bysongcode?songCode={id}");
            (http.get_json(&api).await?, "songInfo", "", "")
        }
        "/2" => {
            let api=format!("{HUAWEI}/music-odpapp-service/v2/service/album/detail/byalbumcode?contentCode={id}&contentType=2&start=0&limit=20");
            (
                http.get_json(&api).await?,
                "albumInfoEx",
                "albumInfo",
                "songSimpleInfos",
            )
        }
        "/4" | "/5" => {
            let api = format!(
                "{HUAWEI}/music-operation-service/v2/service/musiclist/detail/bymusiclistid"
            );
            let r = http
                .send(Req::post(api).json_body(&json!({"musicListID":id,"start":start,"limit":20})))
                .await?;
            r.error_for_status()?;
            (
                r.json()?,
                "musicListInfoEx",
                "musicListDetail",
                "songSimpleInfos",
            )
        }
        _ => return Err(Error::unsupported("无效的音乐作品类型")),
    };
    if d["result"]["resultCode"] != "000000" {
        return Err(Error::restricted("华为音乐未公开这条作品"));
    }
    let group = &d[field];
    let item = if inner.is_empty() {
        group
    } else {
        &group[inner]
    };
    if item["contentID"] != id {
        return Err(Error::restricted("华为音乐没有返回请求的作品"));
    }
    let title = util::str_at(item, &["contentName"]);
    let rows = util::arr_at(group, &[songs]);
    if matches!(kind, "/4" | "/5") {
        return Ok(huawei_directory(item, rows, &id, start, title));
    }
    let hosts = [
        "contentcenter-drcn.dbankcdn.cn",
        "ccimg-drcn.dbankcdn.cn",
        "image.tingmall.com",
    ];
    let cover = ["bigImgURL", "middleImgURL", "smallImgURL"]
        .iter()
        .find_map(|key| hw_picture(item, key))
        .ok_or_else(Error::empty)?;
    let mut assets = vec![image(cdn(&cover, &hosts)?)];
    let motion = hw_picture(item, "dynamicImgURL").or_else(|| {
        rows.iter()
            .filter(|s| s["albumID"] == id && hw_picture(s, "bigImgURL") == Some(cover.clone()))
            .find_map(|s| hw_picture(s, "dynamicImgURL"))
    });
    if let Some(raw) = motion {
        assets.push(MediaAsset::new(AssetKind::Animation, cdn(&raw, &hosts)?));
    }
    collection(title, assets)
}

fn huawei_directory(
    item: &Value,
    rows: &[Value],
    id: &str,
    start: u32,
    title: String,
) -> VideoInfo {
    let page = format!("{HUAWEI}/music-apph5-service/h5/index.html#/musicshare");
    let entries = rows
        .iter()
        .filter_map(|s| {
            let code = s["contentID"].as_str()?;
            Some(ContentEntry {
                url: format!("{page}/1?id={code}"),
                title: util::str_at(s, &["contentName"]),
            })
        })
        .collect();
    let total = util::u32_at(item, &["totalCount"]);
    let next_page_url =
        if rows.len() == 20 && start + 20 <= 10000 && (total == 0 || start + 20 < total) {
            format!("{page}/4?id={id}&start={}", start + 20)
        } else {
            String::new()
        };
    VideoInfo {
        title,
        is_directory: true,
        entries,
        next_page_url,
        ..Default::default()
    }
}
