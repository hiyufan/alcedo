//! `alcedo download` —— 把解析结果真正落到磁盘。
//!
//! 解析只给地址，这个子命令补上"拿到手"的最后一步：带对 Referer 流式下载、
//! `--format` 选档、DASH 音视频分离的档位用 ffmpeg 合并、图集连带实况图
//! 成对落盘（`01.jpg` + `01.mov`，导入相册才会动）、背景音乐单独取。
//! 文件名按标题清洗，与 Python 侧 `safe_filename` 行为对齐。

use std::path::{Path, PathBuf};

use alcedo::{Format, Source, VideoInfo};

use crate::{hls, media, ranged};

pub(crate) struct Options {
    input: String,
    dir: String,
    format: Option<String>,
    best: bool,
    music: bool,
    list: bool,
}

impl Options {
    /// 给 MCP 用：`format` 为 `best` / `audio` 或 `--format` 认的档位名、编号。
    pub(crate) fn for_tool(dir: String, format: Option<String>) -> Self {
        let best = format.as_deref() == Some("best");
        let music = format.as_deref() == Some("audio");
        Self {
            input: String::new(),
            dir,
            format: format.filter(|_| !best && !music),
            best,
            music,
            list: false,
        }
    }
}

pub(crate) fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        input: String::new(),
        dir: ".".to_owned(),
        format: None,
        best: false,
        music: false,
        list: false,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dir" => o.dir = it.next().ok_or("--dir 后面要跟目录")?.clone(),
            "--format" => {
                o.format = Some(
                    it.next()
                        .ok_or("--format 后面要跟档位名（用 --list 看）")?
                        .clone(),
                )
            }
            "--best" => o.best = true,
            "--music" => o.music = true,
            "--list" => o.list = true,
            other => {
                if other.starts_with("--") {
                    return Err(format!("不认识的参数: {other}"));
                }
                // 分享文案带空格会被 shell 切开，拼回去
                if !o.input.is_empty() {
                    o.input.push(' ');
                }
                o.input.push_str(other);
            }
        }
    }
    if o.input.is_empty() {
        return Err("要下载什么？给一条分享链接".into());
    }
    if o.format.is_some() && o.best {
        return Err("--format 和 --best 二选一".into());
    }
    Ok(o)
}

pub(crate) async fn run(opts: Options) -> Result<(), String> {
    let client = alcedo::Client::new().map_err(|e| format!("初始化失败: {e}"))?;
    let info = client
        .parse(&opts.input)
        .await
        .map_err(|e| format!("解析失败 [{}] {e}", e.reason))?;
    save(&client, &info, &opts).await.map(|_| ())
}

/// 把已经解析好的结果存到本地，返回写下的文件。
pub(crate) async fn save(
    client: &alcedo::Client,
    info: &VideoInfo,
    opts: &Options,
) -> Result<Vec<PathBuf>, String> {
    let src = info.source.map_or("?", Source::display_name);
    let title = if info.title.is_empty() {
        "(无标题)"
    } else {
        info.title.as_str()
    };
    say!("{src} · {title}");

    if !info.streams.is_empty() {
        return Err("这是直播间；请用解析命令查看播放器地址".into());
    }
    if info.is_directory || !info.entries.is_empty() {
        for entry in &info.entries {
            say!("{}  {}", entry.title, entry.url);
        }
        if !info.next_page_url.is_empty() {
            say!("下一页: {}", info.next_page_url);
        }
        if info.documents.is_empty() && info.assets.is_empty() {
            return Ok(Vec::new());
        }
    }
    if opts.list {
        print_formats(info);
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(&opts.dir).map_err(|e| format!("建目录 {} 失败: {e}", opts.dir))?;

    let mut files = Vec::new();
    if !info.documents.is_empty() {
        for document in &info.documents {
            let path = unique_path(
                Path::new(&opts.dir),
                &media::safe_filename(&document.title, "document"),
                "txt",
            );
            std::fs::write(&path, document.text.as_bytes())
                .map_err(|e| format!("写入 {}: {e}", path.display()))?;
            say!("{}", path.display());
            files.push(path);
        }
        if info.assets.is_empty() {
            return Ok(files);
        }
    }
    let media = if opts.music {
        vec![download_music(info, &opts.dir).await?]
    } else if !info.assets.is_empty()
        && opts.format.is_none()
        && (!opts.best || info.formats.is_empty())
    {
        download_assets(client, info, &opts.dir).await?
    } else if info.is_gallery() {
        download_gallery(info, &opts.dir).await?
    } else {
        vec![download_video(info, opts).await?]
    };
    files.extend(media);
    Ok(files)
}

fn print_formats(info: &VideoInfo) {
    for (i, asset) in info.assets.iter().enumerate() {
        say!("素材 {}: {:?} {}", i + 1, asset.kind, asset.url);
    }
    if hls::looks_like_hls(&info.video_url) {
        say!(
            "默认档: HLS，下载时拼接分片（{}p 以内，不带 --format / --best 时就下它）",
            hls::DEFAULT_MAX_HEIGHT
        );
    } else if !info.video_url.is_empty() {
        say!("默认档: 可直接下载（不带 --format / --best 时就下它）");
    }
    if info.formats.is_empty() {
        say!("没有列出更多清晰度档位");
        return;
    }
    say!("清晰度档位:");
    for (index, f) in info.formats.iter().enumerate() {
        // 只是显示成 MB，精度损失无所谓
        #[allow(clippy::cast_precision_loss)]
        let size = if f.filesize > 0 {
            format!("  {:.1} MB", f.filesize as f64 / 1e6)
        } else {
            String::new()
        };
        let merge = if f.needs_merge() {
            "  [需 ffmpeg 合并]"
        } else {
            ""
        };
        let rate = if f.fps > 0.0 {
            format!("  {:.2} fps", f.fps)
        } else {
            String::new()
        };
        let bitrate = if f.bitrate > 0 {
            format!("  {} bps", f.bitrate)
        } else {
            String::new()
        };
        say!("  #{}  {}{rate}{bitrate}{size}{merge}", index + 1, f.label);
    }
}

/// 一个下载目标：直链 + 落盘用的词干（扩展名等响应头到了再定）。
enum Pick {
    Direct {
        url: String,
        label: String,
    },
    Merge {
        video: String,
        audio: String,
        label: String,
        height: u32,
    },
}

fn to_pick(f: &Format) -> Pick {
    if f.needs_merge() {
        Pick::Merge {
            video: f.video_url.clone(),
            audio: f.audio_url.clone(),
            label: f.label.clone(),
            height: f.height,
        }
    } else {
        Pick::Direct {
            url: f.url.clone(),
            label: f.label.clone(),
        }
    }
}

fn pick(info: &VideoInfo, opts: &Options) -> Result<Pick, String> {
    if let Some(label) = &opts.format {
        let f = info
            .formats
            .iter()
            .find(|f| &f.label == label)
            .or_else(|| {
                label
                    .strip_prefix('#')?
                    .parse::<usize>()
                    .ok()?
                    .checked_sub(1)
                    .and_then(|i| info.formats.get(i))
            })
            .ok_or_else(|| {
                let labels: Vec<&str> = info.formats.iter().map(|f| f.label.as_str()).collect();
                if labels.is_empty() {
                    format!("没有列出任何档位，没法选「{label}」")
                } else {
                    format!("没有「{label}」这一档。可选：{}", labels.join(" / "))
                }
            })?;
        return Ok(to_pick(f));
    }
    if opts.best {
        if let Some(format) = info.best_video_format() {
            return Ok(to_pick(&format));
        }
    }
    if !info.video_url.is_empty() {
        return Ok(Pick::Direct {
            url: info.video_url.clone(),
            label: "默认档".into(),
        });
    }
    if let Some(f) = info.formats.first() {
        return Ok(to_pick(f));
    }
    Err("解析结果里没有可下载的媒体".into())
}

/// 直链请求头：按 CDN 域名补的 UA / Referer 之上，再叠解析结果里声明的
/// `video_headers`——解析器知道自己那家平台要什么，以它为准。
fn headers_for(info: &VideoInfo, url: &str) -> reqwest::header::HeaderMap {
    let mut h = media::headers_for(url);
    for (k, v) in &info.video_headers {
        if let (Ok(name), Ok(val)) = (
            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
            reqwest::header::HeaderValue::from_str(v),
        ) {
            h.insert(name, val);
        }
    }
    h
}

fn stem_of(info: &VideoInfo) -> String {
    if info.title.is_empty() {
        "media".to_owned()
    } else {
        info.title.clone()
    }
}

async fn download_video(info: &VideoInfo, opts: &Options) -> Result<PathBuf, String> {
    match pick(info, opts)? {
        Pick::Direct { url, label } if hls::looks_like_hls(&url) => {
            say!("下载 {label}（HLS）");
            hls::download(
                &url,
                &headers_for(info, &url),
                Path::new(&opts.dir),
                &stem_of(info),
                hls::DEFAULT_MAX_HEIGHT,
            )
            .await
        }
        Pick::Direct { url, label } => {
            say!("下载 {label}");
            fetch_to_file(
                &url,
                headers_for(info, &url),
                Path::new(&opts.dir),
                &stem_of(info),
                "mp4",
                "视频",
                true,
            )
            .await
        }
        Pick::Merge {
            video,
            audio,
            label,
            height,
        } => merge_download(info, &video, &audio, &label, height, opts).await,
    }
}

async fn download_music(info: &VideoInfo, dir: &str) -> Result<PathBuf, String> {
    if info.music_url.is_empty() {
        return Err("这个链接没有单独的背景音乐地址".into());
    }
    let url = info.music_url.as_str();
    fetch_to_file(
        url,
        headers_for(info, url),
        Path::new(dir),
        &stem_of(info),
        "m4a",
        "音乐",
        true,
    )
    .await
}

async fn download_assets(
    client: &alcedo::Client,
    info: &VideoInfo,
    dir: &str,
) -> Result<Vec<PathBuf>, String> {
    let folder = Path::new(dir).join(media::safe_filename(&info.title, "media"));
    std::fs::create_dir_all(&folder)
        .map_err(|e| format!("建目录 {} 失败: {e}", folder.display()))?;
    let mut files = Vec::new();
    if !info.animation_frames.is_empty() {
        let path = unique_path(&folder, "frames", "json");
        let data = serde_json::to_vec_pretty(&info.animation_frames).map_err(|e| e.to_string())?;
        tokio::fs::write(&path, data)
            .await
            .map_err(|e| format!("写入 {}: {e}", path.display()))?;
        files.push(path);
    }
    for (index, asset) in info.assets.iter().enumerate() {
        let stem = format!("{:02}", index + 1);
        if asset.url.starts_with("alcedo-signal:") {
            let (data, ct) = client
                .read_signal_sticker(&asset.url)
                .await
                .map_err(|e| e.to_string())?;
            let path = unique_path(&folder, &stem, &media::pick_ext(Some(ct), "", "webp"));
            tokio::fs::write(&path, data)
                .await
                .map_err(|e| format!("写入 {}: {e}", path.display()))?;
            files.push(path);
            continue;
        }
        if asset.kind == alcedo::AssetKind::Video && hls::looks_like_hls(&asset.url) {
            let file = hls::download(
                &asset.url,
                &headers_for(info, &asset.url),
                &folder,
                &stem,
                u32::MAX,
            )
            .await?;
            files.push(file);
            continue;
        }
        let ext = match asset.kind {
            alcedo::AssetKind::Image => "jpg",
            alcedo::AssetKind::Video => "mp4",
            alcedo::AssetKind::Animation | alcedo::AssetKind::File => "bin",
        };
        let file = fetch_to_file(
            &asset.url,
            headers_for(info, &asset.url),
            &folder,
            &stem,
            ext,
            &asset.label,
            true,
        )
        .await?;
        files.push(file);
    }
    Ok(files)
}

async fn download_gallery(info: &VideoInfo, dir: &str) -> Result<Vec<PathBuf>, String> {
    let folder = Path::new(dir).join(media::safe_filename(&info.title, "gallery"));
    std::fs::create_dir_all(&folder)
        .map_err(|e| format!("建目录 {} 失败: {e}", folder.display()))?;
    let mut files = Vec::new();
    let n = info.images.len();
    say!("图集 {n} 张 → {}", folder.display());
    for (i, img) in info.images.iter().enumerate() {
        // 序号命名的另一层用意：实况图成对落盘（01.jpg + 01.mov）
        let stem = format!("{:02}", i + 1);
        let what = format!("图片 {}/{}", i + 1, n);
        let file = fetch_to_file(
            &img.url,
            headers_for(info, &img.url),
            &folder,
            &stem,
            "jpg",
            &what,
            true,
        )
        .await?;
        files.push(file);
        if !img.live_photo_url.is_empty() {
            let file = fetch_to_file(
                &img.live_photo_url,
                headers_for(info, &img.live_photo_url),
                &folder,
                &stem,
                "mov",
                &format!("{what} 的实况视频"),
                true,
            )
            .await?;
            files.push(file);
        }
    }
    Ok(files)
}

async fn merge_download(
    info: &VideoInfo,
    video_url: &str,
    audio_url: &str,
    label: &str,
    height: u32,
    opts: &Options,
) -> Result<PathBuf, String> {
    let dir = Path::new(&opts.dir);
    // 先确认 ffmpeg 在不在，别两条轨都下完了才发现没法合
    if !media::has_ffmpeg().await {
        return Err(format!(
            "「{label}」是音视频分离（DASH）档位，合并需要 ffmpeg，但 PATH 里没找到；\
             装好后重试，或用 --format 选一档直链（--list 看档位）"
        ));
    }

    say!("下载 {label}（视频轨 + 音频轨，ffmpeg 合并）");
    let (video, audio) = match fetch_tracks(info, video_url, audio_url, dir).await {
        Ok(tracks) => tracks,
        // 分轨被拒时同一出口的 HLS 常常还能下（见 hls 模块说明）：结果里有就退过去
        Err(e) if hls::looks_like_hls(&info.video_url) => {
            eprintln!("分轨下载失败（{e}），改用同清晰度的 HLS");
            let url = &info.video_url;
            return hls::download(url, &headers_for(info, url), dir, &stem_of(info), height).await;
        }
        Err(e) => return Err(e),
    };

    let out = media::TempFile::new(unique_path(
        dir,
        &media::safe_filename(&stem_of(info), "media"),
        "mp4",
    ));
    let status = tokio::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .arg("-i")
        .arg(video.path())
        .arg("-i")
        .arg(audio.path())
        .args(["-c", "copy", "-movflags", "+faststart"])
        .arg(out.path())
        // MCP 模式下 stdin / stdout 是协议通道，子进程一个字节都不能碰
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .kill_on_drop(true)
        .status()
        .await;
    match status {
        Ok(s) if s.success() => {
            say!("合并完成 → {}", out.path().display());
            Ok(out.keep())
        }
        Ok(s) => Err(format!("ffmpeg 合并失败（退出码 {:?}）", s.code())),
        Err(e) => Err(format!("起 ffmpeg 失败: {e}")),
    }
}

/// 流式下载到 `dir` 里，文件名 = 清洗后的 `stem` + 按 Content-Type / URL 定的
/// 扩展名。进度按 10% 一档打到 stderr——长流不给反馈就像卡死。
#[allow(clippy::cast_precision_loss)]
async fn fetch_to_file(
    url: &str,
    headers: reqwest::header::HeaderMap,
    dir: &Path,
    stem: &str,
    fallback_ext: &str,
    what: &str,
    keep: bool,
) -> Result<PathBuf, String> {
    let (content_type, total, mut stream) = open_media(url, headers)
        .await
        .map_err(|e| format!("{what}下载失败: {e}"))?;
    let ext = media::pick_ext(content_type.as_deref(), url, fallback_ext);
    let path = unique_path(dir, &media::safe_filename(stem, "media"), &ext);
    // 写到一半失败或被取消时删掉半截文件
    let partial = media::TempFile::new(path.clone());
    let mut file = tokio::fs::File::create(&path)
        .await
        .map_err(|e| format!("写文件 {} 失败: {e}", path.display()))?;

    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let mut got: u64 = 0;
    let mut progress = media::Progress::new(what);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("{what}下载中断: {e}"))?;
        file.write_all(chunk.as_ref())
            .await
            .map_err(|e| format!("写文件 {} 失败: {e}", path.display()))?;
        got += chunk.len() as u64;
        progress.update(got, total.unwrap_or(0));
    }
    file.flush().await.map_err(|e| format!("写文件失败: {e}"))?;
    progress.finish();
    if keep {
        say!("{what} → {}（{:.1} MB）", path.display(), got as f64 / 1e6);
    } else {
        // 临时轨合并完就删，路径对用户没用
        say!("{what} {:.1} MB", got as f64 / 1e6);
    }
    Ok(partial.keep())
}

/// 临时轨的文件名。不能用"标题 + [视频轨]"：文件名掐到 60 个字符，标题一长后缀就被掐掉，
/// 临时轨和成品同名，成品只好让成"标题 (2).mp4"。
fn track_stem(kind: &str) -> String {
    format!("alcedo-{}-{kind}", std::process::id())
}

/// 分别下视频轨和音频轨。返回的临时文件离开作用域就删，失败或取消都不留半截文件。
async fn fetch_tracks(
    info: &VideoInfo,
    video_url: &str,
    audio_url: &str,
    dir: &Path,
) -> Result<(media::TempFile, media::TempFile), String> {
    let video = fetch_to_file(
        video_url,
        headers_for(info, video_url),
        dir,
        &track_stem("video"),
        "mp4",
        "视频轨",
        false,
    )
    .await
    .map(media::TempFile::new)?;
    let audio = fetch_to_file(
        audio_url,
        headers_for(info, audio_url),
        dir,
        &track_stem("audio"),
        "m4a",
        "音频轨",
        false,
    )
    .await
    .map(media::TempFile::new)?;
    Ok((video, audio))
}

/// 打开直链：(Content-Type, 总大小, 内容流)。googlevideo 按段拉（整段请求会被限速，
/// 见 [`crate::ranged`]），其余一个请求流式拉完。
async fn open_media(
    url: &str,
    headers: reqwest::header::HeaderMap,
) -> Result<(Option<String>, Option<u64>, ranged::ByteStream), String> {
    use futures_util::StreamExt;

    let client = media::client_for(url);
    let resp = if media::is_googlevideo(url) {
        match ranged::open(client, url, headers, 0, None).await? {
            Ok(r) => {
                let ct = r.headers.get("content-type").and_then(|v| v.to_str().ok());
                return Ok((ct.map(str::to_owned), Some(r.total), r.body));
            }
            // CDN 没按 Range 回 206：就用这个响应，按普通下载处理
            Err(resp) => resp,
        }
    } else {
        client
            .get(url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| e.to_string())?
    };
    if !resp.status().is_success() {
        return Err(format!("CDN 返回 HTTP {}", resp.status().as_u16()));
    }
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let total = resp.content_length();
    let body = resp
        .bytes_stream()
        .map(|r| r.map_err(std::io::Error::other));
    Ok((ct, total, Box::pin(body)))
}

/// 重名避让：`名.ext` 存在就试 `名 (2).ext`、`名 (3).ext`……
pub(crate) fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let candidate = |n: Option<u32>| match n {
        None => dir.join(format!("{stem}.{ext}")),
        Some(n) => dir.join(format!("{stem} ({n}).{ext}")),
    };
    let mut path = candidate(None);
    if !path.exists() {
        return path;
    }
    for n in 2..=9999 {
        path = candidate(Some(n));
        if !path.exists() {
            return path;
        }
    }
    path // 9999 个重名还没让开：就用最后一个，覆盖总比拒绝用户强
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_parse_and_join_share_text() {
        let o = parse_args(&[
            "8SK 分享了一条视频".to_owned(),
            "https://v.douyin.com/abc/".to_owned(),
            "--dir".to_owned(),
            "out".to_owned(),
            "--best".to_owned(),
        ])
        .unwrap();
        assert_eq!(o.input, "8SK 分享了一条视频 https://v.douyin.com/abc/");
        assert_eq!(o.dir, "out");
        assert!(o.best);

        assert!(parse_args(&[]).is_err(), "没给链接要报错");
        assert!(
            parse_args(&["--what".to_owned(), "x".to_owned()]).is_err(),
            "不认识的参数要报错"
        );
        assert!(
            parse_args(&[
                "x".to_owned(),
                "--best".to_owned(),
                "--format".to_owned(),
                "1080p".to_owned()
            ])
            .is_err(),
            "--best 和 --format 互斥"
        );
    }

    #[test]
    fn track_files_never_take_the_final_name() {
        // 标题长到被掐掉后缀时，临时轨也不能和成品同名
        let title = "Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)";
        let final_name = media::safe_filename(title, "media");
        for kind in ["video", "audio"] {
            assert_ne!(media::safe_filename(&track_stem(kind), "media"), final_name);
        }
        assert_ne!(track_stem("video"), track_stem("audio"));
    }

    #[test]
    fn unique_path_avoids_collisions() {
        let dir = std::env::temp_dir().join(format!("alcedo-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = unique_path(&dir, "t", "mp4");
        assert_eq!(first, dir.join("t.mp4"));
        std::fs::write(&first, b"x").unwrap();
        let second = unique_path(&dir, "t", "mp4");
        assert_eq!(second, dir.join("t (2).mp4"), "重名要让开");
        std::fs::remove_dir_all(&dir).ok();
    }
}
