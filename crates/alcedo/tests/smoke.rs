//! 真打平台接口的冒烟测试。
//!
//! 全部 `#[ignore]`：这些用例依赖外部服务，会因为对方改版、限流、地区封锁而红，
//! 不该卡住 CI。但它们是唯一能证明"解析器对着**现在的**线上站点还管用"的东西——
//! 单元测试用的是固定样本，平台改了结构它们照样全绿。
//!
//! ```bash
//! cargo test -p alcedo --test smoke -- --ignored --nocapture
//! cargo test -p alcedo --test smoke -- --ignored bilibili --nocapture   # 只跑一个
//! ```
//!
//! 国内平台在境外机器上跑需要 `ALCEDO_PROXY_CN` 或 `ALCEDO_RELAY_CN`，YouTube / X 这些在国内需要 `ALCEDO_PROXY`。

use alcedo::{Client, VideoInfo};

async fn parse(url: &str) -> VideoInfo {
    let client = Client::new().expect("初始化失败");
    match client.parse(url).await {
        Ok(info) => {
            println!("\n=== {url}");
            println!("  标题   : {}", info.title);
            println!("  作者   : {}", info.author.name);
            println!("  时长   : {:.1}s", info.duration);
            println!("  视频   : {}", truncate(&info.video_url));
            println!("  图集   : {} 张", info.images.len());
            for f in &info.formats {
                println!(
                    "  档位   : {} {}",
                    f.label,
                    if f.needs_merge() { "(需合并)" } else { "" }
                );
            }
            info
        }
        Err(e) => panic!("{url} 解析失败 [{}] {e}", e.reason),
    }
}

/// 直链真的打得开：带上解析给的请求头拉前 1KB，必须 2xx。
///
/// 只验证"解析出了地址"不够——地址缺了 Referer / cookie 照样 403，用户点下载才发现。
/// 顺带按 `serve /media` 代理的做法（只按 CDN 域名补 Referer + 固定 UA）再拉一次，
/// 结果打出来，代理那条路坏了也能看见。
async fn assert_playable(info: &VideoInfo) {
    let url = if info.video_url.is_empty() {
        match info.images.first() {
            Some(img) => img.url.clone(),
            None => return,
        }
    } else {
        info.video_url.clone()
    };
    let cfg = std::sync::Arc::new(alcedo::Config::from_env());
    // 不指定平台：和下载 / 代理一样从本机直连 CDN，不走国内中继
    let http = alcedo::http::Http::new(cfg, None).expect("初始化失败");

    let mut req = alcedo::http::Req::get(&url).head_bytes(1024);
    for (k, v) in &info.video_headers {
        req = req.header(k, v);
    }
    let with_headers = http.send(req).await.map(|r| r.status.as_u16());

    let mut proxy_like = alcedo::http::Req::get(&url)
        .head_bytes(1024)
        .header("User-Agent", alcedo::http::ua::DESKTOP_FIXED);
    if let Some(r) = alcedo::parsers::referer_for(&url) {
        proxy_like = proxy_like.header("Referer", r);
    }
    let via_proxy = http.send(proxy_like).await.map(|r| r.status.as_u16());
    println!(
        "  可播放 : 带解析请求头 {:?} / 按代理补头 {:?}  ({})",
        with_headers,
        via_proxy,
        truncate(&url)
    );

    match with_headers {
        Ok(code) => assert!(
            (200..300).contains(&code),
            "直链带着解析给的请求头也打不开: HTTP {code} {}",
            truncate(&url)
        ),
        Err(e) => panic!("直链拉不下来 [{}] {e}: {}", e.reason, truncate(&url)),
    }
}

fn truncate(s: &str) -> String {
    if s.chars().count() <= 100 {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(100).collect::<String>())
    }
}

/// 一条解析结果至少要能用：有内容、有标题、地址是 http(s)。
fn assert_usable(info: &VideoInfo) {
    assert!(
        !info.video_url.is_empty() || !info.images.is_empty() || !info.formats.is_empty(),
        "什么都没解析出来"
    );
    if !info.video_url.is_empty() {
        assert!(
            info.video_url.starts_with("http"),
            "视频地址不是 http(s): {}",
            info.video_url
        );
    }
    for f in &info.formats {
        assert!(
            !f.url.is_empty() || f.needs_merge(),
            "档位 {} 既没有直链也没有分离轨",
            f.label
        );
    }
}

#[tokio::test]
#[ignore = "要联网"]
async fn bilibili() {
    let info = parse("https://www.bilibili.com/video/BV1GJ411x7h7").await;
    assert_usable(&info);
    assert_playable(&info).await;
    assert!(!info.title.is_empty());
    assert!(!info.author.name.is_empty());
    // 直链不带 Referer 会被 CDN 403
    assert_eq!(
        info.video_headers.get("Referer").map(String::as_str),
        Some("https://www.bilibili.com/")
    );
    // 浏览器要能直接播，不能只给分离轨
    assert!(!info.video_url.is_empty(), "缺少可直接播放的地址");
}

#[tokio::test]
#[ignore = "要联网"]
async fn youtube() {
    let info = parse("https://www.youtube.com/watch?v=dQw4w9WgXcQ").await;
    assert_usable(&info);
    assert!(
        info.duration > 200.0 && info.duration < 220.0,
        "时长不对: {}",
        info.duration
    );
    // 不跑 JS 也该拿到完整的清晰度阶梯。
    //
    // 这条红了先看是不是出口 IP 被 YouTube 限流了：被限流时所有 InnerTube 客户端
    // 都只下发 HLS 清单，解析器会退化成"能播但没档位"。换个出口或配
    // ALCEDO_YOUTUBE_COOKIE 再跑一次，还是红才是解析器的问题。
    assert!(
        info.formats.len() > 5,
        "只拿到 {} 个档位（video_url 是否为 manifest.googlevideo.com？那就是被限流了）",
        info.formats.len()
    );
    assert!(
        info.formats.iter().any(|f| f.height >= 1080),
        "没有 1080p 以上"
    );
    assert!(
        info.formats.iter().any(|f| f.label.contains("音频")),
        "没有纯音频档"
    );
}

/// 多 P 视频按 `?p=` 取那一 P（issue #30）。fixture 是 issue 里给的验证用例。
#[tokio::test]
#[ignore = "要联网"]
async fn bilibili_multi_part() {
    let p1 = parse("https://www.bilibili.com/video/BV1GY4y1V7P8/?p=1").await;
    let p13 = parse("https://www.bilibili.com/video/BV1GY4y1V7P8/?p=13").await;
    assert_usable(&p13);
    assert!(p13.title.contains("P13"), "标题没带上分 P: {}", p13.title);
    assert!(
        p13.page_url.contains("p=13"),
        "page_url 丢了分 P: {}",
        p13.page_url
    );
    // 签名直链每次都变，比字符串说明不了什么；比分 P 标题和时长
    assert_ne!(p1.title, p13.title, "第 13 P 拿到的还是第一 P");
    println!(
        "  P1 时长 {:.1}s / P13 时长 {:.1}s",
        p1.duration, p13.duration
    );
    assert_playable(&p13).await;
}

/// 抖音是本项目最核心也最容易被打穿的平台，必须有实网覆盖。
///
/// 用的是 `www.douyin.com/video/<aweme_id>` 这种干净形式，不是 App 里复制出来的
/// `v.douyin.com` 短链——短链跳转后的地址带 `did` / `iid` / `u_code` 这些设备和
/// 用户标识，不该进仓库。短链那条路由 `douyin_short_link` 单独覆盖。
#[tokio::test]
#[ignore = "要联网"]
async fn douyin() {
    let info = parse("https://www.douyin.com/video/7688656311999812837").await;
    assert_usable(&info);
    assert_playable(&info).await;
    assert!(!info.title.is_empty(), "标题为空");
    assert!(!info.author.name.is_empty(), "作者为空");
    assert!(info.duration > 0.0, "时长没取到");

    // 直链必须带 Referer，抖音 CDN 缺了一律 403
    assert_eq!(
        info.video_headers.get("Referer").map(String::as_str),
        Some("https://www.douyin.com/")
    );
    // playwm 是带水印的那一版，绝不能出现在结果里
    assert!(
        !info.video_url.contains("playwm"),
        "拿到了带水印的地址: {}",
        info.video_url
    );
}

/// 西瓜已并入抖音，作品 ID 就是 aweme_id：西瓜链接解析走抖音的 slidesinfo 接口。
/// 拿上面那条抖音作品的 ID 拼成西瓜链接，验证整条路通。
#[tokio::test]
#[ignore = "要联网"]
async fn xigua_routes_through_douyin() {
    let info = parse("https://www.ixigua.com/7688656311999812837").await;
    assert_usable(&info);
    assert!(!info.title.is_empty(), "标题为空");
}

/// 头条视频和西瓜一样并入了抖音，作品 ID 就是 aweme_id。
#[tokio::test]
#[ignore = "要联网"]
async fn toutiao_video_routes_through_douyin() {
    let info = parse("https://m.toutiao.com/video/7505382061495176511/").await;
    assert_eq!(info.source, Some(alcedo::Source::TouTiao));
    assert!(!info.video_url.is_empty(), "头条视频要拿到直链");
    assert_usable(&info);
    assert_playable(&info).await;
}

/// App「复制链接」的短链跳到微头条，取帖子里的全部图片。
#[tokio::test]
#[ignore = "要联网"]
async fn toutiao_post_short_link() {
    let client = Client::new().expect("初始化失败");
    match client.parse("https://m.toutiao.com/is/4L87OofBqBQ/").await {
        Ok(info) => {
            println!("微头条 -> {}（{} 张图）", info.title, info.images.len());
            assert!(!info.images.is_empty(), "微头条要拿到图片");
            assert_usable(&info);
            assert_playable(&info).await;
        }
        // 短链有有效期，过期了是内容的问题不是解析器的问题
        Err(e) if e.reason == alcedo::Reason::Deleted => {
            println!("短链已过期（{e}），跳过");
        }
        Err(e) => panic!("微头条短链解析失败 [{}] {e}", e.reason),
    }
}

/// 短链要能跟到作品 ID。这条和上面那条走的是不同的分支。
///
/// 注意这里只验证"跟得到、解析得出"，不断言具体内容——短链本身可能过期。
#[tokio::test]
#[ignore = "要联网"]
async fn douyin_short_link() {
    let client = Client::new().expect("初始化失败");
    match client.parse("https://v.douyin.com/VYilKlUCpgw/").await {
        Ok(info) => {
            println!("短链 -> {}", info.title);
            assert_usable(&info);
        }
        // 短链有有效期，过期了是内容的问题不是解析器的问题
        Err(e) if e.reason == alcedo::Reason::Deleted => {
            println!("短链已过期（{e}），跳过");
        }
        Err(e) => panic!("短链解析失败 [{}] {e}", e.reason),
    }
}

#[tokio::test]
#[ignore = "要联网"]
async fn acfun() {
    let info = parse("https://www.acfun.cn/v/ac36935385").await;
    assert_usable(&info);
    assert_playable(&info).await;
    assert!(info.video_url.contains(".m3u8"), "AcFun 给的应该是 HLS");
    assert!(!info.author.name.is_empty());
}

#[tokio::test]
#[ignore = "要联网"]
async fn pearvideo() {
    let info = parse("https://www.pearvideo.com/detail_1742158").await;
    assert_usable(&info);
    assert_playable(&info).await;
    assert!(!info.title.is_empty(), "标题是并发从详情页取的，不该为空");
    assert!(
        info.video_url.contains("cont-"),
        "时间戳没换成 cont-<id>，地址是打不开的"
    );
}

#[tokio::test]
#[ignore = "要联网"]
async fn vimeo() {
    let info = parse("https://vimeo.com/76979871").await;
    assert_usable(&info);
    assert_playable(&info).await;
    assert!(!info.title.is_empty());
}

#[tokio::test]
#[ignore = "要联网"]
async fn dailymotion() {
    // 上一条 fixture xb9ctgi 在 2026-09 被 Dailymotion 下架（410 DM005，
    // "removed due to a breach of the Terms of Use"），换这条 2020 年的老视频。
    // 挑 fixture 的标准：够老（活得久）、全球可看（DM005 "Content rejected"
    // 也会报地区/版权限制，别选只有部分地区能看的）。
    let info = parse("https://www.dailymotion.com/video/x7witr7").await;
    assert_usable(&info);
}

/// TikTok 官方嵌入文档里的示例视频，2019 年发的，活得够久。
#[tokio::test]
#[ignore = "要联网"]
async fn tiktok() {
    let info = parse("https://www.tiktok.com/@scout2015/video/6718335390845095173").await;
    assert_usable(&info);
    assert_playable(&info).await;
    assert!(!info.author.name.is_empty(), "作者为空");
    // 直链带签名且校验 Referer，缺了 CDN 一律 403
    assert_eq!(
        info.video_headers.get("Referer").map(String::as_str),
        Some("https://www.tiktok.com/")
    );
}

/// 那颗破了点赞纪录的鸡蛋（2019），平台史上最出名的帖子之一，不会被删。
/// 机房 IP 常被 media/info 接口挡，挡了会退到 OG 标签兜底，所以这里只要求
/// "拿得到东西"，不要求多图和档位。
#[tokio::test]
#[ignore = "要联网"]
async fn instagram() {
    let info = parse("https://www.instagram.com/p/BsOGulcndj-/").await;
    assert_usable(&info);
    assert_playable(&info).await;
}

/// 2014 年奥斯卡那张自拍，转发量常年排前几，不会被删。是图片推文。
#[tokio::test]
#[ignore = "要联网"]
async fn twitter() {
    let info = parse("https://x.com/TheEllenShow/status/440322224407314432").await;
    assert_usable(&info);
    assert_playable(&info).await;
    assert!(!info.images.is_empty(), "这条推文带图，图集不该为空");
    assert!(!info.author.name.is_empty(), "作者为空");
}

/// 微博视频走 h5 组件接口（`/tv/show/<oid>`），和普通博文是两条路。
#[tokio::test]
#[ignore = "要联网"]
async fn weibo_video() {
    let info = parse("https://weibo.com/tv/show/1034:4797699866951785").await;
    assert_usable(&info);
    assert_playable(&info).await;
    assert!(!info.title.is_empty(), "标题为空");
}

/// 微博手机站链接。以前 `weibo.cn` 整个登记给了绿洲（已停运），m.weibo.cn 的链接全被分错。
#[tokio::test]
#[ignore = "要联网"]
async fn weibo_mobile() {
    let info = parse("https://m.weibo.cn/7827771738/N4xlMvjhI").await;
    assert_usable(&info);
    assert!(!info.author.name.is_empty(), "作者为空");
}

/// 普通博文（`weibo.com/<uid>/<mblogid>`），走 m 站接口。
#[tokio::test]
#[ignore = "要联网"]
async fn weibo_post() {
    let info = parse("https://weibo.com/7827771738/N4xlMvjhI").await;
    assert_usable(&info);
    assert_playable(&info).await;
    assert!(!info.author.name.is_empty(), "作者为空");
}

/// 不存在的内容要报 `deleted`，不能报成"解析器过期"。
#[tokio::test]
#[ignore = "要联网"]
async fn missing_content_is_classified_as_deleted() {
    let client = Client::new().unwrap();
    let err = client
        .parse("https://www.youtube.com/watch?v=aaaaaaaaaaa")
        .await
        .expect_err("这个 ID 不该存在");
    println!("得到: [{}] {err}", err.reason);
    assert_ne!(
        err.reason,
        alcedo::Reason::Parse,
        "内容不存在被误报成解析器过期，站长会去查一个不存在的问题"
    );
}

/// 匿名 ttwid 能不能领到。这条不需要真实作品链接，所以能常态验证。
#[tokio::test]
#[ignore = "要联网"]
async fn bytedance_guest_identity() {
    let cfg = std::sync::Arc::new(alcedo::Config::from_env());
    let http = alcedo::http::Http::new(cfg, Some(alcedo::Source::DouYin)).unwrap();

    // ttwid 注册端点对机房 IP 是间歇性抽风（同一台 runner 上一轮还能领到，
    // 下一轮就空手而归），连着几次都领不到才说明真改了规则
    let mut ttwid = None;
    for attempt in 1..=3 {
        alcedo::http::identity::forget_bytedance();
        match alcedo::http::identity::bytedance_ttwid(&http).await {
            Some(t) => {
                ttwid = Some(t);
                break;
            }
            None if attempt < 3 => tokio::time::sleep(std::time::Duration::from_secs(3)).await,
            None => {}
        }
    }
    let Some(ttwid) = ttwid else {
        panic!("重试 3 次都领不到 ttwid——这个端点一直是免签名的，挂了说明抖音改了规则");
    };
    assert!(ttwid.len() > 20, "收到的游客身份长度异常");

    // 第二次该走缓存，不再发请求
    let second = alcedo::http::identity::bytedance_ttwid(&http).await;
    assert_eq!(
        second.as_deref(),
        Some(ttwid.as_str()),
        "同一份身份该被复用"
    );
}

/// Public examples for the original assets, catalogs and live quality paths.
#[tokio::test]
#[ignore = "requires public platform APIs"]
async fn native_artwork_and_directories() {
    let client = Client::new().unwrap();
    for (link, source) in [
        (
            "https://music.apple.com/cn/album/midnights/1645937249",
            "applemusic",
        ),
        (
            "https://y.qq.com/n/ryqq_v2/songDetail/004AcnOZ1c6wfq",
            "qqmusic",
        ),
        ("https://y.music.163.com/m/song?id=186016", "netease"),
        (
            "https://store.line.me/stickershop/product/5428032/en",
            "line",
        ),
        (
            "https://www.pinterest.com/pin/664281013778109217/",
            "pinterest",
        ),
        ("https://7tv.app/emote-sets/global","7tv"),
        ("https://betterttv.com/emotes/global","bttv"),
        ("https://www.frankerfacez.com/set/global","ffz"),
        ("https://discord.com/sticker-packs/847199849233514549","discord"),
        ("https://fonts.gstatic.com/s/e/notoemoji/latest/1f600/512.webp","notoemoji"),
        ("https://www.miyoushe.com/ys/article/58035676","miyoushe"),
        ("https://www.bilibili.com/h5/mall/suit/detail?id=213431001","bilibiliassets"),
        ("https://sketch.pixiv.net/@acesel","pixivsketch"),
        ("https://mp.weixin.qq.com/s/h25Em2pv92Vowyt5ki_ISQ","wechatmp"),
        ("https://weixin.qq.com/sph/AYtCGrpUgl","wechatchannels"),
        ("https://portal-drcn.music.dbankcloud.cn/music-apph5-service/h5/index.html#/musicshare/1?id=2168177","huaweimusic"),
        ("https://hyp-api.mihoyo.com/hyp/hyp-connect/api/getAllGameBasicInfo?game_id=1Z8W5NHUQb","hoyoplay"),
        ("https://prod-alicdn-gamestarter.kurogame.com/launcher/launcher/50004_obOHXFrFanqsaIEOmuKroCcbZkQRBC7c/G153/index.json","wutheringwaves"),
        ("https://h5.m.goofish.com/item?itemId=977343683777&id=977343683777","goofish"),
        ("https://t.me/telegram/459", "telegram"),
        ("https://store.steampowered.com/app/620", "steam"),
        ("https://www.pixiv.net/ranking.php?mode=daily", "pixiv"),
        ("https://video.weishi.qq.com/5D41bben", "weishi"),
    ] {
        let info = client
            .parse(link)
            .await
            .unwrap_or_else(|err| panic!("{source}: {err}"));
        assert_eq!(info.source.unwrap().as_str(), source);
        if info.is_directory {
            assert!(!info.entries.is_empty(), "{source}");
        } else {
            assert!(
                !info.assets.is_empty() || !info.video_url.is_empty() || !info.images.is_empty(),
                "{source}"
            );
        }
    }
}
