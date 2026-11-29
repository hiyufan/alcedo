//! Public Pixiv directories. Each entry is a page to parse separately.
use super::{
    accessible, api, digits, entry, next_page, page_number, ContentEntry, Error, Http, Result,
    TextDocument, Url, Value, VideoInfo, ROOT,
};
use crate::util;

const PAGE_SIZE: usize = 30;

fn directory(
    u: &Url,
    page: usize,
    title: String,
    entries: Vec<ContentEntry>,
    more: bool,
) -> VideoInfo {
    VideoInfo {
        title,
        entries,
        is_directory: true,
        next_page_url: if more {
            next_page(u, page)
        } else {
            String::new()
        },
        ..Default::default()
    }
}
fn entries(rows: &[Value], key: &str, kind: &str) -> Vec<ContentEntry> {
    rows.iter()
        .filter_map(|row| {
            let id = util::id_at(row, &[key]);
            (digits(&id, 20) && accessible(row).is_ok())
                .then(|| entry(kind, &id, &util::str_at(row, &["title"])))
        })
        .collect()
}
fn matching<'a>(rows: &'a [Value], id: &str) -> Result<&'a Value> {
    let item = rows
        .iter()
        .find(|r| util::id_at(r, &["id"]) == id)
        .ok_or_else(|| Error::parse("Pixiv 目录编号不匹配"))?;
    accessible(item)?;
    Ok(item)
}

pub(super) async fn novel_series(http: &Http, u: &Url, id: &str) -> Result<VideoInfo> {
    let page = page_number(u)?;
    let path = format!("/ajax/novel/series/{id}");
    let body = api(http, &path).await?;
    if util::id_at(&body, &["id"]) != id {
        return Err(Error::parse("小说系列编号不匹配"));
    }
    accessible(&body)?;
    let titles = api(http, &format!("{path}/content_titles")).await?;
    let rows = titles
        .as_array()
        .ok_or_else(|| Error::parse("小说系列缺少作品清单"))?;
    let start = ((page - 1) * PAGE_SIZE).min(rows.len());
    let end = (start + PAGE_SIZE).min(rows.len());
    Ok(directory(
        u,
        page,
        util::str_at(&body, &["title"]),
        entries(&rows[start..end], "id", "novels"),
        end < rows.len(),
    ))
}

pub(super) async fn manga_series(http: &Http, u: &Url, owner: &str, id: &str) -> Result<VideoInfo> {
    let page = page_number(u)?;
    let body = api(http, &format!("/ajax/series/{id}?p={page}")).await?;
    let series = matching(util::arr_at(&body, &["illustSeries"]), id)?;
    if util::id_at(series, &["userId"]) != owner || util::id_at(&body, &["page", "seriesId"]) != id
    {
        return Err(Error::parse("漫画系列或作者编号不匹配"));
    }
    let rows = util::arr_at(&body, &["page", "series"]);
    let thumbs = util::arr_at(&body, &["thumbnails", "illust"]);
    let works = rows
        .iter()
        .filter_map(|row| {
            let id = util::id_at(row, &["workId"]);
            if !digits(&id, 20) {
                return None;
            }
            let thumb = thumbs.iter().find(|x| util::id_at(x, &["id"]) == id);
            if thumb.is_some_and(|x| accessible(x).is_err()) {
                return None;
            }
            Some(entry(
                "artworks",
                &id,
                &thumb
                    .map(|x| util::str_at(x, &["title"]))
                    .unwrap_or_default(),
            ))
        })
        .collect();
    Ok(directory(
        u,
        page,
        util::str_at(series, &["title"]),
        works,
        !rows.is_empty() && page * 12 < util::u32_at(&body, &["page", "total"]) as usize,
    ))
}

pub(super) async fn collection(http: &Http, u: &Url, id: &str) -> Result<VideoInfo> {
    let page = page_number(u)?;
    let body = api(http, &format!("/ajax/collection/{id}")).await?;
    let item = matching(util::arr_at(&body, &["thumbnails", "collection"]), id)?;
    let tiles = util::arr_at(&body, &["data", "detail", "tiles"]);
    let mut info = directory(
        u,
        page,
        util::str_at(item, &["title"]),
        vec![],
        page * PAGE_SIZE < tiles.len(),
    );
    for tile in tiles
        .iter()
        .skip((page - 1) * PAGE_SIZE)
        .take(PAGE_SIZE)
        .filter(|tile| tile["status"] == "Active")
    {
        match tile["type"].as_str() {
            Some("Work") => {
                let (kind, key) = match tile["workType"].as_str() {
                    Some("illust") => ("artworks", "illust"),
                    Some("novel") => ("novels", "novel"),
                    Some("novelSeries") => ("novel_series", "novelSeries"),
                    _ => continue,
                };
                let work = util::id_at(tile, &["workId"]);
                if !digits(&work, 20) {
                    continue;
                }
                let thumb = util::arr_at(&body, &["thumbnails", key])
                    .iter()
                    .find(|r| util::id_at(r, &["id"]) == work);
                if thumb.is_some_and(|r| accessible(r).is_err()) {
                    continue;
                }
                info.entries.push(entry(
                    kind,
                    &work,
                    &thumb
                        .map(|v| util::str_at(v, &["title"]))
                        .unwrap_or_default(),
                ));
            }
            Some("Text") => {
                if let Some(text) = tile["text"].as_str().filter(|s| !s.is_empty()) {
                    info.documents.push(TextDocument {
                        title: info.title.clone(),
                        text: text.chars().take(50_000).collect(),
                    });
                }
            }
            Some("ExternalUrl" | "Link") => {
                if let Ok(url) = Url::parse(&util::str_at(tile, &["url"])) {
                    if matches!(url.scheme(), "http" | "https")
                        && url.host_str().is_some()
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.port().is_none()
                    {
                        info.entries.push(ContentEntry {
                            url: url.into(),
                            title: util::str_at(tile, &["title"]),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    Ok(info)
}

fn param(u: &Url, key: &str, default: &str) -> String {
    u.query_pairs().find(|(k, _)| k == key).map_or_else(
        || default.to_owned(),
        |(_, v)| v.chars().take(100).collect(),
    )
}
fn path(u: &Url) -> String {
    u[url::Position::BeforePath..].into()
}

pub(super) async fn search(http: &Http, u: &Url, tag: &str, section: &str) -> Result<VideoInfo> {
    let page = page_number(u)?;
    if tag.is_empty() || tag.chars().count() > 100 {
        return Err(Error::unsupported("标签长度无效"));
    }
    let order = param(u, "order", "date_d");
    if !matches!(param(u, "mode", "safe").as_str(), "safe" | "all")
        || !matches!(order.as_str(), "date_d" | "date")
    {
        return Err(Error::restricted("仅支持公开日期排序"));
    }
    let (rows, total, kind, size) = if section == "collections" {
        let mut endpoint = Url::parse(&format!("{ROOT}/ajax/collections/search"))?;
        endpoint
            .query_pairs_mut()
            .append_pair("tags[]", tag)
            .append_pair("mode", "safe")
            .append_pair("limit", "30")
            .append_pair("offset", &((page - 1) * PAGE_SIZE).to_string());
        let body = api(http, &path(&endpoint)).await?;
        (
            util::arr_at(&body, &["thumbnails", "collection"]).to_vec(),
            0,
            "collections",
            30,
        )
    } else {
        let route = match section {
            "illustrations" | "ugoira" => "illustrations",
            "artworks" | "novels" | "manga" => section,
            _ => return Err(Error::unsupported("未知标签目录")),
        };
        let mut endpoint = Url::parse(&format!("{ROOT}/ajax/search/{route}"))?;
        endpoint.path_segments_mut().expect("fixed base").push(tag);
        {
            let typ = match section {
                "ugoira" => "ugoira".into(),
                "illustrations" => "illust".into(),
                _ => param(u, "type", "all"),
            };
            let mut query = endpoint.query_pairs_mut();
            query
                .append_pair("word", tag)
                .append_pair("mode", "safe")
                .append_pair("order", &order)
                .append_pair("type", &typ)
                .append_pair("s_mode", &param(u, "s_mode", "s_tag"))
                .append_pair("p", &page.to_string());
            query.extend_pairs(
                u.query_pairs()
                    .filter(|(k, _)| matches!(k.as_ref(), "scd" | "ecd")),
            );
        }
        let body = api(http, &path(&endpoint)).await?;
        let result = ["novel", "illustManga", "illust", "manga"]
            .into_iter()
            .find_map(|k| body.get(k))
            .ok_or_else(|| Error::parse("标签目录缺少结果"))?;
        (
            util::arr_at(result, &["data"]).to_vec(),
            util::u32_at(result, &["total"]) as usize,
            section,
            if section == "novels" { 30 } else { 60 },
        )
    };
    Ok(directory(
        u,
        page,
        format!("Pixiv · {tag}"),
        entries(&rows, "id", kind),
        !rows.is_empty() && (total == 0 || page * size < total),
    ))
}

pub(super) async fn ranking(http: &Http, u: &Url, novels: bool) -> Result<VideoInfo> {
    let page = page_number(u)?;
    let mode = param(u, "mode", "daily");
    if mode.contains("r18") {
        return Err(Error::restricted("榜单无法匿名读取"));
    }
    let mut endpoint = Url::parse(if novels {
        "https://www.pixiv.net/ajax/ranking/novel"
    } else {
        "https://www.pixiv.net/ranking.php"
    })?;
    endpoint
        .query_pairs_mut()
        .append_pair("mode", &mode)
        .append_pair("p", &page.to_string())
        .extend_pairs(
            u.query_pairs()
                .filter(|(k, _)| matches!(k.as_ref(), "date" | "content")),
        );
    let (works, more) = if novels {
        let body = api(http, &path(&endpoint)).await?;
        let rows = util::arr_at(&body, &["display_a", "rank_a"]);
        (
            entries(rows, "id", "novels"),
            !rows.is_empty() && util::u32_at(&body, &["end"]) < 500,
        )
    } else {
        endpoint.query_pairs_mut().append_pair("format", "json");
        let response = http
            .send(
                crate::http::Req::get(endpoint.as_str())
                    .header("User-Agent", crate::http::ua::DESKTOP_FIXED)
                    .referer(ROOT)
                    .header("Accept", "application/json"),
            )
            .await?;
        response.error_for_status()?;
        let body = response.json()?;
        (
            entries(util::arr_at(&body, &["contents"]), "illust_id", "artworks"),
            body["next"].as_u64().is_some_and(|p| p > 0) || body["next"] == true,
        )
    };
    Ok(directory(u, page, format!("Pixiv · {mode}"), works, more))
}
