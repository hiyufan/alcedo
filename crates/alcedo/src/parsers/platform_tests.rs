//! Share-page fixtures for content that the historical video-only suite could not represent.
use super::dispatch;
use crate::{http::Http, registry, AssetKind, Source, VideoInfo};
use serde_json::json;

async fn parse(link: &str, responses: Vec<(&str, String)>) -> VideoInfo {
    let source = registry::detect(link).unwrap();
    let http = Http::with_responses(
        source,
        responses
            .into_iter()
            .map(|(url, text)| (url.to_owned(), text.into_bytes())),
    );
    dispatch(&http, source, link).await.unwrap()
}

#[tokio::test]
async fn pixiv_collection_keeps_text_and_independent_pages_together() {
    let collection = json!({"error":false,"body":{"thumbnails":{"collection":[{"id":"3","title":"Index"}],"novel":[{"id":7,"title":"Story"}]},
        "data":{"detail":{"tiles":[{"status":"Active","type":"Text","text":"Introduction"},
        {"status":"Active","type":"Work","workType":"novel","workId":"7"},
        {"status":"Active","type":"ExternalUrl","url":"https://example.org/work","title":"Original"}]}}}});
    let info = parse(
        "https://www.phixiv.net/en/collections/3",
        vec![(
            "https://www.pixiv.net/ajax/collection/3",
            collection.to_string(),
        )],
    )
    .await;
    assert!(info.is_directory);
    assert_eq!(info.documents[0].text, "Introduction");
    assert_eq!(
        info.entries[0].url,
        "https://www.pixiv.net/novel/show.php?id=7"
    );
    assert_eq!(info.entries[1].url, "https://example.org/work");
    let empty = parse(
        "https://www.pixiv.net/u/42",
        vec![(
            "https://www.pixiv.net/ajax/user/42/profile/all",
            json!({"error":false,"body":{"illusts":{},"manga":{}}}).to_string(),
        )],
    )
    .await;
    assert!(empty.is_directory && empty.entries.is_empty() && !empty.is_empty());
}

#[tokio::test]
async fn one_wechat_article_keeps_its_original_images() {
    let url = "https://mp.weixin.qq.com/s/article";
    let html="window.cgiDataNew = {item_show_type: '8' * 1, title: 'Images', unused: undefined, picture_page_info_list: [{cdn_url:'https://mmbiz.qpic.cn/a/640?wx_fmt=jpeg'}, {cdn_url:'https://mmbiz.qpic.cn/b/640?wx_fmt=png'}]};";
    let info = parse(url, vec![(url, html.into())]).await;
    assert_eq!(info.assets.len(), 2);
    assert_eq!(info.assets[0].url, "https://mmbiz.qpic.cn/a/0?wx_fmt=jpeg");
    assert!(info.assets[1].url.ends_with("/b/0?wx_fmt=png"));
}

#[tokio::test]
async fn shared_game_launcher_keeps_only_the_selected_game() {
    let url =
        "https://hyp-api.mihoyo.com/hyp/hyp-connect/api/getAllGameBasicInfo?game_id=1Z8W5NHUQb";
    let api="https://hyp-api.mihoyo.com/hyp/hyp-connect/api/getAllGameBasicInfo?launcher_id=jGHBHlcOq1&language=zh-cn&game_id=1Z8W5NHUQb";
    let info=parse(url,vec![(api,json!({"data":{"game_info_list":[{"game":{"biz":"other"},"backgrounds":[{"background":{"url":"https://launcher-webstatic.mihoyo.com/unrelated.webp"}}]},
        {"game":{"biz":"hk4e_cn"},"backgrounds":[{"background":{"url":"https://launcher-webstatic.mihoyo.com/image.webp"},"video":{"url":"https://launcher-webstatic.mihoyo.com/animation.webm"}}]}]}}).to_string())]).await;
    assert_eq!(info.assets.len(), 2);
    assert_eq!(info.assets[0].kind, AssetKind::Image);
    assert!(info.assets[1].url.ends_with("/animation.webm"));
}

#[test]
fn registered_domains_and_paths_select_their_own_source() {
    for (url,source) in [
        ("https://cdn.example.org/file.spine.zip",Source::Animation),
        ("https://www.bilibili.com/h5/mall/suit/detail?id=1",Source::BiliAssets),
        ("https://www.bilibili.com/video/BV123",Source::BiliBili),
        ("https://mp.weixin.qq.com/s/article",Source::WeChatMP),
        ("https://mp.weixin.qq.com/sph/abc",Source::WeChatChannels),
        ("https://channels.weixin.qq.com/finder-preview/pages/sph?id=abc",Source::WeChatChannels),
        ("https://pixiv.cat/100-1.png",Source::Pixiv),("https://sketch.pixiv.net/items/42",Source::PixivSketch),
        ("https://cdn.discordapp.com/stickers/123456789012345678.png",Source::Discord),
        ("https://www.pinterest.com.mx/pin/42/sent/",Source::Pinterest),("https://telegram.dog/channel/42",Source::Telegram),
        ("https://7tv.io/emotes/123",Source::SevenTV),("https://betterttv.com/emotes/global",Source::BetterTTV),
        ("https://www.frankerfacez.com/set/global",Source::FrankerFaceZ),("https://line.me/S/sticker/42",Source::Line),
        ("https://fonts.gstatic.com/s/e/notoemoji/latest/1f600/512.webp",Source::NotoEmoji),
        ("https://s.team/a/620",Source::Steam),("https://hyp-api.mihoyo.com/hyp/hyp-connect/api/getAllGameBasicInfo",Source::HoYoPlay),
        ("https://prod-alicdn-gamestarter.kurogame.com/launcher/launcher/",Source::WutheringWaves),
        ("https://www.miyoushe.com/ys/article/42",Source::MiYouShe),("https://music.apple.com/us/album/example/42",Source::AppleMusic),
        ("https://i.y.qq.com/v8/playsong.html?songid=42",Source::QQMusic),("https://y.music.163.com/m/song?id=42",Source::NetEaseMusic),
        ("https://portal-drcn.music.hicloud.com/music-apph5-service/h5/index.html#/musicshare/1?id=42",Source::HuaweiMusic),
        ("https://signal.art/addstickers/",Source::Signal),("https://m.tb.cn/h.abc",Source::Goofish)
    ]{assert_eq!(registry::detect(url),Some(source),"{url}");}
    for url in [
        "https://bit.ly/foo",
        "https://www.is.gd/x",
        "https://t.cn/foo",
    ] {
        assert!(registry::generic_shortlink(url));
    }
    assert!(!registry::generic_shortlink(
        "https://bit.ly.example.org/foo"
    ));
    assert_eq!(
        registry::detect("https://example.org/?q=www.bilibili.com"),
        None
    );
}

#[test]
fn best_download_compares_preview_and_variants_and_reads_old_json() {
    let mut info: VideoInfo =
        serde_json::from_value(json!({"video_url":"1080","width":1920,"height":1080})).unwrap();
    info.formats.push(crate::Format::direct("720p", "720", 720));
    assert_eq!(info.best_video_format().unwrap().url, "1080");
    for (url, fps) in [("1080/30", 30.0), ("1080/60", 60.0)] {
        info.formats.push(crate::Format {
            fps,
            ..crate::Format::direct("1080p", url, 1080)
        });
    }
    info.normalize_formats();
    assert_eq!(info.formats.len(), 3);
    assert_eq!(info.best_video_format().unwrap().url, "1080/60");
}

#[tokio::test]
async fn channel_called_telegram_is_a_post_with_ordered_media() {
    let link = "https://t.me/telegram/459";
    let page = r#"<div class="tgme_widget_message" data-post="telegram/459"><a class="tgme_widget_message_photo_wrap" style="background-image:url('https://cdn1.telesco.pe/a.jpg')"></a><div class="tgme_widget_message_video_player"><video src="https://cdn1.telesco.pe/b.mp4"></video></div></div>"#;
    let info = parse(
        link,
        vec![("https://t.me/telegram/459?embed=1&mode=tme", page.into())],
    )
    .await;
    assert_eq!(
        info.assets.iter().map(|a| a.kind).collect::<Vec<_>>(),
        [AssetKind::Image, AssetKind::Video]
    );
}

#[tokio::test]
async fn official_channels_preview_handles_video_and_cover_only() {
    let api = "https://channels.weixin.qq.com/finder-preview/api/feed/get_feed_info";
    for (video, kind) in [
        ("https://finder.video.qq.com/a.mp4", AssetKind::Video),
        ("", AssetKind::Image),
    ] {
        let body = json!({"errCode":0,"data":{"feedInfo":{"description":"sample","coverUrl":"https://mmbiz.qpic.cn/a/0","h264VideoInfo":{"videoUrl":video}}}});
        let info = parse(
            "https://weixin.qq.com/sph/TestPost",
            vec![(api, body.to_string())],
        )
        .await;
        assert_eq!(info.assets[0].kind, kind);
        assert_eq!(info.video_url, video);
        assert_eq!(!info.notice.is_empty(), video.is_empty());
    }
}

#[tokio::test]
async fn pixiv_preview_links_expand_to_every_original_page() {
    let thumb = "https://i.pximg.net/img-master/img/42_p0_master1200.jpg";
    let urls = [
        "https://i.pximg.net/img-original/img/42_p0.png",
        "https://i.pximg.net/img-original/img/42_p1.jpg",
    ];
    let info=parse(thumb,vec![
        ("https://www.pixiv.net/ajax/illust/42",json!({"error":false,"body":{"id":42,"title":"pages","pageCount":2,"urls":{"original":urls[0]}}}).to_string()),
        ("https://www.pixiv.net/ajax/illust/42/pages",json!({"error":false,"body":[{"urls":{"original":urls[0]}},{"urls":{"original":urls[1]}}]}).to_string())]).await;
    assert_eq!(
        info.images
            .iter()
            .map(|v| v.url.as_str())
            .collect::<Vec<_>>(),
        urls
    );
}

#[tokio::test]
async fn douyin_live_share_returns_player_addresses() {
    let id = "7480000000000000000";
    let link = format!("https://webcast.amemv.com/douyin/webcast/reflow/{id}");
    let api=format!("https://webcast.amemv.com/webcast/room/reflow/info/?type_id=0&live_id=1&room_id={id}&app_id=1128");
    let body = json!({"status_code":0,"data":{"room":{"status":2,"title":"Live","stream_url":{"hls_pull_url_map":{"HD":"https://pull.example.org/hd.m3u8"}}}}});
    let info = parse(&link, vec![(&api, body.to_string())]).await;
    assert!(info.video_url.is_empty() && !info.is_empty());
    assert_eq!(info.streams[0].hls_url, "https://pull.example.org/hd.m3u8");
}
