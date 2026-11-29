//! Public Pixiv artwork, novels, artist directories and Sketch posts.
mod catalog;
use super::assets::{cdn, collection, digits};
use super::stickers::identifier;
use crate::{
    http::{Http, Req},
    model::{ContentEntry, TextDocument},
    util, AssetKind, Author, Error, MediaAsset, Result, VideoInfo,
};
use serde_json::Value;
use url::Url;

const ROOT: &str = "https://www.pixiv.net";
const SKETCH: &str = "https://sketch.pixiv.net";
async fn api(http: &Http, path: &str) -> Result<Value> {
    let r = http
        .send(Req::get(format!("{ROOT}{path}")).referer("https://www.pixiv.net/"))
        .await?;
    r.error_for_status()?;
    let mut data = r.json()?;
    if data["error"] != false {
        return Err(Error::restricted("Pixiv 没有公开这条内容"));
    }
    Ok(data["body"].take())
}
fn accessible(body: &Value) -> Result<()> {
    if ["xRestrict", "restrict"]
        .iter()
        .any(|k| util::i64_at(body, &[k]) != 0)
    {
        return Err(Error::restricted("作者或平台限制了此作品"));
    }
    Ok(())
}
fn asset(raw: &str, kind: AssetKind) -> Result<MediaAsset> {
    Ok(MediaAsset::new(kind, cdn(raw, &["i.pximg.net"])?))
}
fn entry(kind: &str, id: &str, title: &str) -> ContentEntry {
    let path = match kind {
        "novels" => format!("novel/show.php?id={id}"),
        "collections" => format!("collections/{id}"),
        "novel_series" => format!("novel/series/{id}"),
        _ => format!("artworks/{id}"),
    };
    ContentEntry {
        url: format!("{ROOT}/{path}"),
        title: if title.is_empty() {
            id.into()
        } else {
            title.into()
        },
    }
}
fn page_number(u: &Url) -> Result<usize> {
    u.query_pairs()
        .find(|(k, _)| k == "p")
        .map_or(Ok(1), |(_, v)| {
            v.parse::<usize>()
                .ok()
                .filter(|i| (1..=1000).contains(i))
                .ok_or_else(|| Error::unsupported("目录页码无效"))
        })
}
fn next_page(u: &Url, page: usize) -> String {
    let mut v = u.clone();
    v.set_query(None);
    v.query_pairs_mut()
        .extend_pairs(u.query_pairs().filter(|(k, _)| k != "p"))
        .append_pair("p", &(page + 1).to_string());
    v.into()
}
async fn author_directory(http: &Http, u: &Url, id: &str, section: &str) -> Result<VideoInfo> {
    let page = page_number(u)?;
    let body = api(http, &format!("/ajax/user/{id}/profile/all")).await?;
    let fields: &[&str] = match section {
        "novels" => &["novels"],
        "collections" => &["collectionIds"],
        "manga" => &["manga"],
        "illustrations" => &["illusts"],
        "artworks" => &["manga", "illusts"],
        _ => return Err(Error::unsupported("未知目录")),
    };
    let mut ids = Vec::new();
    for field in fields {
        if let Some(m) = body[*field].as_object() {
            ids.extend(m.keys().filter_map(|v| v.parse::<u64>().ok()));
        } else {
            ids.extend(
                util::arr_at(&body, &[field])
                    .iter()
                    .filter_map(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())),
            );
        }
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.dedup();
    let more = page * 30 < ids.len();
    let entries = ids
        .into_iter()
        .skip((page - 1) * 30)
        .take(30)
        .map(|i| entry(section, &i.to_string(), ""))
        .collect();
    Ok(VideoInfo {
        title: format!("Pixiv · {id}"),
        is_directory: true,
        entries,
        next_page_url: if more {
            next_page(u, page)
        } else {
            String::new()
        },
        ..Default::default()
    })
}
async fn novel(http: &Http, id: &str) -> Result<VideoInfo> {
    let body = api(http, &format!("/ajax/novel/{id}")).await?;
    accessible(&body)?;
    if util::id_at(&body, &["id"]) != id {
        return Err(Error::parse("小说编号不匹配"));
    }
    let text = body["content"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1_000_000)
        .ok_or_else(Error::empty)?;
    let title = util::str_at(&body, &["title"]);
    let mut assets = Vec::new();
    if let Some(cover) = body["coverUrl"].as_str().filter(|s| !s.is_empty()) {
        assets.push(asset(cover, AssetKind::Image)?);
    }
    for row in body["textEmbeddedImages"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
    {
        if let Some(u) = row["urls"]["original"].as_str() {
            assets.push(asset(u, AssetKind::Image)?);
        }
    }
    let mut entries = Vec::new();
    for tail in text.split("[pixivimage:").skip(1) {
        let Some((reference, _)) = tail.split_once(']') else {
            continue;
        };
        let work = reference.split_once('-').map_or(reference, |(id, _)| id);
        if digits(work, 20) {
            let reference = entry("artworks", work, "");
            if !entries.contains(&reference) {
                entries.push(reference);
            }
        }
        if entries.len() == 500 {
            break;
        }
    }
    Ok(VideoInfo {
        entries,
        cover_url: body["coverUrl"].as_str().unwrap_or_default().into(),
        author: Author::new(
            util::id_at(&body, &["userId"]),
            util::str_at(&body, &["userName"]),
            "",
        ),
        documents: vec![TextDocument {
            title: title.clone(),
            text: text.into(),
        }],
        title,
        assets,
        ..Default::default()
    })
}
async fn artwork(http: &Http, ref_id: &str, unlisted: bool) -> Result<VideoInfo> {
    let route = if unlisted {
        format!("unlisted/{ref_id}")
    } else {
        ref_id.into()
    };
    let prefix = format!("/ajax/illust/{route}");
    let body = api(http, &prefix).await?;
    accessible(&body)?;
    let id = util::first_id(&body, &[&["illustId"], &["id"]]);
    if !digits(&id, 20) || (!unlisted && id != ref_id) {
        return Err(Error::parse("Pixiv 作品编号不匹配"));
    }
    let original = body["urls"]["original"]
        .as_str()
        .ok_or_else(|| Error::restricted("Pixiv 未公开原图"))?;
    let mut assets = Vec::new();
    let mut frames = Vec::new();
    if body["illustType"] == 2 {
        let meta = api(http, &format!("{prefix}/ugoira_meta")).await?;
        let zip = util::first_str(&meta, &[&["originalSrc"], &["src"]]);
        if !zip.contains(&format!("/{id}_ugoira")) {
            return Err(Error::parse("动画帧包编号不匹配"));
        }
        assets.push(asset(&zip, AssetKind::File)?);
        let rows = util::arr_at(&meta, &["frames"]);
        if rows.is_empty() || rows.len() > 10_000 {
            return Err(Error::parse("动画帧数无效"));
        }
        let mut names = std::collections::HashSet::new();
        let mut duration = 0u64;
        for f in rows {
            let name = util::str_at(f, &["file"]);
            let delay = util::u32_at(f, &["delay"]);
            duration += u64::from(delay);
            if !name.split_once('.').is_some_and(|(n, ext)| {
                n.len() == 6 && digits(n, 6) && matches!(ext, "jpg" | "jpeg" | "png" | "gif")
            }) || !names.insert(name.clone())
                || !(1..=60_000).contains(&delay)
                || duration > 600_000
            {
                return Err(Error::parse("动画帧时序无效"));
            }
            frames.push(crate::model::AnimationFrame { file: name, delay });
        }
        assets.push(asset(original, AssetKind::Image)?);
    } else {
        let n = util::u32_at(&body, &["pageCount"]);
        if !(1..=500).contains(&n) {
            return Err(Error::parse("Pixiv 页数无效"));
        }
        if n == 1 {
            assets.push(asset(original, AssetKind::Image)?);
        } else {
            let pages = api(http, &format!("{prefix}/pages")).await?;
            if util::arr_at(&pages, &[]).len() != n as usize {
                return Err(Error::parse("Pixiv 图集不完整"));
            }
            for p in util::arr_at(&pages, &[]) {
                assets.push(asset(
                    &util::str_at(p, &["urls", "original"]),
                    AssetKind::Image,
                )?);
            }
        }
    }
    let mut info = collection(util::str_at(&body, &["title"]), assets)?;
    for a in info.assets.iter().filter(|a| a.kind == AssetKind::Image) {
        let matched = Url::parse(&a.url)
            .ok()
            .and_then(|u| u.path_segments()?.next_back().map(str::to_owned))
            .is_some_and(|f| {
                f.strip_prefix(&id).is_some_and(|rest| {
                    rest.starts_with("_p") || rest.starts_with("_ugoira") || rest.starts_with('-')
                })
            });
        if !matched {
            return Err(Error::parse("原图与作品编号不匹配"));
        }
    }
    info.animation_frames = frames;
    info.author = Author::new(
        util::id_at(&body, &["userId"]),
        util::str_at(&body, &["userName"]),
        "",
    );
    Ok(info)
}

async fn media_file(http: &Http, u: &Url) -> Result<VideoInfo> {
    let name = u
        .path_segments()
        .and_then(|mut p| p.next_back())
        .unwrap_or_default();
    if let Some((id, rest)) = name.split_once("_ugoira") {
        if digits(id, 20)
            && rest
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("zip"))
        {
            let info = artwork(http, id, false).await?;
            if info.assets.iter().any(|a| a.url == u.as_str()) {
                return Ok(info);
            }
            return Err(Error::unsupported("帧包与作品不匹配"));
        }
    }
    if !name.rsplit_once('.').is_some_and(|(_, ext)| {
        ["jpg", "jpeg", "gif", "png", "webp"]
            .iter()
            .any(|v| ext.eq_ignore_ascii_case(v))
    }) {
        return Err(Error::unsupported("请提供 Pixiv 图片或作品链接"));
    }
    if !u.path().contains("/img-original/") {
        if let Some((prefix, rest)) = name.split_once("_p") {
            let id = prefix.split('-').next().unwrap_or_default();
            if digits(id, 20)
                && rest
                    .split_once('_')
                    .is_some_and(|(page, _)| digits(page, 5))
            {
                if let Ok(mut info) = artwork(http, id, false).await {
                    info.notice = "已从预览图还原整件作品。".into();
                    return Ok(info);
                }
            }
        }
    }
    collection("Pixiv".into(), vec![asset(u.as_str(), AssetKind::Image)?])
}
/// Resolve a Pixiv share link or known preview mirror using official artwork APIs.
pub async fn parse(http: &Http, link: &str) -> Result<VideoInfo> {
    let mut u = Url::parse(link)?;
    if u.host_str() == Some("pixiv.me") {
        u = Url::parse(&http.resolve_redirect(link).await?)?;
        if !matches!(
            u.host_str(),
            Some("www.pixiv.net" | "pixiv.net" | "touch.pixiv.net")
        ) {
            return Err(Error::unsupported("作者短链未返回 Pixiv 链接"));
        }
    }
    let mut p: Vec<_> = u.path().trim_matches('/').split('/').collect();
    if p.first()
        .is_some_and(|s| s.len() == 2 || s.contains('-') && s.len() == 5)
    {
        p.remove(0);
    }
    let mut info = match (u.host_str(), p.as_slice()) {
        (Some("i.pximg.net"), _) => media_file(http, &u).await?,
        (Some("pixiv.cat" | "pixiv.re"), [file]) => {
            let id = file.split(['-', '.']).next().unwrap_or_default();
            if !digits(id, 20) {
                return Err(Error::unsupported("作品编号无效"));
            }
            artwork(http, id, false).await?
        }
        (_, ["artworks" | "i", id]) if digits(id, 20) => artwork(http, id, false).await?,
        (_, ["artworks", "unlisted", id]) if identifier(id, 128) => artwork(http, id, true).await?,
        (_, ["n", id]) if digits(id, 20) => novel(http, id).await?,
        (_, ["novel", "series", id]) if digits(id, 20) => {
            catalog::novel_series(http, &u, id).await?
        }
        (_, ["collections", id]) if digits(id, 20) => catalog::collection(http, &u, id).await?,
        (_, ["user", owner, "series", id]) if digits(id, 20) && digits(owner, 20) => {
            catalog::manga_series(http, &u, owner, id).await?
        }
        (_, ["ranking.php"]) => catalog::ranking(http, &u, false).await?,
        (_, ["novel", "ranking.php"]) => catalog::ranking(http, &u, true).await?,
        (_, ["tags", tag, section @ ..]) if section.len() <= 1 => {
            let tag = percent_encoding::percent_decode_str(tag)
                .decode_utf8()
                .map_err(|_| Error::unsupported("标签编码无效"))?;
            catalog::search(http, &u, &tag, section.first().unwrap_or(&"artworks")).await?
        }
        (_, ["search.php"]) => {
            catalog::search(http, &u, &util::query_param(link, "word")?, "artworks").await?
        }
        (_, ["users" | "u", id, section @ ..]) if digits(id, 20) && section.len() <= 1 => {
            author_directory(http, &u, id, section.first().copied().unwrap_or("artworks")).await?
        }
        (_, ["novel", "show.php"] | ["member_illust.php"] | ["member.php"]) => {
            let field = if p == ["member_illust.php"] {
                "illust_id"
            } else {
                "id"
            };
            let id = util::query_param(u.as_str(), field)?;
            if !digits(&id, 20) {
                return Err(Error::unsupported("作品编号无效"));
            }
            if field == "illust_id" {
                artwork(http, &id, false).await?
            } else if p == ["member.php"] {
                author_directory(http, &u, &id, "artworks").await?
            } else {
                novel(http, &id).await?
            }
        }
        _ => return Err(Error::unsupported("请提供 Pixiv 作品或作者链接")),
    };
    info.set_header("Referer", "https://www.pixiv.net/");
    Ok(info)
}

/// Resolve Sketch items and public artist profiles.
pub async fn sketch(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = Url::parse(link)?;
    let p: Vec<_> = u.path().trim_matches('/').split('/').collect();
    let (id, path, profile) = match p.as_slice() {
        ["items", id] if identifier(id, 64) => (*id, format!("/api/items/{id}"), false),
        [user] if user.starts_with('@') && identifier(&user[1..], 64) => {
            let mut path = format!("/api/walls/{user}/posts/public.json");
            if let Some((_, marker)) = u.query_pairs().find(|(k, _)| k == "max_id") {
                if !digits(&marker, 20) {
                    return Err(Error::unsupported("目录页码无效"));
                }
                path.push_str(&format!("?max_id={marker}"));
            }
            (*user, path, true)
        }
        _ => return Err(Error::unsupported("请提供 Sketch 帖子或作者链接")),
    };
    let mut req = Req::get(format!("{SKETCH}{path}"))
        .header("Accept", "application/vnd.sketch-v4+json")
        .referer(SKETCH);
    if profile {
        req = req.header("X-Requested-With", format!("{SKETCH}/{id}"));
    }
    let r = http.send(req).await?;
    r.error_for_status()?;
    let d = r.json()?;
    let data = &d["data"];
    let visible = |v: &Value| {
        v["is_public"] == true
            && !["is_r18", "is_r15", "is_adult"]
                .iter()
                .any(|k| v[*k] == true)
    };
    if profile {
        let entries = util::arr_at(data, &["items"])
            .iter()
            .filter(|p| visible(p))
            .map(|p| ContentEntry {
                url: format!("{SKETCH}/items/{}", util::id_at(p, &["id"])),
                title: util::str_at(p, &["text"]),
            })
            .collect();
        let next_page_url = d["_links"]["next"]["href"]
            .as_str()
            .and_then(|v| u.join(v).ok())
            .and_then(|v| util::query_param(v.as_str(), "max_id").ok())
            .filter(|v| digits(v, 20))
            .map(|v| format!("{SKETCH}/{id}?max_id={v}"))
            .unwrap_or_default();
        return Ok(VideoInfo {
            title: id.into(),
            is_directory: true,
            entries,
            next_page_url,
            ..Default::default()
        });
    }
    let post = data.get("item").unwrap_or(data);
    if !visible(post) || (digits(id, 20) && util::id_at(post, &["id"]) != id) {
        return Err(Error::restricted("Sketch 未公开该作品"));
    }
    let mut assets = Vec::new();
    for m in util::arr_at(post, &["media"]) {
        if let Some(url) = m["photo"]["original"]["url"].as_str() {
            assets.push(MediaAsset::new(
                AssetKind::Image,
                cdn(url, &["img-sketch.pixiv.net"])?,
            ));
        }
    }
    collection(util::str_at(post, &["text"]), assets)
}
