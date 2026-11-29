//! Media explicitly attached to a public WeChat article or Channels share.
use super::assets::{cdn, collection};
use super::stickers::{identifier, selector};
use crate::{
    http::{Http, Req},
    util, AssetKind, Error, MediaAsset, Result, VideoInfo,
};
use scraper::Html;
use serde_json::{json, Value};
use url::Url;

pub(crate) fn is_channels(u: &Url) -> bool {
    match u.host_str() {
        Some("weixin.qq.com" | "mp.weixin.qq.com") => u.path().starts_with("/sph/"),
        Some("channels.weixin.qq.com") => u.path() == "/finder-preview/pages/sph",
        _ => false,
    }
}
/// Public preview API for a Channels share.
pub async fn channels(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = Url::parse(link)?;
    if !is_channels(&u) {
        return Err(Error::unsupported("请提供视频号作品分享链接"));
    }
    let id = u
        .path()
        .strip_prefix("/sph/")
        .map_or_else(|| util::query_param(link, "id"), |s| Ok(s.into()))?;
    if id.len() < 3 || !identifier(&id, 100) {
        return Err(Error::unsupported("无效的视频号作品编号"));
    }
    let r = http
        .send(
            Req::post("https://channels.weixin.qq.com/finder-preview/api/feed/get_feed_info")
                .referer("https://channels.weixin.qq.com/")
                .header("User-Agent", crate::http::ua::DESKTOP_FIXED)
                .header("Origin", "https://channels.weixin.qq.com")
                .json_body(&json!({"baseReq":{"generalToken":""},"shortUri":id})),
        )
        .await?;
    r.error_for_status()?;
    let reply = r.json()?;
    let d = &reply["data"];
    if reply["errCode"] != 0 || util::i64_at(d, &["errMsg", "type"]) != 0 {
        return Err(Error::restricted("视频号未提供公开预览"));
    }
    let f = &d["feedInfo"];
    let mut assets = Vec::new();
    let hosts = ["qpic.cn", "video.qq.com"];
    for row in util::arr_at(f, &["picInfo"]) {
        if let Some(raw) = row["url"].as_str() {
            assets.push(MediaAsset::new(AssetKind::Image, cdn(raw, &hosts)?));
        }
    }
    let mut formats = Vec::new();
    for (key, label) in [
        ("h264VideoInfo", "H.264"),
        ("h265VideoInfo", "H.265"),
        ("", "MP4"),
    ] {
        let row = if key.is_empty() { f } else { &f[key] };
        if let Some(raw) = row["videoUrl"].as_str().filter(|v| !v.is_empty()) {
            let url = cdn(raw, &hosts)?;
            if !formats.iter().any(|fmt: &crate::Format| fmt.url == url) {
                formats.push(crate::Format {
                    codec: label.into(),
                    ..crate::Format::direct(label, url, 0)
                });
            }
        }
    }
    if let Some(video) = formats.first() {
        assets.push(MediaAsset::new(AssetKind::Video, &video.url));
    }
    let cover = f["coverUrl"]
        .as_str()
        .filter(|v| !v.is_empty())
        .map(|v| cdn(v, &hosts))
        .transpose()?
        .unwrap_or_default();
    let only_cover = assets.is_empty() && !cover.is_empty();
    if only_cover {
        assets.push(MediaAsset::new(AssetKind::Image, &cover));
    }
    let mut info = collection(util::str_at(f, &["description"]), assets)?;
    info.formats = formats;
    if !cover.is_empty() {
        info.cover_url = cover;
    }
    info.author = crate::Author::named(util::str_at(d, &["authorInfo", "nickname"]));
    if only_cover {
        info.notice = "官方公开预览仅返回封面。".into();
    }
    info.set_header("Referer", "https://channels.weixin.qq.com/");
    Ok(info)
}

// WeChat serializes numbers as quoted values followed by * 1. JSON5 handles the
// literal itself. Strip this suffix only outside strings and bound nesting before parsing.
fn article_data(html: &str) -> Result<Value> {
    let rest = html
        .split_once("window.cgiDataNew")
        .and_then(|(_, s)| s.trim_start().strip_prefix('='))
        .map(str::trim_start)
        .ok_or_else(|| Error::restricted("公众号未提供公开文章数据"))?;
    if !rest.starts_with('{') {
        return Err(Error::parse("文章数据格式无效"));
    }
    let mut out = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut depth = 0_u32;
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '{' | '[' => {
                depth += 1;
                if depth > 64 {
                    return Err(Error::parse("文章数据嵌套过深"));
                }
            }
            '}' | ']' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| Error::parse("文章数据不完整"))?;
                if depth == 0 {
                    out.push(c);
                    return json5::from_str(&out).map_err(|_| Error::parse("文章数据格式无效"));
                }
            }
            c if c.is_ascii_alphabetic() || c == '_' || c == '$' => {
                let mut word = String::from(c);
                while let Some(next) =
                    chars.next_if(|x| x.is_ascii_alphanumeric() || *x == '_' || *x == '$')
                {
                    word.push(next);
                }
                out.push_str(if word == "undefined" { "null" } else { &word });
                continue;
            }
            '*' => {
                while chars.next_if(|v| v.is_whitespace()).is_some() {}
                if chars.next() != Some('1') {
                    return Err(Error::parse("未知的文章数值格式"));
                }
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    Err(Error::parse("文章数据不完整"))
}
fn picture(raw: &str) -> Result<String> {
    let raw = super::meta::decode_entities(raw).replacen("http:", "https:", 1);
    let mut u = Url::parse(&cdn(&raw, &["qpic.cn", "qlogo.cn"])?)?;
    let last = u.path().rsplit('/').next().unwrap_or_default();
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        u.path_segments_mut()
            .map_err(|_| Error::parse("图片路径无效"))?
            .pop()
            .push("0");
    }
    let fmt = u
        .query_pairs()
        .find(|(k, _)| k == "wx_fmt")
        .map(|(_, v)| v.into_owned());
    u.set_query(None);
    if let Some(f) = fmt {
        u.query_pairs_mut().append_pair("wx_fmt", &f);
    }
    Ok(u.into())
}
fn article_info(data: &Value) -> Result<VideoInfo> {
    let mut assets = Vec::new();
    let mut video_count = 0;
    let mut formats = Vec::new();
    let mut add_video = |assets: &mut Vec<MediaAsset>, video: &Value| -> Result<()> {
        let mut tracks = Vec::new();
        for track in util::arr_at(video, &["mp_video_trans_info"]) {
            let Some(raw) = track["url"].as_str() else {
                continue;
            };
            let raw = super::meta::decode_entities(raw).replacen("http:", "https:", 1);
            let url = cdn(&raw, &["qq.com", "qpic.cn"])?;
            let h = crate::model::short_side(
                util::u32_at(track, &["width"]),
                util::u32_at(track, &["height"]),
            );
            tracks.push(crate::Format {
                filesize: util::u64_at(track, &["filesize"]),
                ..crate::Format::direct(format!("{h}p"), url, h)
            });
        }
        if let Some(best) = tracks.iter().max_by_key(|f| (f.height, f.filesize)) {
            if !assets.iter().any(|a| a.url == best.url) {
                assets.push(MediaAsset::new(AssetKind::Video, &best.url));
                video_count += 1;
                formats = tracks;
            }
        }
        Ok(())
    };
    match util::i64_at(data, &["item_show_type"]) {
        8 => {
            for row in util::arr_at(data, &["picture_page_info_list"]) {
                if let Some(raw) = row["cdn_url"].as_str() {
                    assets.push(MediaAsset::new(AssetKind::Image, picture(raw)?));
                }
            }
        }
        5 => add_video(&mut assets, &data["video_page_info"])?,
        _ => {
            let doc = Html::parse_fragment(data["content_noencode"].as_str().unwrap_or_default());
            for node in doc.select(&selector("img[data-src], [data-mpvid]")) {
                if let Some(raw) = node.attr("data-src").filter(|s| !s.is_empty()) {
                    let url = picture(raw)?;
                    if !assets.iter().any(|a| a.url == url) {
                        assets.push(MediaAsset::new(AssetKind::Image, url));
                    }
                }
                if let Some(video) = node.attr("data-mpvid").and_then(|id| {
                    util::arr_at(data, &["video_page_infos"])
                        .iter()
                        .find(|v| v["video_id"] == id)
                }) {
                    add_video(&mut assets, video)?;
                }
            }
        }
    }
    if video_count != 1 {
        formats.clear();
    }
    let mut info = collection(util::str_at(data, &["title"]), assets)?;
    if let Some(raw) = data["cdn_url"].as_str().filter(|s| !s.is_empty()) {
        info.cover_url = picture(raw)?;
    }
    info.title = super::meta::decode_entities(&info.title);
    info.author = crate::Author::new(
        util::first_id(data, &[&["user_name"], &["biz"]]),
        util::str_at(data, &["nick_name"]),
        "",
    );
    info.formats = formats;
    Ok(info)
}
/// Resolve a public MP article, gallery or video page.
pub async fn article(http: &Http, link: &str) -> Result<VideoInfo> {
    let mut u = Url::parse(link)?;
    if u.path() != "/s" && !u.path().starts_with("/s/") {
        return Err(Error::unsupported("请提供公众号文章链接"));
    }
    if u.path().trim_end_matches('/') == "/s" {
        let keys = ["__biz", "mid", "idx", "sn"];
        let required: Option<Vec<_>> = keys
            .iter()
            .map(|k| util::query_param(link, k).ok().filter(|v| !v.is_empty()))
            .collect();
        if let Some(values) = required {
            let checksum = util::query_param(link, "chksm").unwrap_or_else(|_| "1".into());
            u.set_query(None);
            u.set_fragment(None);
            u.query_pairs_mut()
                .extend_pairs(keys.into_iter().zip(values))
                .append_pair("chksm", &checksum);
        }
    }
    let r = http
        .send(
            Req::get(u.as_str())
                .referer("https://mp.weixin.qq.com/")
                .header("User-Agent", crate::http::ua::DESKTOP_FIXED)
                .header("Accept-Language", "zh-CN,zh;q=0.9"),
        )
        .await?;
    r.error_for_status()?;
    let data = article_data(&r.text())?;
    let mut info = article_info(&data)?;
    info.set_header("Referer", "https://mp.weixin.qq.com/");
    Ok(info)
}
