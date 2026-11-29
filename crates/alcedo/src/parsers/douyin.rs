//! 抖音 / 抖音火山版。
//!
//! 主路径是 `slidesinfo` 接口，它同时返回视频和图文（含实况照片）的 `aweme_details`。
//!
//! 页面 SSR（`window._ROUTER_DATA`）只当安全网：2026-09 实测抖音已经不在 SSR 里渲染
//! `videoInfoRes` 了，能正常解析的作品走这条路一样拿不到。真要修抖音解析，
//! 从 `slidesinfo` 那条路查起。

use serde_json::Value;

use crate::error::{Error, Reason, Result};
use crate::http::{identity, Http, Req};
use crate::model::{short_side, Author, Format, Image, Source, VideoInfo};
use crate::parsers::signer::Signer;
use crate::util;

/// 解析一条抖音分享链接。
pub async fn parse(http: &Http, url: &str) -> Result<VideoInfo> {
    let host = util::host_of(url).unwrap_or_default();
    if host == "qishui.douyin.com" {
        return Err(Error::unsupported("汽水音乐的链接还不支持"));
    }
    let target = if host == "v.douyin.com" {
        // 短链跳转和领游客身份互不依赖，一起发。身份缓存命中时第二个立即返回；
        // 冷启动或身份过期时省掉一个串行往返（实测 ~150ms）。
        let (location, _) = tokio::join!(http.resolve_redirect(url), async {
            if http.config().douyin_cookie.is_none() {
                identity::bytedance_ttwid(http).await;
            }
        });
        // 抖音的分享链接有时会跳到西瓜视频。西瓜已并入抖音，作品 ID 就是 aweme_id，
        // 跳过去的地址照样能取出 ID、走同一个接口，不用让用户改贴西瓜链接
        location?
    } else {
        url.to_owned()
    };

    let parsed = url::Url::parse(&target)?;
    if let Some((field, id)) = super::douyin_live::reference(&parsed) {
        return super::douyin_live::parse(http, field, id).await;
    }
    if parsed.host_str() == Some("live.douyin.com") {
        return Err(Error::unsupported("请提供单个直播间的链接"));
    }
    let video_id = video_id_from_url(&target).ok_or_else(|| {
        if host == "v.douyin.com" {
            // 短链跳到了主页 / 活动页：多半是链接失效了
            Error::deleted("短链跳转后没有作品 ID（可能跳到了个人主页或活动页）")
        } else {
            // 用户贴的是电脑版的主页、搜索页这类本来就不是作品的地址
            Error::unsupported("这个抖音链接里没有作品 ID，请复制具体作品的分享链接")
        }
    })?;

    parse_with_hint(http, &video_id, looks_like_note(&target)).await
}

/// 已知抖音作品 ID 时直接解析。
pub async fn parse_id(http: &Http, video_id: &str) -> Result<VideoInfo> {
    parse_with_hint(http, video_id, false).await
}

async fn parse_with_hint(http: &Http, video_id: &str, note: bool) -> Result<VideoInfo> {
    let data = match slides_info(http, video_id, note).await? {
        Some(d) => d,
        None => ssr_fallback(http, video_id).await?,
    };
    build(&data)
}

/// 从各种形态的抖音地址里取 aweme_id。
///
/// aweme_id 是一串纯数字。早先无脑取路径最后一段，短链跳到个人主页、活动页这类
/// 不带作品 ID 的地址时，会把 `user` 之类当 ID 拿去查接口，报出来的原因驴唇不对马嘴。
fn video_id_from_url(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;

    // 网页精选页: https://www.douyin.com/jingxuan?modal_id=7555093909760789812
    // 搜索结果页: https://so.douyin.com/video/detail?aweme_id=7139338537526136100&awemeType=0
    if let Some((_, v)) = parsed
        .query_pairs()
        .find(|(k, _)| k == "modal_id" || k == "aweme_id")
    {
        return is_digits(&v).then(|| v.into_owned());
    }

    // https://www.iesdouyin.com/share/video/{id}/
    // https://www.douyin.com/video/{id}  /  /note/{id}
    parsed
        .path_segments()?
        .filter(|s| !s.is_empty())
        .rfind(|s| is_digits(s))
        .map(str::to_owned)
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// 地址是不是图文作品（`/note/{id}`、`/share/note/{id}/`、`/share/slides/{id}/`）。
fn looks_like_note(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.path_segments()
            .is_some_and(|mut s| s.any(|p| p == "note" || p == "slides"))
    })
}

/// slidesinfo 的两个入口主机，按优先级排。
///
/// 同一个接口两个域名都挂着，走的是不同的 CDN 边缘。热连接下实测（各 15 次）：
/// `www.douyin.com` p50 ~200ms / p90 ~220ms，`www.iesdouyin.com` p50 226~266ms /
/// p90 273~349ms——前者不仅快，尾部也稳得多。后者留作退路：某个域名被风控或
/// 出口不通时，换一个往往就过了。
const SLIDES_HOSTS: [&str; 2] = ["www.douyin.com", "www.iesdouyin.com"];

/// 作品详情接口。拿不到数据返回 `None`（留给 SSR 兜底），被平台明确挡掉则报错。
///
/// `note` 是从地址上看出来的"这是图文"：普通视频不带 request_source 就能拿到，
/// 图文要 request_source=200。已知是图文就先发后者，省掉先撞一次 filter 的往返。
async fn slides_info(http: &Http, video_id: &str, note: bool) -> Result<Option<Value>> {
    let plain = format!("aweme_ids=%5B{video_id}%5D");
    let with_source = format!("{plain}&request_source=200");
    let queries = if note {
        [with_source, plain]
    } else {
        [plain, with_source]
    };

    // 抖音对某些作品返回 status_code=0 + aweme_details=null + filter_list，意思是
    // "接口正常，但这条不对外给数据"。只有两个入口都没拿到才算数：正常视频带
    // request_source=200 也会被 filter，先判就会误报。
    let mut filtered: Option<Value> = None;

    // 免签名这条路目前还通，但把"浏览器本来就会带的东西"带上能明显少撞风控：
    // 匿名 ttwid 是平台自己免签名下发的，成本几乎为零。
    let ttwid = if http.config().douyin_cookie.is_none() {
        identity::bytedance_ttwid(http).await
    } else {
        None
    };

    for query in &queries {
        for host in SLIDES_HOSTS {
            let api = format!("https://{host}/web/api/v2/aweme/slidesinfo/?{query}");
            match fetch_slides(http, &api, query, ttwid.as_deref()).await {
                Slides::Found(data) => return Ok(Some(data)),
                // 平台明确说了"这条不给"，换主机也一样，直接试下一个 query
                Slides::Filtered(f) => {
                    filtered = Some(f);
                    break;
                }
                Slides::Failed => {}
            }
        }
    }

    if let Some(f) = filtered {
        // filter_list 一般只给个 reason 码，没有 detail_msg；有就带上
        let detail = util::first_str(&f, &[&["detail_msg"], &["notice"]]);
        let detail = if detail.is_empty() {
            format!("抖音 filter reason={}", util::i64_at(&f, &["reason"]))
        } else {
            detail
        };
        return Err(Error::restricted(detail));
    }

    Ok(None)
}

enum Slides {
    Found(Value),
    Filtered(Value),
    /// 网络、状态码、非 JSON、空结果：这个主机没拿到，换一个试
    Failed,
}

async fn fetch_slides(http: &Http, api: &str, query: &str, ttwid: Option<&str>) -> Slides {
    // a_bogus 这类会轮换的签名交给外部签名器；没配就走免签名路径，不报错
    let signer = Signer::for_source(Source::DouYin);
    let sig = signer.sign(http, Source::DouYin, api, query, "").await;
    let signed = sig.apply_url(api);

    let mut req = sig.apply(Req::get(&signed).referer("https://www.douyin.com/"));
    if let Some(c) = http.config().douyin_cookie.as_deref() {
        req = req.cookie_header(c);
    } else if let Some(t) = ttwid {
        req = req.cookie("ttwid", t);
    }

    let Ok(resp) = http.send(req).await else {
        return Slides::Failed;
    };
    if matches!(resp.status.as_u16(), 401 | 403 | 412) {
        // 这份身份被标记了，扔掉，下次重新领一个
        identity::forget_bytedance();
        return Slides::Failed;
    }
    if !resp.status.is_success() {
        return Slides::Failed;
    }
    let Ok(json) = resp.json() else {
        return Slides::Failed;
    };

    if let Some(first) = util::arr_at(&json, &["aweme_details"]).first() {
        return Slides::Found(first.clone());
    }
    match util::arr_at(&json, &["filter_list"]).first() {
        Some(f) => Slides::Filtered(f.clone()),
        None => Slides::Failed,
    }
}

/// 页面 SSR 兜底。
async fn ssr_fallback(http: &Http, video_id: &str) -> Result<Value> {
    let page = format!("https://www.iesdouyin.com/share/video/{video_id}/");
    let mut req = Req::get(&page);
    if let Some(c) = http.config().douyin_cookie.as_deref() {
        req = req.cookie_header(c);
    }
    let resp = http.send(req).await?;
    resp.error_for_status()?;
    let html = resp.text();

    let raw = util::json_after(&html, "window._ROUTER_DATA")
        .ok_or_else(|| Error::parse("slidesinfo 无数据，页面里也没有 _ROUTER_DATA"))?;
    if !raw.contains("videoInfoRes") {
        // 注意别归成 restricted：SSR 这条路对所有作品都失效，拿它当"平台限制"
        // 的证据会把网络抖动也误报进去。
        return Err(Error::parse("slidesinfo 无数据，SSR 也没渲染 videoInfoRes"));
    }

    let json: Value = serde_json::from_str(util::undefined_to_null(raw).as_ref())?;
    let loader = util::get(&json, &["loaderData"])
        .ok_or_else(|| Error::parse("_ROUTER_DATA 里没有 loaderData"))?;

    let info = ["video_(id)/page", "note_(id)/page"]
        .iter()
        .find_map(|k| util::get(loader, &[k, "videoInfoRes"]))
        .ok_or_else(|| Error::parse("loaderData 里没有 videoInfoRes"))?;

    let items = util::arr_at(info, &["item_list"]);
    if items.is_empty() {
        let msg = util::arr_at(info, &["filter_list"])
            .first()
            .map(|f| util::str_at(f, &["detail_msg"]))
            .unwrap_or_default();
        return Err(if msg.is_empty() {
            Error::deleted("页面里没有作品数据")
        } else {
            Error::restricted(msg)
        });
    }
    Ok(items[0].clone())
}

fn build(data: &Value) -> Result<VideoInfo> {
    // 子树都活到函数结束，借用就够，别 .cloned() 深拷贝
    let video = util::get_or_null(data, &["video"]);

    // ---- 图集 ----
    let mut images = Vec::new();
    for img in util::arr_at(data, &["images"]) {
        // download_url_list 带用户名水印 (tplv-dy-water-v2)，不能用
        let url = util::prefer_non_webp(util::arr_at(img, &["url_list"]));
        if url.is_empty() {
            continue;
        }
        let live = util::arr_at(img, &["video", "play_addr", "url_list"])
            .first()
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        images.push(Image {
            url,
            live_photo_url: live,
        });
    }

    // ---- 视频 ----
    // 默认档用 H.264（浏览器能直接播），其余清晰度进 formats
    let primary = util::get(video, &["play_addr_h264"])
        .or_else(|| util::get(video, &["play_addr"]))
        .unwrap_or(&util::NULL);

    let mut video_url = String::new();
    let mut width = 0;
    let mut height = 0;
    if let Some(first) = util::arr_at(primary, &["url_list"])
        .first()
        .and_then(Value::as_str)
    {
        video_url = first.replace("playwm", "play");
        width = util::u32_at(primary, &["width"]);
        height = util::u32_at(primary, &["height"]);
    }

    let duration = util::num_at(video, &["duration"]) / 1000.0;
    let mut formats = collect_formats(video, primary);

    // 有图集就没有视频，这时候上面那个地址是打不开的，置空

    let music_url = if !images.is_empty() {
        video_url.clear();
        formats.clear();
        // 图集的音频在 video.play_addr.uri 里
        util::str_at(primary, &["uri"])
    } else {
        let music = util::get_or_null(data, &["music", "play_url"]);
        util::arr_at(music, &["url_list"])
            .first()
            .and_then(Value::as_str)
            .map_or_else(|| util::str_at(music, &["uri"]), str::to_owned)
    };

    let cover_url = video_cover(video);

    let author = util::get_or_null(data, &["author"]);
    let avatar = util::arr_at(author, &["avatar_thumb", "url_list"])
        .first()
        .and_then(Value::as_str)
        .unwrap_or_default();

    let mut info = VideoInfo {
        video_url,
        cover_url,
        title: util::str_at(data, &["desc"]),
        music_url,
        images,
        author: Author::new(
            util::str_at(author, &["sec_uid"]),
            util::str_at(author, &["nickname"]),
            avatar,
        ),
        duration,
        video_fps: util::frame_rate(video, "fps"),
        width,
        height,
        formats,
        ..Default::default()
    };

    if info.is_empty() {
        return Err(Error::bare(Reason::Empty));
    }
    // 直链必须带 Referer，否则 CDN 一律 403。直接写死，不靠按域名兜底——
    // 抖音的 CDN 域名经常换（douyinvod / zjcdn / …），表永远追不上
    info.set_header("Referer", "https://www.douyin.com/");
    Ok(info)
}

/// 从 `bit_rate` 档位里挑出和默认直链不同的清晰度 / 编码。
///
/// 每个 (短边, 编码) 只留码率最高的一档，并且只保留比默认直链更清晰的，
/// 或者同清晰度但体积更小的 H.265。
/// 作者选的封面。`cover` 是 300×400 的居中裁切小图，`cover_original_scale` 是同一张图
/// 按原比例缩放、不裁切，优先用它。`origin_cover` 多是视频首帧而不是作者选的封面，不用。
/// 地址都带签名，不能改尺寸参数换大图。
fn video_cover(video: &Value) -> String {
    ["cover_original_scale", "cover"]
        .iter()
        .map(|key| util::prefer_non_webp(util::arr_at(video, &[key, "url_list"])))
        .find(|u| !u.is_empty())
        .unwrap_or_default()
}

fn collect_formats(video: &Value, primary: &Value) -> Vec<Format> {
    let primary_key = util::str_at(primary, &["url_key"]);
    let primary_short = short_side(
        util::u32_at(primary, &["width"]),
        util::u32_at(primary, &["height"]),
    );

    let mut best: Vec<Format> = Vec::new();

    for br in util::arr_at(video, &["bit_rate"]) {
        let pa = util::get_or_null(br, &["play_addr"]);
        let Some(url) = util::arr_at(pa, &["url_list"])
            .first()
            .and_then(Value::as_str)
        else {
            continue;
        };
        if !primary_key.is_empty() && util::str_at(pa, &["url_key"]) == primary_key {
            continue;
        }

        let w = util::u32_at(pa, &["width"]);
        let h = util::u32_at(pa, &["height"]);
        // 竖屏视频 height 才是长边，统一用短边当"清晰度"
        let short = short_side(w, h);
        let codec = if util::get(br, &["is_h265"])
            .and_then(Value::as_i64)
            .unwrap_or(0)
            != 0
        {
            "H.265"
        } else {
            ""
        };
        let size = util::u64_at(pa, &["data_size"]);

        let fps = util::frame_rate(br, "FPS").max(util::frame_rate(br, "fps"));
        let bitrate = util::u64_at(br, &["bit_rate"]);
        if short < primary_short
            || (short == primary_short
                && codec.is_empty()
                && fps <= util::frame_rate(video, "fps")
                && bitrate == 0)
        {
            continue;
        }
        let mut variant = make_format(short, codec, url, size);
        variant.fps = fps;
        variant.bitrate = bitrate;
        if let Some(slot) = best.iter_mut().find(|f| {
            f.height == short
                && f.codec == codec
                && f.fps.to_bits() == fps.to_bits()
                && f.bitrate == bitrate
        }) {
            if variant.filesize > slot.filesize {
                *slot = variant;
            }
        } else {
            best.push(variant);
        }
    }
    best
}

fn make_format(short: u32, codec: &str, url: &str, size: u64) -> Format {
    Format {
        label: Format::label_for("", short, codec),
        url: url.replace("playwm", "play"),
        ext: "mp4".into(),
        height: short,
        filesize: size,
        codec: codec.to_owned(),
        ..Default::default()
    }
}

#[cfg(test)]
// 断言里比较确切的期望值是对的；扩展名断言用的是测试自己造的小写数据
#[allow(clippy::float_cmp, clippy::case_sensitive_file_extension_comparisons)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn note_urls_are_recognized() {
        assert!(looks_like_note(
            "https://www.douyin.com/note/7424432820954598707"
        ));
        assert!(looks_like_note(
            "https://www.iesdouyin.com/share/note/7424432820954598707/?from=web"
        ));
        assert!(looks_like_note(
            "https://www.iesdouyin.com/share/slides/7424432820954598707/"
        ));
        assert!(!looks_like_note(
            "https://www.iesdouyin.com/share/video/7424432820954598707/"
        ));
        assert!(!looks_like_note(
            "https://www.douyin.com/video/7424432820954598707"
        ));
    }

    #[test]
    fn extracts_id_from_every_url_shape() {
        let cases = [
            (
                "https://www.douyin.com/video/7424432820954598707",
                "7424432820954598707",
            ),
            (
                "https://www.douyin.com/note/7424432820954598707",
                "7424432820954598707",
            ),
            (
                "https://www.iesdouyin.com/share/video/7424432820954598707/?region=CN&mid=123",
                "7424432820954598707",
            ),
            (
                "https://www.douyin.com/jingxuan?modal_id=7555093909760789812",
                "7555093909760789812",
            ),
            (
                "https://so.douyin.com/video/detail?aweme_id=7139338537526136100&awemeType=0",
                "7139338537526136100",
            ),
            (
                "https://douyin.com/video/7424432820954598707",
                "7424432820954598707",
            ),
            (
                "https://m.douyin.com/share/video/7424432820954598707/",
                "7424432820954598707",
            ),
        ];
        for (url, want) in cases {
            assert_eq!(video_id_from_url(url).as_deref(), Some(want), "{url}");
        }
    }

    #[test]
    fn non_numeric_paths_yield_no_id() {
        // 跳到个人主页时不能把 "user" 当成作品 ID 拿去查接口
        assert_eq!(
            video_id_from_url("https://www.douyin.com/user/MS4wLjABAAAA"),
            None
        );
        assert_eq!(video_id_from_url("https://www.douyin.com/"), None);
        // 查询参数里的 ID 不是数字时不能拿去查接口
        assert_eq!(
            video_id_from_url("https://www.douyin.com/jingxuan?modal_id=abc"),
            None
        );
    }

    #[tokio::test]
    async fn live_and_music_subdomains_say_what_they_are() {
        let http = Http::new(
            std::sync::Arc::new(crate::Config::default()),
            Some(crate::Source::DouYin),
        )
        .unwrap();
        for (url, hint) in [
            ("https://live.douyin.com/category/123", "直播间"),
            ("https://qishui.douyin.com/s/abc/", "汽水音乐"),
        ] {
            let err = parse(&http, url).await.unwrap_err();
            assert_eq!(err.reason, crate::Reason::Unsupported, "{url}");
            assert!(err.to_string().contains(hint), "{url}: {err}");
        }
    }

    #[test]
    fn xigua_landing_urls_yield_the_aweme_id() {
        // 抖音短链跳到西瓜作品页：西瓜已并入抖音，ID 就是 aweme_id，照样走 slidesinfo
        for url in [
            "https://www.ixigua.com/7234567890123456789",
            "https://m.ixigua.com/video/7234567890123456789/?a=1",
            "https://www.iesdouyin.com/xg/video/7234567890123456789/",
        ] {
            assert_eq!(
                video_id_from_url(url).as_deref(),
                Some("7234567890123456789"),
                "{url}"
            );
        }
    }

    #[tokio::test]
    async fn desktop_link_without_id_is_unsupported_not_deleted() {
        let http = Http::new(
            std::sync::Arc::new(crate::Config::default()),
            Some(crate::Source::DouYin),
        )
        .unwrap();
        let err = parse(&http, "https://www.douyin.com/search/猫")
            .await
            .unwrap_err();
        assert_eq!(err.reason, crate::Reason::Unsupported);
    }

    #[test]
    fn builds_video_with_formats() {
        let data = json!({
            "desc": "标题",
            "video": {
                "duration": 15000,
                "play_addr_h264": {
                    "url_list": ["https://v.douyinvod.com/playwm/a.mp4"],
                    "width": 720, "height": 1280, "url_key": "k720"
                },
                "cover": { "url_list": ["https://p.douyinpic.com/c.webp", "https://p.douyinpic.com/c.jpeg"] },
                "bit_rate": [
                    { "is_h265": 0, "play_addr": {
                        "url_list": ["https://v.douyinvod.com/1080.mp4"],
                        "width": 1080, "height": 1920, "url_key": "k1080", "data_size": 5000000 } },
                    { "is_h265": 1, "play_addr": {
                        "url_list": ["https://v.douyinvod.com/720h265.mp4"],
                        "width": 720, "height": 1280, "url_key": "k720h265", "data_size": 2000000 } }
                ]
            },
            "music": { "play_url": { "url_list": ["https://music/m.mp3"] } },
            "author": { "sec_uid": "MS4w", "nickname": "作者", "avatar_thumb": { "url_list": ["https://a/av.jpg"] } }
        });

        let info = build(&data).unwrap();
        // playwm -> play: 带 wm 的是有水印版本
        assert_eq!(info.video_url, "https://v.douyinvod.com/play/a.mp4");
        assert_eq!(
            info.video_headers.get("Referer").map(String::as_str),
            Some("https://www.douyin.com/")
        );
        assert_eq!(info.duration, 15.0);
        assert_eq!(info.title, "标题");
        assert_eq!(info.author.name, "作者");
        // 封面优先非 webp
        assert!(info.cover_url.ends_with(".jpeg"));
        assert_eq!(info.music_url, "https://music/m.mp3");

        // 1080p 比默认的 720 清晰要留; 720p H.265 同清晰度但更省体积也要留
        assert_eq!(info.formats.len(), 2);
        assert!(info.formats.iter().any(|f| f.label == "1080p"));
        assert!(info.formats.iter().any(|f| f.label == "720p H.265"));
    }

    #[test]
    fn gallery_clears_video_url() {
        let data = json!({
            "desc": "图文",
            "images": [
                { "url_list": ["https://p/1.webp", "https://p/1.jpeg"],
                  "video": { "play_addr": { "url_list": ["https://v/live.mp4"] } } },
                { "url_list": ["https://p/2.jpeg"] }
            ],
            "video": {
                "play_addr": { "url_list": ["https://v/should-be-dropped.mp4"], "uri": "audio-uri" },
                "cover": { "url_list": ["https://p/c.jpeg"] }
            }
        });
        let info = build(&data).unwrap();
        assert!(info.video_url.is_empty(), "图集不该带视频地址");
        assert!(info.is_gallery());
        assert_eq!(info.images.len(), 2);
        assert_eq!(info.images[0].live_photo_url, "https://v/live.mp4");
        assert!(info.images[0].url.ends_with(".jpeg"));
        assert_eq!(info.music_url, "audio-uri");
    }

    #[test]
    fn lower_quality_formats_are_dropped() {
        let data = json!({
            "video": {
                "play_addr_h264": {
                    "url_list": ["https://v/720.mp4"], "width": 720, "height": 1280, "url_key": "k" },
                "bit_rate": [
                    { "play_addr": { "url_list": ["https://v/480.mp4"],
                      "width": 480, "height": 854, "url_key": "k480" } }
                ]
            }
        });
        let info = build(&data).unwrap();
        assert!(info.formats.is_empty(), "比默认档更低的清晰度没有意义");
    }

    #[test]
    fn empty_payload_is_reported_as_empty() {
        let err = build(&json!({"desc": "空"})).unwrap_err();
        assert_eq!(err.reason, Reason::Empty);
    }

    #[test]
    fn cover_prefers_the_uncropped_original_scale() {
        let video = json!({
            "cover": { "url_list": ["https://p/crop.jpeg"] },
            "cover_original_scale": { "url_list": ["https://p/full.webp", "https://p/full.jpeg"] },
            "origin_cover": { "url_list": ["https://p/first-frame.jpeg"] }
        });
        assert_eq!(video_cover(&video), "https://p/full.jpeg");

        let only_cropped = json!({ "cover": { "url_list": ["https://p/crop.jpeg"] } });
        assert_eq!(video_cover(&only_cropped), "https://p/crop.jpeg");
    }
}
