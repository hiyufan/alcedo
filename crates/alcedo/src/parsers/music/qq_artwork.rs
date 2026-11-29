//! Match motion artwork to the requested recording or its explicitly linked album.
use super::{cdn, identifier, selector, Http, Req, Result, Value};
use crate::{util, AssetKind, Error, MediaAsset};
use scraper::Html;
use serde_json::json;

async fn request(http: &Http, module: &str, method: &str, params: Value) -> Result<Value> {
    let body =
        json!({"comm":{"ct":24,"cv":0},"req":{"module":module,"method":method,"param":params}});
    let response = http
        .send(
            Req::post("https://u.y.qq.com/cgi-bin/musicu.fcg")
                .referer("https://y.qq.com/")
                .json_body(&body),
        )
        .await?;
    response.error_for_status()?;
    let mut reply = response.json()?;
    if reply["code"] != 0 || reply["req"]["code"] != 0 {
        return Err(Error::restricted("QQ 音乐未公开动态封面"));
    }
    Ok(reply["req"]["data"].take())
}
fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn song_vids(text: &str, id: &str) -> Vec<(String, bool)> {
    let Some(raw) = util::json_after(text, "window.__INITIAL_DATA__") else {
        return vec![];
    };
    let fixed = util::undefined_to_null(raw);
    let Ok(state) = serde_json::from_str::<Value>(&fixed) else {
        return vec![];
    };
    let Some(song) = util::arr_at(&state, &["songList"])
        .iter()
        .find(|row| row["mid"] == id || util::id_at(row, &["id"]) == id)
    else {
        return vec![];
    };
    [25, 10]
        .into_iter()
        .filter_map(|i| {
            Some((
                song["vs"][i].as_str().filter(|v| valid(v))?.to_owned(),
                true,
            ))
        })
        .collect()
}
fn album_id(text: &str, cover: &str) -> Option<String> {
    let doc = Html::parse_document(text);
    let links = selector(".data_info__item_song > a[href]");
    let mut ids = doc
        .select(&links)
        .filter_map(|a| a.attr("href")?.strip_prefix("/n/ryqq_v2/albumDetail/"))
        .filter(|s| valid(s));
    if let Some(first) = ids.next() {
        if ids.all(|id| id == first) {
            return Some(first.to_string());
        }
    }
    let path = url::Url::parse(cover).ok()?;
    let filename = path.path().strip_prefix("/music/photo_new/T002")?;
    let (_, tail) = filename.split_once("M000")?;
    let id = tail.split(['_', '.']).next()?;
    valid(id).then(|| id.to_owned())
}
fn video(detail: &Value, art_only: bool) -> Option<String> {
    if art_only
        && !(0.0 < util::num_at(detail, &["duration"])
            && util::num_at(detail, &["duration"]) <= 120.0)
    {
        return None;
    }
    util::arr_at(detail, &["mp4"])
        .iter()
        .filter(|v| v["code"] == 0 && (!art_only || v["videoType"] == 8))
        .filter_map(|row| {
            let rank = util::id_at(row, &["filetype"]).parse::<u32>().ok()?;
            for key in ["freeflow_url", "url", "comm_url", "validUrl"] {
                let raw = &row[key];
                for s in raw.as_str().into_iter().chain(
                    raw.as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str),
                ) {
                    if let Ok(url) = cdn(
                        &s.replacen("http:", "https:", 1),
                        &["stream.tencentmusic.com"],
                    ) {
                        if url::Url::parse(&url)
                            .ok()?
                            .path()
                            .rsplit_once('.')
                            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("mp4"))
                        {
                            return Some((rank, url));
                        }
                    }
                }
            }
            None
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, url)| url)
}
pub(super) async fn motion(
    http: &Http,
    kind: &str,
    id: &str,
    text: &str,
    cover: &str,
) -> Result<Vec<MediaAsset>> {
    if kind == "playlist" {
        return Ok(vec![]);
    }
    let mut candidates = if kind == "songDetail" {
        song_vids(text, id)
    } else {
        vec![]
    };
    if candidates.is_empty() {
        let mid = if kind == "albumDetail" && !id.bytes().all(|b| b.is_ascii_digit()) {
            Some(id.to_owned())
        } else {
            album_id(text, cover)
        };
        let Some(mid) = mid.filter(|s| identifier(s, 64)) else {
            return Ok(vec![]);
        };
        let album = request(
            http,
            "music.musichallAlbum.AlbumInfoServer",
            "GetAlbumDetail",
            json!({"albumMid":mid}),
        )
        .await?;
        let basic = &album["basicInfo"];
        if let Some(v) = basic["dynamicCoverVid"].as_str().filter(|v| valid(v)) {
            candidates.push((v.to_owned(), false));
        }
        for vid in basic["headVideoVid"].as_str().into_iter().chain(
            util::arr_at(basic, &["headMediaList"])
                .iter()
                .take(32)
                .filter_map(|v| v["vid"].as_str()),
        ) {
            if valid(vid) && !candidates.iter().any(|(v, _)| v == vid) {
                candidates.push((vid.into(), true));
            }
            if candidates.len() == 4 {
                break;
            }
        }
    }
    if candidates.is_empty() {
        return Ok(vec![]);
    }
    let vids: Vec<_> = candidates.iter().map(|(v, _)| v).collect();
    let details = request(
        http,
        "music.stream.MvUrlProxy",
        "GetMvUrls",
        json!({"vids":vids}),
    )
    .await?;
    let mut assets = Vec::new();
    for (vid, art_only) in candidates {
        if let Some(url) = video(&details[&vid], art_only) {
            if !assets.iter().any(|x: &MediaAsset| x.url == url) {
                assets.push(MediaAsset {
                    url,
                    kind: AssetKind::Video,
                    label: "动态封面".into(),
                });
            }
        }
    }
    Ok(assets)
}

pub(super) async fn original(http: &Http, raw: &str) -> String {
    let mut url = match url::Url::parse(raw) {
        Ok(u) => u,
        Err(_) => return raw.into(),
    };
    url.set_query(None);
    let path = url.path().to_string();
    if let Some(rest) = path.strip_prefix("/music/photo_new/T002R") {
        if let Some((size, tail)) = rest.split_once("M000") {
            if size
                .split_once('x')
                .is_some_and(|(w, h)| w.parse::<u32>().is_ok() && h.parse::<u32>().is_ok())
            {
                for prefix in ["T002M000", "T002R1500x1500M000", "T002R1200x1200M000"] {
                    url.set_path(&format!("/music/photo_new/{prefix}{tail}"));
                    if http.send(Req::head(url.as_str())).await.is_ok_and(|r| {
                        r.status.is_success()
                            && r.header("content-type")
                                .is_some_and(|ct| ct.starts_with("image/"))
                    }) {
                        return url.into();
                    }
                }
            }
        }
    }
    raw.into()
}
