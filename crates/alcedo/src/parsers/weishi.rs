//! 微视作品短链和公开播放档位。
mod mp4;
use crate::error::{Error, Result};
use crate::http::{Http, Req};
use crate::model::{short_side, Author, Format, VideoInfo};
use crate::util;
use serde_json::{json, Value};

const REFERER: &str = "https://isee.weishi.qq.com/";
const API: &str =
    "https://api.weishi.qq.com/trpc.weishi.weishi_h5_proxy.weishi_h5_proxy/WSH5GetPlayPage";

/// 展开官方短链后按作品编号解析。
pub async fn parse(http: &Http, url: &str) -> Result<VideoInfo> {
    let target = if util::host_of(url).as_deref() == Some("video.weishi.qq.com") {
        http.resolve_redirect(url).await?
    } else {
        url.to_owned()
    };
    if !matches!(
        util::host_of(&target).as_deref(),
        Some("isee.weishi.qq.com" | "h5.weishi.qq.com")
    ) {
        return Err(Error::unsupported("不是微视作品链接"));
    }
    parse_id(http, &util::query_param(&target, "id")?).await
}

/// 读取对应作品，接口中同时出现的推荐作品不参与选档。
pub async fn parse_id(http: &Http, id: &str) -> Result<VideoInfo> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::unsupported("微视作品编号无效"));
    }
    let body = json!({"req_body":{"feedid":id,"recommendtype":0,"datalvl":"all","_weishi_mapExt":{}},
        "req_header":{"personId":"","authInfo":{"authType":0},"channelId":4}});
    let response = http
        .send(Req::post(API).referer(REFERER).json_body(&body))
        .await?;
    response.error_for_status()?;
    let mut info = build(&response.json()?, id)?;
    if info.formats.len() > 64 {
        return Err(Error::parse("微视返回的档位过多"));
    }
    let mut urls: Vec<_> = info.formats.iter().map(|f| f.url.clone()).collect();
    if !info.video_url.is_empty() {
        urls.push(info.video_url.clone());
    }
    urls.sort_unstable();
    urls.dedup();
    use futures_util::{stream, StreamExt};
    let probes = stream::iter(urls)
        .map(|url| async move {
            let measured = mp4::probe(http, &url).await;
            (url, measured)
        })
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;
    let verified: std::collections::HashMap<_, _> = probes
        .into_iter()
        .filter_map(|(url, m)| Some((url, m?)))
        .collect();
    if !verified.is_empty() {
        info.formats.retain_mut(|f| {
            let Some(m) = verified.get(&f.url) else {
                return false;
            };
            f.height = short_side(m.width, m.height);
            f.codec = m.codec.into();
            f.fps = m.fps;
            f.label = Format::label_for("", f.height, &f.codec);
            true
        });
        if !verified.contains_key(&info.video_url) {
            if let Some(f) = info
                .formats
                .iter()
                .max_by_key(|f| (f.codec == "H.264", f.height))
            {
                info.video_url = f.url.clone();
            }
        }
        if let Some(m) = verified.get(&info.video_url) {
            info.width = m.width;
            info.height = m.height;
            info.video_fps = m.fps;
        }
    } else {
        info.notice = "未能核实视频轨，清晰度为微视接口声明值".into();
    }
    Ok(info)
}

fn build(reply: &Value, id: &str) -> Result<VideoInfo> {
    let body = &reply["rsp_body"];
    if reply["rsp_header"]["ret"].as_i64() != Some(0)
        || !util::str_at(body, &["errmsg"]).is_empty()
        || util::i64_at(body, &["feedResultInfo", "feedResults", id, "ret"]) != 0
    {
        return Err(Error::restricted("微视未公开这条作品"));
    }
    if body["isdeleted"] == true || body["isdeleted"] == 1 {
        return Err(Error::deleted("作品已删除"));
    }
    let feed = util::arr_at(body, &["feeds"])
        .iter()
        .find(|f| util::id_at(f, &["id"]) == id)
        .ok_or_else(|| Error::restricted("微视没有返回请求的作品"))?;
    let mut formats = Vec::new();
    for row in feed["video_spec_urls"]
        .as_object()
        .into_iter()
        .flat_map(|rows| rows.values())
    {
        let url = util::str_at(row, &["url"]);
        if url.is_empty() || util::i64_at(row, &["haveWatermark"]) != 0 {
            continue;
        }
        let h = short_side(
            util::u32_at(row, &["width"]),
            util::u32_at(row, &["height"]),
        );
        let codec = match row["externInfo"]["video_encoder"].as_str() {
            Some("t264") => "H.264",
            Some("t265") => "H.265",
            Some("av1") => "AV1",
            _ => "",
        };
        formats.push(Format {
            codec: codec.into(),
            fps: util::frame_rate(row, "fps"),
            bitrate: util::u64_at(row, &["bitrate"]),
            ..Format::direct(Format::label_for("", h, codec), url, h)
        });
    }
    let mut info = VideoInfo {
        video_url: util::str_at(feed, &["video_url"]),
        formats,
        cover_url: util::str_at(feed, &["images", "0", "url"]),
        title: util::first_str(feed, &[&["feed_desc_withat"], &["feed_desc"]]),
        width: util::u32_at(feed, &["video", "width"]),
        height: util::u32_at(feed, &["video", "height"]),
        duration: util::num_at(feed, &["video", "duration"]) / 1000.0,
        author: Author::new(
            util::first_id(feed, &[&["poster", "id"], &["poster_id"]]),
            util::str_at(feed, &["poster", "nick"]),
            util::str_at(feed, &["poster", "avatar"]),
        ),
        ..Default::default()
    };
    info.set_header("Referer", REFERER);
    if info.is_empty() {
        return Err(Error::empty());
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_requested_work_in_recommendations() {
        let reply = json!({"rsp_header":{"ret":0},"rsp_body":{"feeds":[{"id":"other","video_url":"wrong"},{"id":"wanted","video_url":"preview","video_spec_urls":{"hi":{"url":"highest","width":1080,"height":1920}}}]}});
        let info = build(&reply, "wanted").unwrap();
        assert_eq!(info.video_url, "preview");
        assert_eq!(info.best_video_format().unwrap().url, "highest");
        assert!(build(&reply, "missing").is_err());
    }
}
