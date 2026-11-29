//! Official launcher backgrounds and public MiYouShe post images.
use super::assets::{cdn, collection, digits};
use super::stickers::identifier;
use crate::{http::Http, util, AssetKind, Error, MediaAsset, Result, VideoInfo};

const HOYO: &str = "https://hyp-api.mihoyo.com/hyp/hyp-connect/api/getAllGameBasicInfo";
const WUWA: &str = "https://prod-alicdn-gamestarter.kurogame.com/launcher";
const PROJECT: &str = "50004_obOHXFrFanqsaIEOmuKroCcbZkQRBC7c/G153";
const GAMES: [(&str, &str, &str); 4] = [
    ("1Z8W5NHUQb", "hk4e_cn", "原神"),
    ("64kMb5iAWu", "hkrpg_cn", "崩坏：星穹铁道"),
    ("x6znKlJ0xK", "nap_cn", "绝区零"),
    ("osvnlOc0S8", "bh3_cn", "崩坏 3"),
];

/// Resolve the selected game's current HoYoPlay backgrounds.
pub async fn hoyo(http: &Http, link: &str) -> Result<VideoInfo> {
    let url = url::Url::parse(link)?;
    if url.path() != "/hyp/hyp-connect/api/getAllGameBasicInfo" {
        return Err(Error::unsupported("请提供启动器游戏配置链接"));
    }
    let wanted = util::query_param(link, "game_id")?;
    let (id, biz, title) = GAMES
        .iter()
        .find(|g| g.0 == wanted)
        .ok_or_else(|| Error::unsupported("未知的 HoYoPlay 游戏"))?;
    let data = http
        .get_json(&format!(
            "{HOYO}?launcher_id=jGHBHlcOq1&language=zh-cn&game_id={id}"
        ))
        .await?;
    let mut assets = Vec::new();
    for row in util::arr_at(&data, &["data", "game_info_list"])
        .iter()
        .filter(|v| v["game"]["biz"] == **biz)
    {
        for bg in util::arr_at(row, &["backgrounds"]) {
            for (field, kind) in [
                ("background", AssetKind::Image),
                ("theme", AssetKind::Image),
                ("video", AssetKind::Video),
            ] {
                if let Some(url) = bg[field]["url"].as_str().filter(|u| !u.is_empty()) {
                    let u = cdn(url, &["launcher-webstatic.mihoyo.com"])?;
                    if !assets.iter().any(|a: &MediaAsset| a.url == u) {
                        assets.push(MediaAsset::new(kind, u));
                    }
                }
            }
        }
    }
    collection(format!("{title} · HoYoPlay"), assets)
}

/// Resolve the current global Wuthering Waves launcher background.
pub async fn wuwa(http: &Http, link: &str) -> Result<VideoInfo> {
    let mut u = url::Url::parse(link)?;
    u.set_query(None);
    u.set_fragment(None);
    let config = format!("{WUWA}/launcher/{PROJECT}/index.json");
    if u.as_str() != config {
        return Err(Error::unsupported("请使用鸣潮国际服当前启动器配置链接"));
    }
    let index = http.get_json(&config).await?;
    let rev = util::str_at(&index, &["functionCode", "background"]);
    if !identifier(&rev, 128) {
        return Err(Error::parse("鸣潮背景版本无效"));
    }
    let bg = http
        .get_json(&format!("{WUWA}/{PROJECT}/background/{rev}/en.json"))
        .await?;
    if bg["functionSwitch"] != 1 {
        return Err(Error::empty());
    }
    let allowed = [
        "hw-pcdownload-qcloud.aki-game.net",
        "pcdownload-huoshan.aki-game.net",
    ];
    let kind = match bg["backgroundFileType"].as_u64() {
        Some(1) => AssetKind::Image,
        Some(2) => AssetKind::Video,
        _ => return Err(Error::unsupported("未知壁纸类型")),
    };
    let mut assets = vec![MediaAsset::new(
        kind,
        cdn(&util::str_at(&bg, &["backgroundFile"]), &allowed)?,
    )];
    if kind == AssetKind::Video {
        if let Some(s) = bg["firstFrameImage"].as_str().filter(|s| !s.is_empty()) {
            assets.push(MediaAsset::new(AssetKind::Image, cdn(s, &allowed)?));
        }
    }
    collection("鸣潮 · 国际服启动器".into(), assets)
}

/// Extract original images belonging to one public MiYouShe article.
pub async fn miyoushe(http: &Http, link: &str) -> Result<VideoInfo> {
    let u = url::Url::parse(link)?;
    let mut path = u.path().trim_end_matches('/').to_owned();
    if let Some(hash) = u.fragment().filter(|s| s.starts_with('/')) {
        let hash = hash.split('?').next().unwrap_or(hash);
        if hash.starts_with("/article/") {
            path.push_str(hash);
        } else {
            path = hash.into();
        }
    }
    let p: Vec<_> = path.trim_matches('/').split('/').collect();
    let [game, "article", id] = p.as_slice() else {
        return Err(Error::unsupported("请提供米游社单篇帖子"));
    };
    let gid = match *game {
        "bh3" => 1,
        "ys" => 2,
        "bh2" => 3,
        "wd" => 4,
        "dby" => 5,
        "sr" => 6,
        "zzz" => 8,
        _ => return Err(Error::unsupported("未知米游社分区")),
    };
    if !digits(id, 20) {
        return Err(Error::unsupported("帖子编号无效"));
    }
    let api = format!(
        "https://bbs-api.miyoushe.com/post/wapi/getPostFull?gids={gid}&post_id={id}&read=1"
    );
    let response = http
        .send(
            crate::http::Req::get(api)
                .referer("https://www.miyoushe.com/")
                .header("User-Agent", crate::http::ua::DESKTOP_FIXED),
        )
        .await?;
    response.error_for_status()?;
    let d = response.json()?;
    if d["retcode"] != 0 {
        return Err(Error::restricted("米游社暂未公开此帖"));
    }
    let post = &d["data"]["post"];
    let core = &post["post"];
    if core["is_deleted"] == true || core.is_null() {
        return Err(Error::deleted("米游社没有返回帖子"));
    }
    if util::id_at(core, &["post_id"]) != *id {
        return Err(Error::parse("米游社帖子编号不匹配"));
    }
    let mut urls: Vec<_> = util::arr_at(core, &["images"])
        .iter()
        .filter_map(|u| u.as_str())
        .collect();
    if urls.is_empty() {
        urls.extend(
            util::arr_at(post, &["image_list"])
                .iter()
                .filter_map(|v| v["url"].as_str()),
        );
    }
    let mut assets = Vec::new();
    for raw in urls {
        let url = cdn(raw, &["upload-bbs.miyoushe.com", "upload-bbs.mihoyo.com"])?;
        if !assets.iter().any(|a: &MediaAsset| a.url == url) {
            assets.push(MediaAsset::new(AssetKind::Image, url));
        }
    }
    let mut info = collection(util::str_at(core, &["subject"]), assets)?;
    info.author = crate::Author::new(
        util::id_at(post, &["user", "uid"]),
        util::str_at(post, &["user", "nickname"]),
        "",
    );
    info.set_header("Referer", "https://www.miyoushe.com/");
    Ok(info)
}
