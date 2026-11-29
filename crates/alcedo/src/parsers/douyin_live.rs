//! Public Douyin room playback addresses. Streams are never placed in download fields.
use crate::{
    http::{identity, Http, Req},
    model::LiveStream,
    util, Author, Error, Result, VideoInfo,
};
use serde_json::Value;
pub(super) fn reference(u: &url::Url) -> Option<(&'static str, &str)> {
    let path = u.path().trim_matches('/');
    let p: Vec<_> = path.split('/').collect();
    let (field, id) = match (u.host_str(), p.as_slice()) {
        (Some("live.douyin.com"), [id]) => ("web_rid", *id),
        (
            Some("douyin.com" | "www.douyin.com" | "www.iesdouyin.com" | "webcast.amemv.com"),
            [.., "webcast", "reflow", id] | [.., "share", "live", id],
        ) => ("room_id", *id),
        (Some("douyin.com" | "www.douyin.com"), [.., "live", id]) => ("web_rid", *id),
        _ => return None,
    };
    if id.len() > 100
        || id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || (field == "room_id" && !id.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some((field, id))
}
fn stream_url(v: &Value) -> String {
    v.as_str()
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .map(|s| s.replacen("http:", "https:", 1))
        .unwrap_or_default()
}
fn build(room: &Value, owner: &Value) -> Result<VideoInfo> {
    if room["status"] != 2 {
        return Err(Error::restricted("主播目前未开播"));
    }
    let source = &room["stream_url"];
    let pull = &source["live_core_sdk_data"]["pull_data"];
    let sdk: Value =
        serde_json::from_str(pull["stream_data"].as_str().unwrap_or("")).unwrap_or_default();
    let mut streams = Vec::new();
    for (key, step) in sdk["data"].as_object().into_iter().flatten() {
        let main = &step["main"];
        let flv_url = stream_url(&main["flv"]);
        let hls_url = stream_url(&main["hls"]);
        if flv_url.is_empty() && hls_url.is_empty() {
            continue;
        }
        let label = util::arr_at(pull, &["options", "qualities"])
            .iter()
            .find(|q| q["sdk_key"] == *key)
            .and_then(|q| q["name"].as_str())
            .unwrap_or(key)
            .into();
        streams.push(LiveStream {
            label,
            flv_url,
            hls_url,
        });
    }
    if streams.is_empty() {
        let mut keys = std::collections::BTreeSet::new();
        for field in ["flv_pull_url", "hls_pull_url_map"] {
            if let Some(m) = source[field].as_object() {
                keys.extend(m.keys());
            }
        }
        for key in keys {
            let flv_url = stream_url(&source["flv_pull_url"][key]);
            let hls_url = stream_url(&source["hls_pull_url_map"][key]);
            if !flv_url.is_empty() || !hls_url.is_empty() {
                streams.push(LiveStream {
                    label: key.clone(),
                    flv_url,
                    hls_url,
                });
            }
        }
    }
    if streams.is_empty() {
        return Err(Error::restricted("直播间未公开播放地址"));
    }
    let owner = if owner.is_null() {
        &room["owner"]
    } else {
        owner
    };
    Ok(VideoInfo {
        title: util::str_at(room, &["title"]),
        streams,
        author: Author::new(
            util::id_at(owner, &["id"]),
            util::str_at(owner, &["nickname"]),
            "",
        ),
        cover_url: util::str_at(room, &["cover", "url_list", "0"]),
        ..Default::default()
    })
}
pub(super) async fn parse(http: &Http, field: &str, id: &str) -> Result<VideoInfo> {
    if field == "room_id" {
        let data=http.get_json(&format!("https://webcast.amemv.com/webcast/room/reflow/info/?type_id=0&live_id=1&room_id={id}&app_id=1128")).await?;
        return build(&data["data"]["room"], &Value::Null);
    }
    let api=format!("https://live.douyin.com/webcast/room/web/enter/?aid=6383&app_name=douyin_web&live_id=1&device_platform=web&language=zh-CN&browser_language=zh-CN&browser_platform=Win32&browser_name=Chrome&browser_version=130.0.0.0&web_rid={id}");
    let mut req = Req::get(api)
        .referer(format!("https://live.douyin.com/{id}"))
        .header("User-Agent", crate::http::ua::DESKTOP_FIXED);
    if let Some(ttwid) = identity::bytedance_ttwid(http).await {
        req = req.cookie("ttwid", ttwid);
    }
    let r = http.send(req).await?;
    r.error_for_status()?;
    let data = r.json()?;
    let room = data["data"]["data"]
        .get(0)
        .ok_or_else(|| Error::deleted("找不到公开直播间"))?;
    build(room, &data["data"]["user"])
}
