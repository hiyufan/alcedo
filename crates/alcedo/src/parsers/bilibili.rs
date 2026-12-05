//! 哔哩哔哩。
//!
//! 直接要 DASH 流：`playurl` 带上 `fnval=4048` 就会返回分离的音视频轨，
//! 自己列出档位交给上层合并，一次请求就能拿到 1080p 以上。只取 `durl` 的话
//! 封顶 720p，想要更高就得另起外部进程，既慢又多一层依赖。

use std::time::Duration;

use serde_json::Value;

use crate::error::{Error, Reason, Result};
use crate::http::identity::IdentitySlot;
use crate::http::{ua, Http, Req};
use crate::model::{short_side, Author, Format, Image, VideoInfo};
use crate::util;

const REFERER: &str = "https://www.bilibili.com/";

/// 设备指纹 cookie。机房 / 海外 IP 不带 buvid3 直接请求 API 会被 412。
///
/// 进程内缓存一份，免得每次解析都去领一次（多一个跨洋往返）。
static BUVID: IdentitySlot = IdentitySlot::new(Duration::from_secs(3600));

/// 解析一条哔哩哔哩分享链接。
pub async fn parse(http: &Http, url: &str) -> Result<VideoInfo> {
    match target_from_url(http, url).await? {
        Target::Video { id, page } => parse_part(http, &id, page).await,
        Target::Opus(id) => parse_opus(http, &id).await,
        Target::Assets(link) => {
            let mut info = super::bili_assets::parse(http, &link).await?;
            info.source = Some(crate::Source::BiliAssets);
            Ok(info)
        }
    }
}

/// 链接指向的是什么。
#[derive(Debug, PartialEq)]
enum Target {
    /// 视频：BV 号或 av 号，加分 P 序号（从 1 数）
    Video {
        id: String,
        page: u32,
    },
    /// 动态（图文 / 实况）：`bilibili.com/opus/<id>`、`t.bilibili.com/<id>`
    Opus(String),
    Assets(String),
}

/// 动态 ID：15 位以上的纯数字。
fn opus_id(url: &url::Url) -> Option<String> {
    let mut segs = url.path_segments()?.filter(|s| !s.is_empty());
    let first = segs.next()?;
    let id = if url.host_str() == Some("t.bilibili.com") {
        first
    } else if first == "opus" {
        segs.next()?
    } else {
        return None;
    };
    (id.len() >= 15 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_owned())
}

/// 动态（opus）：图片和实况在 `opus/detail` 里，每张图的 `live_url` 就是实况视频。
/// 没图的多半是转发视频的动态，交给视频那条路。
async fn parse_opus(http: &Http, opus_id: &str) -> Result<VideoInfo> {
    let http = http.clone().with_fixed_ua(ua::DESKTOP_FIXED);
    let cookie = ensure_buvid(&http).await;
    let cookie = cookie.as_deref();

    let url = format!("https://api.bilibili.com/x/polymer/web-dynamic/v1/opus/detail?id={opus_id}");
    let resp = api_get(&http, &url, cookie).await?;
    let code = util::i64_at(&resp, &["code"]);
    if code != 0 {
        return Err(Error::restricted(format!(
            "B 站动态接口 code={code} {}",
            util::str_at(&resp, &["message"])
        )));
    }
    // 删了 / 不存在的动态照样 code=0，只是 item 为 null
    let item = util::get(&resp, &["data", "item"])
        .filter(|v| !v.is_null())
        .ok_or_else(|| Error::deleted("B 站没有这条动态"))?;

    let mut info = opus_info(item);
    if info.images.is_empty() {
        let url = format!("https://api.bilibili.com/x/polymer/web-dynamic/v1/detail?id={opus_id}");
        let detail = api_get(&http, &url, cookie).await?;
        let bvid = util::str_at(
            &detail,
            &[
                "data",
                "item",
                "modules",
                "module_dynamic",
                "major",
                "archive",
                "bvid",
            ],
        );
        if bvid.is_empty() {
            return Err(Error::bare(Reason::Empty));
        }
        return parse_part(&http, &bvid, 1).await;
    }
    info.page_url = format!("https://www.bilibili.com/opus/{opus_id}");
    info.set_header("Referer", REFERER);
    info.set_header("User-Agent", ua::DESKTOP_FIXED);
    Ok(info)
}

/// `opus/detail` 的 item → 结果。`modules` 是 `{module_type, module_xxx}` 的数组。
fn opus_info(item: &Value) -> VideoInfo {
    let module = |ty: &str| {
        util::arr_at(item, &["modules"])
            .iter()
            .find(|m| util::str_at(m, &["module_type"]) == ty)
            .unwrap_or(&util::NULL)
    };
    let top = module("MODULE_TYPE_TOP");
    let content = module("MODULE_TYPE_CONTENT");
    let author = util::get_or_null(module("MODULE_TYPE_AUTHOR"), &["module_author"]);
    let paragraphs = util::arr_at(content, &["module_content", "paragraphs"]);

    // 顶部的图集加正文段落里的图。原图就是不带 @ 参数的地址
    let mut pics: Vec<&Value> = util::arr_at(top, &["module_top", "display", "album", "pics"])
        .iter()
        .collect();
    for para in paragraphs {
        pics.extend(util::arr_at(para, &["pic", "pics"]));
    }
    let images: Vec<Image> = pics
        .into_iter()
        .filter_map(|p| {
            let url = https(&util::str_at(p, &["url"]));
            (!url.is_empty()).then(|| Image {
                url,
                live_photo_url: https(&util::str_at(p, &["live_url"])),
            })
        })
        .collect();

    let text: String = paragraphs
        .iter()
        .flat_map(|para| util::arr_at(para, &["text", "nodes"]))
        .map(|node| util::str_at(node, &["word", "words"]))
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = if text.is_empty() {
        util::str_at(item, &["basic", "title"])
    } else {
        text.chars().take(60).collect()
    };

    VideoInfo {
        cover_url: images.first().map(|i| i.url.clone()).unwrap_or_default(),
        title,
        images,
        author: Author::new(
            util::id_at(author, &["mid"]),
            util::str_at(author, &["name"]),
            util::str_at(author, &["face"]),
        ),
        ..Default::default()
    }
}

fn https(url: &str) -> String {
    url.strip_prefix("http://")
        .map_or_else(|| url.to_owned(), |rest| format!("https://{rest}"))
}

/// 已知哔哩哔哩作品 ID 时直接解析（第一 P）。
pub async fn parse_id(http: &Http, bvid: &str) -> Result<VideoInfo> {
    parse_part(http, bvid, 1).await
}

/// 解析多 P 视频的第 `page` P（从 1 数，链接里的 `?p=`）。
///
/// 解析、清晰度、时长都按这一 P 来：以前一律给第一 P，时长还是所有分 P 加起来的。
async fn parse_part(http: &Http, bvid: &str, page: u32) -> Result<VideoInfo> {
    let http = http.clone().with_fixed_ua(ua::DESKTOP_FIXED);
    let cookie = ensure_buvid(&http).await;
    let cookie = cookie.as_deref();

    // 播放地址只依赖 cid，作品信息（标题、封面、作者）只用来填展示字段，两条线
    // 互不等待。cid 从 pagelist 拿：它只有两百来字节，比 view 快 ~27ms，这样
    // 关键路径是 pagelist → playurl，view 在旁边并行跑完。
    let view_url = format!(
        "https://api.bilibili.com/x/web-interface/view?{}",
        id_param(bvid, "aid")
    );
    let (view, early) = tokio::join!(api_get(&http, &view_url, cookie), async {
        let meta = page_part(&http, bvid, page, cookie).await?;
        let urls = play_urls(&http, bvid, meta.cid, cookie).await;
        Some((meta, urls))
    });

    // view 接口被风控（412）或失败时，不让作品信息接口单点失败拖垮整条解析：
    // pagelist + playurl 已经成功就降级用分 P 元数据先出结果，标题/作者走兜底。
    let degraded: bool;
    let data: Value;
    let pages: Vec<Value>;
    let part: Value;
    let (play, legacy) = match early {
        Some((meta, urls)) => {
            let (play, legacy) = urls;
            match view {
                Ok(v) => {
                    let code = util::i64_at(&v, &["code"]);
                    if code != 0 {
                        let msg = util::str_at(&v, &["message"]);
                        return Err(match code {
                            -404 | 62002 | 62004 => Error::deleted(msg),
                            -403 => Error::restricted(msg),
                            _ => Error::restricted(format!("B 站返回 code={code} {msg}")),
                        });
                    }
                    let d = util::get(&v, &["data"])
                        .ok_or_else(|| Error::parse("view 接口没有 data"))?;
                    let pg = util::arr_at(d, &["pages"]).to_vec();
                    let pt = pick_part(&pg, page)?.clone();
                    degraded = false;
                    data = d.clone();
                    pages = pg;
                    part = pt;
                    (play, legacy)
                }
                Err(e) => {
                    tracing::debug!(error = %e, "B 站 view 接口失败，降级用 pagelist 分 P 信息");
                    degraded = true;
                    data = Value::Null;
                    pages = Vec::new();
                    part = meta.part;
                    (play, legacy)
                }
            }
        }
        None => {
            // pagelist 没拿到（老 av 号之类），退回用 view 里的 cid 再要一次
            let v = view?;
            let code = util::i64_at(&v, &["code"]);
            if code != 0 {
                let msg = util::str_at(&v, &["message"]);
                return Err(match code {
                    -404 | 62002 | 62004 => Error::deleted(msg),
                    -403 => Error::restricted(msg),
                    _ => Error::restricted(format!("B 站返回 code={code} {msg}")),
                });
            }
            let d = util::get(&v, &["data"]).ok_or_else(|| Error::parse("view 接口没有 data"))?;
            let pg = util::arr_at(d, &["pages"]).to_vec();
            let pt = pick_part(&pg, page)?.clone();
            let cid = util::u64_at(&pt, &["cid"]);
            if cid == 0 {
                return Err(Error::parse("view 接口没有返回 cid"));
            }
            degraded = false;
            data = d.clone();
            pages = pg;
            part = pt;
            play_urls(&http, bvid, cid, cookie).await
        }
    };
    let play = play?;

    let play_code = util::i64_at(&play, &["code"]);
    if play_code != 0 {
        return Err(Error::restricted(format!(
            "B 站播放接口 code={play_code} {}",
            util::str_at(&play, &["message"])
        )));
    }
    let play_data = util::get(&play, &["data"]).ok_or_else(|| Error::parse("playurl 没有 data"))?;

    let title = if degraded {
        degraded_title(&part, page)
    } else {
        part_title(&util::str_at(&data, &["title"]), pages.len(), page, &part)
    };
    let author = if degraded {
        Author::default()
    } else {
        Author::new(
            util::id_at(&data, &["owner", "mid"]),
            util::str_at(&data, &["owner", "name"]),
            util::str_at(&data, &["owner", "face"]),
        )
    };
    let mut info = VideoInfo {
        title,
        cover_url: util::str_at(&data, &["pic"]),
        // 多 P 视频 view 里的 duration 是所有分 P 加起来的，按它估体积能差几十倍
        duration: Some(util::num_at(&part, &["duration"]))
            .filter(|&d| d > 0.0)
            .unwrap_or_else(|| util::num_at(&data, &["duration"])),
        author,
        ..Default::default()
    };

    // 浏览器能直接播的那一档：durl 是音视频合一的 mp4/flv
    if let Some(durl) = util::arr_at(play_data, &["durl"]).first() {
        info.video_url = util::str_at(durl, &["url"]);
    }
    info.formats = dash_formats(play_data);

    if info.video_url.is_empty() {
        // DASH 的每一档都是分离轨，浏览器点开是播不了的，必须另外要一条合一流。
        //
        // 这一步不能因为"已经有 formats 了"就跳过：没有它前端就没有可直接播放
        // 的地址。高度也要记下：上层靠它判断 DASH 里哪些档比这条更清晰。
        match legacy {
            Ok(p) if !p.url.is_empty() => {
                info.video_url = p.url;
                info.height = p.height;
            }
            Ok(_) => {}
            Err(e) => tracing::debug!(error = %e, "B 站合一流拿不到，只剩 DASH 档位"),
        }
    }

    if info.video_url.is_empty() && info.formats.is_empty() {
        return Err(Error::bare(Reason::Empty));
    }

    if page > 1 {
        // 上层要回源时得知道是哪一 P
        let id = Some(util::str_at(&data, &["bvid"]))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| bvid.to_owned());
        info.page_url = format!("https://www.bilibili.com/video/{id}?p={page}");
    }

    // 直链必须带 Referer，否则 CDN 一律 403
    info.set_header("Referer", REFERER);
    info.set_header("User-Agent", ua::DESKTOP_FIXED);
    Ok(info)
}

/// 选中的那一 P。`pages` 为空（老接口没给分 P 列表）时只认第一 P。
///
/// 不悄悄换成第一 P：用户要的是第几 P 就给第几 P，没有就说清楚。
fn pick_part(pages: &[Value], page: u32) -> Result<&Value> {
    if pages.is_empty() && page == 1 {
        return Ok(&util::NULL);
    }
    pages
        .get((page as usize).wrapping_sub(1))
        .ok_or_else(|| Error::deleted(format!("这个视频只有 {} P，没有第 {page} P", pages.len())))
}

/// 多 P 视频的标题带上分 P 名，不然十几个分 P 下载下来全叫一个名字。
fn part_title(title: &str, total: usize, page: u32, part: &Value) -> String {
    let name = util::str_at(part, &["part"]);
    if total > 1 && !name.is_empty() {
        format!("{title} P{page} {name}")
    } else {
        title.to_owned()
    }
}

/// view 被风控降级时的兜底标题：保留 P 序号和分 P 名，保证各 P 标题能区分开。
fn degraded_title(part: &Value, page: u32) -> String {
    let name = util::str_at(part, &["part"]);
    if name.is_empty() {
        format!("P{page}")
    } else {
        format!("P{page} {name}")
    }
}

/// 链接里的分 P 序号（`?p=13`），没有或不合法按第一 P。
fn page_number(url: &url::Url) -> u32 {
    url.query_pairs()
        .find(|(k, _)| k == "p")
        .and_then(|(_, v)| v.parse::<u32>().ok())
        .filter(|&p| p >= 1)
        .unwrap_or(1)
}

/// 从各种 B 站地址里认出是视频（BV 号 + 分 P 序号）还是动态。
async fn target_from_url(http: &Http, url: &str) -> Result<Target> {
    let host = util::host_of(url).unwrap_or_default();

    // 短链：b23.tv / bili2233.cn
    if host.ends_with("b23.tv") || host.ends_with("bili2233.cn") {
        let location = http.resolve_redirect(url).await?;
        return Box::pin(target_from_url(http, &location)).await;
    }

    let parsed = url::Url::parse(url)?;
    if super::bili_assets::matches(&parsed) {
        return Ok(Target::Assets(url.to_owned()));
    }
    // 番剧 / 电影 / 纪录片（bangumi/play/ep… ss…）和付费课程（cheese/play/…）是版权内容：
    // 只限中国大陆、不登录最多 480p、会员集只有试看。不支持，直说，别去请求接口再报
    // 一个"页面结构变了"
    if parsed.path().contains("/bangumi/play/") || parsed.path().contains("/cheese/play/") {
        return Err(Error::unsupported(
            "B 站番剧、电影、纪录片和课程是版权内容，不支持解析",
        ));
    }
    if let Some(id) = opus_id(&parsed) {
        return Ok(Target::Opus(id));
    }
    if let Some(seg) = parsed
        .path_segments()
        .and_then(|mut s| s.find(|p| p.starts_with("BV") || p.starts_with("bv")))
    {
        return Ok(Target::Video {
            id: seg.to_owned(),
            page: page_number(&parsed),
        });
    }
    // /video/av170001 这种老地址
    if let Some(av) = parsed.path_segments().and_then(|mut s| {
        // len > 2：裸 "av" 段（p[2..] 为空、all() 对空迭代器返回 true）不该被当成 ID
        s.find(|p| p.len() > 2 && p.starts_with("av") && p[2..].bytes().all(|b| b.is_ascii_digit()))
    }) {
        return Ok(Target::Video {
            id: av.to_owned(),
            page: page_number(&parsed),
        });
    }
    Err(Error::unsupported("不是有效的 B 站视频链接（没有 BV 号）"))
}

/// 领一份 buvid cookie。拿不到就裸请求试试，别因为指纹接口抽风就整条路断掉。
pub(crate) async fn ensure_buvid(http: &Http) -> Option<String> {
    if let Some(c) = http.config().bilibili_cookie.clone() {
        return Some(c);
    }
    BUVID
        .get_or_fetch(http, |http| async move { fetch_buvid(&http).await })
        .await
}

async fn fetch_buvid(http: &Http) -> Option<String> {
    let resp = http
        .send(
            Req::get("https://api.bilibili.com/x/frontend/finger/spi")
                .referer(REFERER)
                .header("User-Agent", ua::DESKTOP_FIXED),
        )
        .await
        .ok()?;
    let json = resp.json().ok()?;
    let b3 = util::str_at(&json, &["data", "b_3"]);
    if b3.is_empty() {
        return None;
    }
    let b4 = util::str_at(&json, &["data", "b_4"]);
    Some(format!("buvid3={b3}; buvid4={b4}"))
}

/// 发一个带完整伪装头的 API 请求；撞上 412 就换一份 buvid 重来一次。
async fn api_get(http: &Http, url: &str, cookie: Option<&str>) -> Result<Value> {
    for attempt in 0..2 {
        let mut req = Req::get(url)
            .referer(REFERER)
            .header("Origin", "https://www.bilibili.com")
            .header("Accept", "application/json, text/plain, */*");
        if let Some(c) = cookie {
            req = req.cookie_header(c);
        }
        let resp = http.send(req).await?;

        if resp.status.as_u16() == 412 {
            if attempt == 0 && http.config().bilibili_cookie.is_none() {
                // 风控：手上这份 buvid 被标记了，丢掉重领
                BUVID.forget();
                let _ = ensure_buvid(http).await;
                continue;
            }
            return Err(Error::blocked(
                "B 站拒绝了服务器所在网络的访问 (412)，海外服务器请配置 ALCEDO_PROXY_CN 或 ALCEDO_BILI_COOKIE",
            ));
        }
        resp.error_for_status()?;
        return resp.json();
    }
    Err(Error::blocked("B 站连续返回 412"))
}

/// 接口里的作品参数。BV 号走 `bvid=`；老的 av 号要换成纯数字——
/// 把 `av170001` 原样塞给 bvid，B 站只会回一个 -400。
///
/// av 号的参数名各接口不统一：view / pagelist 认 `aid`，playurl 只认 `avid`。
fn id_param(id: &str, aid_key: &str) -> String {
    match id.strip_prefix("av").or_else(|| id.strip_prefix("AV")) {
        Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            format!("{aid_key}={n}")
        }
        _ => format!("bvid={id}"),
    }
}

/// 选中分 P 的元数据：cid + 整条分 P JSON。
///
/// view 接口被风控（412）时，降级出结果靠的就是这份 pagelist 元数据（分 P 名、时长）。
struct PartMeta {
    cid: u64,
    part: Value,
}

/// 第 `page` P 的分 P 元数据。拿不到（含超出范围）返回 `None`，由调用方按 view 里的分 P 列表处理。
async fn page_part(http: &Http, bvid: &str, page: u32, cookie: Option<&str>) -> Option<PartMeta> {
    let url = format!(
        "https://api.bilibili.com/x/player/pagelist?{}",
        id_param(bvid, "aid")
    );
    let json = api_get(http, &url, cookie).await.ok()?;
    let idx = page.checked_sub(1)?.to_string();
    let part = util::get(&json, &["data", idx.as_str()])?;
    let cid = util::u64_at(part, &["cid"]);
    if cid == 0 {
        return None;
    }
    Some(PartMeta {
        cid,
        part: part.clone(),
    })
}

/// 两份播放地址：DASH 分轨（fnval=4048 要 DASH，fourk=1 放开 4K）和合一流。
///
/// 走 `x/player/wbi/playurl` 而不是老的 `x/player/playurl`：老接口风控严得多，
/// 同一出口连续解析几百次后稳定 412，同一时刻新接口照常返回、内容一致。
/// 新接口目前不校验 WBI 签名（w_rid / wts），哪天开始校验再补。
///
/// 两者只依赖 cid，互不等待。DASH 实际上从不带 durl，合一流几乎每次都要补，
/// 串行就是白等一个往返（实测 ~80ms），所以一起发。
async fn play_urls(
    http: &Http,
    bvid: &str,
    cid: u64,
    cookie: Option<&str>,
) -> (Result<Value>, Result<Progressive>) {
    let mut dash_url = format!(
        "https://api.bilibili.com/x/player/wbi/playurl?{}&cid={cid}\
         &qn=127&fnval=4048&fnver=0&fourk=1&otype=json",
        id_param(bvid, "avid")
    );
    if http.config().bilibili_cookie.is_none() {
        dash_url.push_str(&guest_query());
    }
    tokio::join!(
        api_get(http, &dash_url, cookie),
        legacy_durl(http, bvid, cid, cookie),
    )
}

/// 游客也要到 720p / 1080p 的 DASH 档位，返回以 `&` 开头的查询串。
///
/// `try_look=1` 是 B 站给游客"试看高清"的开关，但只有同时带上浏览器指纹参数
/// （`dm_*`）才生效，缺一个就只给 360 / 480。实测带上之后 1080p 照给，WBI
/// 签名反而不是必须的。做法照 yt-dlp（来源是 B 站自己的
/// bili-user-fingerprint.js）：这些值本来就是前端随机造的，鼠标轨迹那两项留空也能过。
fn guest_query() -> String {
    use base64::Engine;
    use rand::RngExt;

    // 对应前端 / yt-dlp 里的 string.printable（不含换行这类控制字符也不影响）
    const PRINTABLE: &[u8] =
        b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!#$%&()*+,-./:;<=>?@[]^_{|}~ ";

    let mut rng = rand::rng();
    let mut noise = |lo: usize, hi: usize| {
        let len = rng.random_range(lo..=hi);
        let raw: Vec<u8> = (0..len)
            .map(|_| PRINTABLE[rng.random_range(0..PRINTABLE.len())])
            .collect();
        let mut b64 = base64::engine::general_purpose::STANDARD.encode(raw);
        // 前端的实现会砍掉最后两个字符，照做
        b64.truncate(b64.len().saturating_sub(2));
        b64
    };
    let img_str = noise(16, 64);
    let cover_str = noise(32, 128);

    let (r, o, top) = (
        rng.random_range(0..114_i64),
        rng.random_range(0..514_i64),
        rng.random_range(0..=100_i64),
    );
    // 屏幕 1920x1080 时的 wh / of 编码；serde_json 输出本来就是紧凑的，B 站要求不能有空格
    let inter = serde_json::json!({
        "ds": [],
        "wh": [2 * 1920 + 2 * 1080 + 3 * r, 4 * 1920 - 1080 + r, r],
        "of": [3 * top + o, 4 * top + 2 * o, o],
    })
    .to_string();

    let enc = |v: &str| {
        percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC).to_string()
    };
    format!(
        "&try_look=1&dm_img_list=%5B%5D&dm_img_str={}&dm_cover_img_str={}&dm_img_inter={}",
        enc(&img_str),
        enc(&cover_str),
        enc(&inter)
    )
}

/// 浏览器能直接播放的那条合一流。
struct Progressive {
    url: String,
    /// 短边；认不出清晰度时为 0
    height: u32,
}

/// html5 平台的合一流（音视频在一起的 mp4），不登录一般给到 720p。
async fn legacy_durl(
    http: &Http,
    bvid: &str,
    cid: u64,
    cookie: Option<&str>,
) -> Result<Progressive> {
    let json = api_get(
        http,
        &format!(
            "https://api.bilibili.com/x/player/wbi/playurl?{}&cid={cid}\
             &qn=80&fnval=0&fnver=0&otype=json&platform=html5",
            id_param(bvid, "avid")
        ),
        cookie,
    )
    .await?;
    Ok(Progressive {
        url: util::str_at(&json, &["data", "durl", "0", "url"]),
        height: quality_height(util::i64_at(&json, &["data", "quality"])),
    })
}

/// 清晰度 id -> 短边。合一流的响应里只有 quality，没有宽高。
fn quality_height(qn: i64) -> u32 {
    match qn {
        6 => 240,
        16 => 360,
        32 => 480,
        64 | 74 => 720,
        80 | 112 | 116 => 1080,
        120 | 125 | 126 => 2160,
        127 => 4320,
        _ => 0,
    }
}

/// 把 DASH 的音视频轨配成一档档清晰度。
///
/// 音频固定挑码率最高的那条：它通常只有几 MB，没必要为了省那点体积让用户听个糊的。
fn dash_formats(play_data: &Value) -> Vec<Format> {
    let audios = util::arr_at(play_data, &["dash", "audio"]);
    let best_audio = audios
        .iter()
        .max_by_key(|a| util::u64_at(a, &["bandwidth"]))
        .map(|a| util::str_at(a, &["base_url"]))
        .unwrap_or_default();

    let mut out = Vec::new();
    for v in util::arr_at(play_data, &["dash", "video"]) {
        let video_url = util::first_str(v, &[&["base_url"], &["baseUrl"]]);
        if video_url.is_empty() {
            continue;
        }
        let height = util::u32_at(v, &["height"]);
        let width = util::u32_at(v, &["width"]);
        let short = short_side(width, height);
        let codec = match util::i64_at(v, &["codecid"]) {
            12 => "H.265",
            13 => "AV1",
            _ => "",
        };

        out.push(Format {
            label: quality_label(util::i64_at(v, &["id"]), short, codec),
            url: String::new(), // 音视频分离，必须合并
            ext: "mp4".into(),
            height: short,
            // bandwidth 是 bit/s，乘时长才是体积；这里拿不到时长就留 0，
            // 宁可不显示也别显示一个错的数
            filesize: 0,
            codec: codec.to_owned(),
            video_url,
            audio_url: best_audio.clone(),
            fps: util::frame_rate(v, "frameRate"),
            bitrate: util::u64_at(v, &["bandwidth"]),
        });
    }
    out
}

/// B 站的清晰度 id → 展示名。
fn quality_label(id: i64, short: u32, codec: &str) -> String {
    let base = match id {
        127 => "8K".to_string(),
        126 => "杜比视界".to_string(),
        125 => "HDR".to_string(),
        120 => "4K".to_string(),
        116 => "1080p60".to_string(),
        112 => "1080p+".to_string(),
        80 => "1080p".to_string(),
        74 => "720p60".to_string(),
        64 => "720p".to_string(),
        32 => "480p".to_string(),
        16 => "360p".to_string(),
        _ if short > 0 => format!("{short}p"),
        _ => "未知".to_string(),
    };
    if codec.is_empty() {
        base
    } else {
        format!("{base} {codec}")
    }
}

#[cfg(test)]
// 断言里比较确切的期望值是对的，浮点相等在这儿不是隐患
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn av_ids_use_the_aid_parameter() {
        assert_eq!(id_param("BV1GJ411x7h7", "aid"), "bvid=BV1GJ411x7h7");
        assert_eq!(id_param("av170001", "aid"), "aid=170001");
        assert_eq!(id_param("AV2", "avid"), "avid=2");
        // 不是纯数字的别误判
        assert_eq!(id_param("avatar", "aid"), "bvid=avatar");
    }

    #[test]
    fn guest_query_shape() {
        let q = guest_query();
        assert!(q.starts_with("&try_look=1&"), "{q}");
        let inter = q.split("dm_img_inter=").nth(1).unwrap();
        let inter = percent_encoding::percent_decode_str(inter)
            .decode_utf8()
            .unwrap();
        assert!(!inter.contains(' '), "B 站要紧凑 JSON: {inter}");
        let v: Value = serde_json::from_str(&inter).unwrap();
        assert_eq!(v["wh"].as_array().unwrap().len(), 3);
        assert_eq!(v["of"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn progressive_quality_maps_to_short_side() {
        assert_eq!(quality_height(64), 720);
        assert_eq!(quality_height(80), 1080);
        assert_eq!(quality_height(999), 0);
    }

    #[test]
    fn quality_labels() {
        assert_eq!(quality_label(120, 2160, ""), "4K");
        assert_eq!(quality_label(80, 1080, "AV1"), "1080p AV1");
        assert_eq!(quality_label(999, 540, ""), "540p");
    }

    #[test]
    fn dash_pairs_video_with_best_audio() {
        let data = json!({
            "dash": {
                "audio": [
                    {"base_url": "https://a/low.m4s", "bandwidth": 64000},
                    {"base_url": "https://a/high.m4s", "bandwidth": 320000}
                ],
                "video": [
                    {"base_url": "https://v/1080.m4s", "id": 80, "width": 1920, "height": 1080, "codecid": 7},
                    {"base_url": "https://v/1080av1.m4s", "id": 80, "width": 1920, "height": 1080, "codecid": 13}
                ]
            }
        });
        let fmts = dash_formats(&data);
        assert_eq!(fmts.len(), 2);
        for f in &fmts {
            assert!(f.needs_merge(), "DASH 档位必须标成需要合并");
            assert_eq!(f.audio_url, "https://a/high.m4s", "音频要挑码率最高的");
            assert_eq!(f.height, 1080);
        }
        assert_eq!(fmts[1].codec, "AV1");
    }

    #[test]
    fn dash_skips_entries_without_url() {
        let data = json!({"dash": {"audio": [], "video": [{"id": 80, "height": 1080}]}});
        assert!(dash_formats(&data).is_empty());
    }

    fn video(id: &str, page: u32) -> Target {
        Target::Video {
            id: id.to_owned(),
            page,
        }
    }

    #[test]
    fn opus_images_live_photos_and_text() {
        let item = json!({
            "basic": {"title": "备用标题"},
            "modules": [
                {"module_type": "MODULE_TYPE_AUTHOR",
                 "module_author": {"mid": 42, "name": "UP 主", "face": "https://i0.hdslb.com/f.jpg"}},
                {"module_type": "MODULE_TYPE_TOP",
                 "module_top": {"display": {"album": {"pics": [
                     {"url": "http://i0.hdslb.com/bfs/new_dyn/a.jpg",
                      "live_url": "http://i0.hdslb.com/bfs/live/a.mov"}
                 ]}}}},
                {"module_type": "MODULE_TYPE_CONTENT",
                 "module_content": {"paragraphs": [
                     {"text": {"nodes": [{"word": {"words": "今天的  "}}, {"word": {"words": "实况"}}]}},
                     {"pic": {"pics": [{"url": "https://i0.hdslb.com/bfs/new_dyn/b.jpg"}]}}
                 ]}}
            ]
        });
        let info = opus_info(&item);
        assert_eq!(info.images.len(), 2);
        assert_eq!(info.images[0].url, "https://i0.hdslb.com/bfs/new_dyn/a.jpg");
        assert_eq!(
            info.images[0].live_photo_url,
            "https://i0.hdslb.com/bfs/live/a.mov"
        );
        assert!(info.images[1].live_photo_url.is_empty());
        assert_eq!(info.title, "今天的 实况");
        assert_eq!(info.author.name, "UP 主");
        assert_eq!(info.author.uid, "42");
        assert_eq!(info.cover_url, info.images[0].url);
    }

    #[test]
    fn opus_without_text_falls_back_to_basic_title() {
        let item = json!({"basic": {"title": "备用标题"}, "modules": []});
        assert_eq!(opus_info(&item).title, "备用标题");
    }

    #[test]
    fn opus_ids_need_15_digits() {
        let parse = |u: &str| opus_id(&url::Url::parse(u).unwrap());
        assert_eq!(
            parse("https://t.bilibili.com/1012345678901234567").as_deref(),
            Some("1012345678901234567")
        );
        assert_eq!(parse("https://www.bilibili.com/opus/123"), None);
        assert_eq!(parse("https://www.bilibili.com/video/BV1xx411c7mD"), None);
        assert_eq!(parse("https://t.bilibili.com/"), None);
    }

    #[test]
    fn degraded_title_keeps_part_number_and_name() {
        let with_name = json!({"part": "01-1.0 引言"});
        assert_eq!(degraded_title(&with_name, 13), "P13 01-1.0 引言");
        let empty_name = json!({"part": ""});
        assert_eq!(degraded_title(&empty_name, 1), "P1");
    }

    #[test]
    fn selected_part_and_its_title() {
        let pages = vec![
            json!({"cid": 11, "part": "开场", "duration": 60}),
            json!({"cid": 22, "part": "正片", "duration": 600}),
        ];
        assert_eq!(util::u64_at(pick_part(&pages, 2).unwrap(), &["cid"]), 22);
        // 没有这一 P 要说清楚，不能悄悄换成第一 P
        assert_eq!(pick_part(&pages, 3).unwrap_err().reason, Reason::Deleted);
        assert_eq!(pick_part(&pages, 0).unwrap_err().reason, Reason::Deleted);
        // 老接口没给分 P 列表时第一 P 照常
        assert!(pick_part(&[], 1).is_ok());

        assert_eq!(part_title("合集", 2, 2, &pages[1]), "合集 P2 正片");
        assert_eq!(part_title("单 P", 1, 1, &pages[0]), "单 P");
    }

    #[tokio::test]
    async fn copyrighted_pgc_and_course_links_are_unsupported() {
        let http = Http::new(
            std::sync::Arc::new(crate::Config::default()),
            Some(crate::Source::BiliBili),
        )
        .unwrap();
        for u in [
            "https://www.bilibili.com/bangumi/play/ep123456",
            "https://m.bilibili.com/bangumi/play/ss4321",
            "https://www.bilibili.com/cheese/play/ep99",
        ] {
            let err = target_from_url(&http, u).await.unwrap_err();
            assert_eq!(err.reason, Reason::Unsupported, "{u}");
        }
    }

    #[tokio::test]
    async fn bvid_extracted_from_page_urls() {
        let http = Http::new(
            std::sync::Arc::new(crate::Config::default()),
            Some(crate::Source::BiliBili),
        )
        .unwrap();
        assert_eq!(
            target_from_url(&http, "https://www.bilibili.com/video/BV1xx411c7mD/?spm=1")
                .await
                .unwrap(),
            video("BV1xx411c7mD", 1)
        );
        assert_eq!(
            target_from_url(&http, "https://m.bilibili.com/video/av170001")
                .await
                .unwrap(),
            video("av170001", 1)
        );
        // 多 P：链接里的 ?p= 要带下去，不合法的按第一 P
        assert_eq!(
            target_from_url(
                &http,
                "https://www.bilibili.com/video/BV1xx411c7mD?p=13&spm=1"
            )
            .await
            .unwrap(),
            video("BV1xx411c7mD", 13)
        );
        assert_eq!(
            target_from_url(&http, "https://www.bilibili.com/video/BV1xx411c7mD?p=0")
                .await
                .unwrap(),
            video("BV1xx411c7mD", 1)
        );
        // 动态
        for u in [
            "https://www.bilibili.com/opus/1012345678901234567",
            "https://m.bilibili.com/opus/1012345678901234567?spm=x",
            "https://t.bilibili.com/1012345678901234567",
        ] {
            assert_eq!(
                target_from_url(&http, u).await.unwrap(),
                Target::Opus("1012345678901234567".into()),
                "{u}"
            );
        }
        assert!(
            target_from_url(&http, "https://www.bilibili.com/read/cv123")
                .await
                .is_err()
        );
        // 裸 "av" 段不是 ID（空串对 all() 返回 true 的老坑），该报"没有 BV 号"
        assert!(target_from_url(&http, "https://www.bilibili.com/video/av")
            .await
            .is_err());
    }
}
