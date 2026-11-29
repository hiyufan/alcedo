//! Idle Fish public item media, using a request-scoped anonymous H5 session.
use super::assets::{cdn, collection, digits};
use crate::{
    http::{Http, Req},
    util, AssetKind, Error, MediaAsset, Result, VideoInfo,
};
use serde_json::{json, Value};
use url::Url;
const API: &str = "mtop.taobao.idle.awesome.detail";
const KEY: &str = "12574478";
const REFERER: &str = "https://h5.m.goofish.com/";
fn build(d: &Value, id: &str) -> Result<VideoInfo> {
    let item = &d["itemDO"];
    if util::id_at(item, &["itemId"]) != id {
        return Err(Error::parse("闲鱼没有返回请求的商品"));
    }
    let hosts = ["alicdn.com", "taobaocdn.com", "video.taobao.com"];
    let mut assets = Vec::new();
    for row in util::arr_at(item, &["imageInfos"]) {
        if let Some(raw) = row["url"].as_str() {
            assets.push(MediaAsset::new(
                AssetKind::Image,
                cdn(&raw.replacen("http:", "https:", 1), &hosts)?,
            ));
        }
    }
    let mut formats = Vec::new();
    for key in ["playUrl", "ld320pUrl"] {
        if let Some(raw) = item["videoPlayInfo"][key]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            let url = cdn(&raw.replacen("http:", "https:", 1), &hosts)?;
            if formats.is_empty() {
                assets.push(MediaAsset::new(AssetKind::Video, &url));
            }
            formats.push(crate::Format::direct(
                if key == "playUrl" { "MP4" } else { "320p" },
                url,
                if key == "playUrl" { 0 } else { 320 },
            ));
        }
    }
    let mut info = collection(util::str_at(item, &["title"]), assets)?;
    info.formats = formats;
    info.author = crate::Author::named(util::str_at(d, &["sellerDO", "nick"]));
    info.set_header("Referer", REFERER);
    Ok(info)
}
async fn item(http: &Http, id: &str) -> Result<VideoInfo> {
    let body = json!({"itemId":id}).to_string();
    let mut cookies = Vec::<(String, String)>::new();
    for attempt in 0..2 {
        let token = cookies
            .iter()
            .find(|(k, _)| k == "_m_h5_tk")
            .and_then(|(_, v)| v.split('_').next())
            .unwrap_or_default();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .to_string();
        let sign = format!(
            "{:x}",
            md5::compute(format!("{token}&{stamp}&{KEY}&{body}"))
        );
        let mut api = Url::parse(&format!("https://h5api.m.goofish.com/h5/{API}/1.0/"))?;
        api.query_pairs_mut().extend_pairs([
            ("jsv", "2.7.2"),
            ("appKey", KEY),
            ("t", &stamp),
            ("sign", &sign),
            ("api", API),
            ("v", "1.0"),
            ("type", "originaljson"),
            ("dataType", "json"),
            ("data", &body),
        ]);
        let mut request = Req::get(api.as_str()).referer(REFERER);
        for (k, v) in &cookies {
            request = request.cookie(k, v);
        }
        let r = http.send(request).await?;
        r.error_for_status()?;
        let d = r.json()?;
        let statuses = util::arr_at(&d, &["ret"]);
        if statuses
            .iter()
            .filter_map(Value::as_str)
            .any(|s| s.starts_with("SUCCESS"))
        {
            return build(&d["data"], id);
        }
        if attempt == 0
            && statuses.iter().filter_map(Value::as_str).any(|s| {
                s.starts_with("FAIL_SYS_TOKEN_") || s.starts_with("FAIL_SYS_ILLEGAL_ACCESS")
            })
        {
            cookies = r
                .set_cookies()
                .into_iter()
                .filter(|(k, _)| matches!(k.as_str(), "_m_h5_tk" | "_m_h5_tk_enc"))
                .collect();
            if cookies.iter().any(|(k, _)| k == "_m_h5_tk") {
                continue;
            }
        }
        break;
    }
    Err(Error::restricted("闲鱼未提供这条商品的匿名详情"))
}
/// Resolve desktop, mobile and shared item URLs.
pub async fn parse(http: &Http, link: &str) -> Result<VideoInfo> {
    let mut u = Url::parse(link)?;
    if matches!(u.host_str(), Some("m.tb.cn" | "e.tb.cn")) {
        let r = http.send(Req::get(link)).await?;
        r.error_for_status()?;
        u = Url::parse(&r.url)?;
        if matches!(u.host_str(), Some("m.tb.cn" | "e.tb.cn")) {
            let html = r.text();
            let (_, value) = html
                .split_once("var url")
                .and_then(|(_, v)| v.split_once('='))
                .ok_or_else(|| Error::unsupported("闲鱼短链无效"))?;
            let value = value.trim_start();
            let delimiter = value
                .chars()
                .next()
                .filter(|c| matches!(c, '\'' | '"'))
                .ok_or_else(|| Error::parse("无效跳转地址"))?;
            let (raw, _) = value[1..]
                .split_once(delimiter)
                .ok_or_else(|| Error::parse("无效跳转地址"))?;
            u = Url::parse(&super::meta::decode_entities(&raw.replace("\\/", "/")))?;
        }
    }
    if !matches!(
        (u.host_str(), u.path()),
        (
            Some("goofish.com" | "www.goofish.com" | "h5.m.goofish.com"),
            "/item"
        ) | (Some("2.taobao.com"), "/item.htm")
    ) {
        return Err(Error::unsupported(
            "请提供闲鱼公开商品链接；淘宝商品需要登录",
        ));
    }
    let primary = util::query_param(u.as_str(), "id").ok();
    let alt = util::query_param(u.as_str(), "itemId").ok();
    if primary.is_some() && alt.is_some() && primary != alt {
        return Err(Error::unsupported("链接内商品编号不一致"));
    }
    let id = primary
        .or(alt)
        .filter(|s| digits(s, 20))
        .ok_or_else(|| Error::unsupported("闲鱼商品编号无效"))?;
    item(http, &id).await
}
