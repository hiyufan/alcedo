//! `alcedo` —— 命令行入口。
//!
//! ```text
//! alcedo <链接或分享文案>          # 人类可读摘要
//! alcedo --json <链接>             # 机器可读 JSON
//! alcedo download <链接>           # 下载到本地（视频 / 图集 / 音乐）
//! alcedo --list                    # 支持的平台
//! alcedo serve                     # 常驻 HTTP 服务（见 serve 模块）
//! alcedo mcp                       # MCP 服务器，stdio（见 mcp 模块）
//! ```
//!
//! 没有引 clap：参数就这几个，手写解析省掉一个中等体量的依赖和它的编译时间。

use std::process::ExitCode;

use alcedo::{Client, Source, VideoInfo};

/// 下载进度该写到 stderr 吗。`alcedo mcp` 的 stdout 是协议通道，只能有 JSON-RPC 消息。
static SAY_TO_STDERR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 平时等于 `println!`，MCP 模式下改写 stderr。
macro_rules! say {
    ($($arg:tt)*) => {
        if $crate::SAY_TO_STDERR.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!($($arg)*);
        } else {
            println!($($arg)*);
        }
    };
}

mod download;
mod hls;
mod mcp;
mod media;
mod ranged;
mod serve;

fn main() -> ExitCode {
    quiet_on_closed_pipe();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("启动运行时失败: {e}");
            return ExitCode::FAILURE;
        }
    };
    rt.block_on(run())
}

/// `alcedo --list | head`：head 读够了就关掉管道，`println!` 写不进去会 panic，打出一段堆栈。
///
/// 别的 Unix 工具这时被 SIGPIPE 安静地结束。Rust 程序默认忽略 SIGPIPE，改回默认处理要写
/// `unsafe`（工作区禁了），所以在 panic 钩子里认出这一种情况，照 SIGPIPE 的惯例以 141
/// 退出。其它 panic 照常报。
fn quiet_on_closed_pipe() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("");
        if is_closed_pipe(message) {
            std::process::exit(141);
        }
        default(info);
    }));
}

/// `println!` 写 stdout 失败时 panic 的文案里带着底层错误：Unix 上是 EPIPE，
/// Windows 上是"管道正在被关闭"（232）或"管道已结束"（109）。
fn is_closed_pipe(message: &str) -> bool {
    message.starts_with("failed printing to stdout")
        && (message.to_ascii_lowercase().contains("broken pipe")
            || message.contains("os error 232")
            || message.contains("os error 109"))
}

fn exit_code(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("serve") {
        if args.iter().any(|a| a == "-h" || a == "--help") {
            print_help();
            return ExitCode::SUCCESS;
        }
        return exit_code(match serve::Options::from_args(&args[1..]) {
            Ok(opts) => serve::run(opts).await,
            Err(e) => Err(e),
        });
    }
    if args.first().map(String::as_str) == Some("mcp") {
        if args.iter().any(|a| a == "-h" || a == "--help") {
            print_help();
            return ExitCode::SUCCESS;
        }
        SAY_TO_STDERR.store(true, std::sync::atomic::Ordering::Relaxed);
        return exit_code(mcp::run(&args[1..]).await);
    }
    if args.first().map(String::as_str) == Some("download") {
        let rest = &args[1..];
        if rest.iter().any(|a| a == "-h" || a == "--help") {
            print_download_help();
            return ExitCode::SUCCESS;
        }
        return exit_code(match download::parse_args(rest) {
            Ok(o) => download::run(o).await,
            Err(e) => Err(e),
        });
    }
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print_help();
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--list") {
        print_supported();
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("alcedo {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    let as_json = args.iter().any(|a| a == "--json");
    let input: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(String::as_str)
        .collect();
    if input.is_empty() {
        eprintln!("要解析什么？给一条分享链接。");
        return ExitCode::FAILURE;
    }
    // 分享文案里带空格，shell 会切成多个参数，拼回去
    let input = input.join(" ");

    let client = match Client::new() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("初始化失败: {e}");
            return ExitCode::FAILURE;
        }
    };

    match client.parse(&input).await {
        Ok(info) => {
            if as_json {
                match serde_json::to_string_pretty(&info) {
                    Ok(s) => println!("{s}"),
                    Err(e) => {
                        eprintln!("序列化失败: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print_human(&info);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("解析失败 [{}] {}", e.reason, e);
            ExitCode::FAILURE
        }
    }
}

fn print_human(info: &VideoInfo) {
    let src = info.source.map_or("未知", Source::display_name);
    println!("平台  : {src}");
    if !info.title.is_empty() {
        println!("标题  : {}", info.title);
    }
    if !info.author.name.is_empty() {
        println!("作者  : {}", info.author.name);
    }
    if info.duration > 0.0 {
        println!("时长  : {:.1}s", info.duration);
    }
    if info.width > 0 && info.height > 0 {
        println!("尺寸  : {}x{}", info.width, info.height);
    }
    if !info.notice.is_empty() {
        println!("提示  : {}", info.notice);
    }
    if !info.video_url.is_empty() {
        println!("视频  : {}", info.video_url);
    }
    if !info.cover_url.is_empty() {
        println!("封面  : {}", info.cover_url);
    }
    if !info.music_url.is_empty() {
        println!("音频  : {}", info.music_url);
    }
    for stream in &info.streams {
        println!("{}  {}  {}", stream.label, stream.flv_url, stream.hls_url);
    }
    for entry in &info.entries {
        println!("{}  {}", entry.title, entry.url);
    }
    if !info.next_page_url.is_empty() {
        println!("下一页: {}", info.next_page_url);
    }
    for doc in &info.documents {
        println!("文稿: {}", doc.title);
    }
    for (index, asset) in info.assets.iter().enumerate() {
        println!(
            "素材 {}: {:?} {} {}",
            index + 1,
            asset.kind,
            asset.label,
            asset.url
        );
    }
    if !info.images.is_empty() {
        println!("图集  : {} 张", info.images.len());
        for (i, img) in info.images.iter().enumerate() {
            let live = if img.live_photo_url.is_empty() {
                ""
            } else {
                "  [实况]"
            };
            println!("  {:>2}. {}{live}", i + 1, img.url);
        }
    }
    if !info.formats.is_empty() {
        println!("清晰度:");
        for f in &info.formats {
            // 只是显示成 MB，精度损失无所谓
            #[allow(clippy::cast_precision_loss)]
            let size = if f.filesize > 0 {
                format!("  {:.1} MB", f.filesize as f64 / 1e6)
            } else {
                String::new()
            };
            let merge = if f.needs_merge() {
                "  (需合并音视频)"
            } else {
                ""
            };
            println!("  - {}{size}{merge}", f.label);
        }
    }
    if !info.video_headers.is_empty() {
        println!("请求头: {:?}", info.video_headers);
    }
}

fn print_supported() {
    let all = alcedo::registry::supported();
    println!("支持 {} 个平台：", all.len());
    for s in all {
        println!(
            "  {:<14} {:<12} {}",
            s.as_str(),
            s.display_name(),
            if s == Source::Animation {
                ".svga, .pag, .vap, .spine.zip".into()
            } else {
                alcedo::registry::domains_of(s).join(", ")
            }
        );
    }
}

fn print_help() {
    println!(
        "alcedo {ver} —— 视频平台解析器

用法:
  alcedo <链接或分享文案>     解析并打印摘要
  alcedo --json <链接>        输出 JSON
  alcedo download <链接>      下载到本地（视频 / 图集 / 音乐, --help 看选档）
  alcedo --list               列出支持的平台
  alcedo --version            版本号
  alcedo serve [--listen 地址] [--prewarm 平台,...]
                              常驻 HTTP 服务, 默认听 127.0.0.1:7878
                              GET /parse?url=<链接>  GET /health
                              GET /media?<签名地址>  浏览器能直接播的媒体代理
                              配了 ALCEDO_RELAY_CN 时自动每 60 秒给中继发
                              保温探针（边缘函数直接 400, 不对平台产生请求）
  alcedo mcp [--dir 目录]     MCP 服务器 (stdio), 给 Claude Code、Codex、Cursor 等 Agent 用
                              文件只会存到 --dir 里面, 默认当前目录

环境变量:
  ALCEDO_PROXY                所有平台的代理, 如 http://127.0.0.1:7890
  ALCEDO_PROXY_CN             只给国内平台用的代理 (境外部署时需要)
  ALCEDO_RELAY_CN             国内出口中转地址, 优先于 ALCEDO_PROXY_CN
  ALCEDO_RELAY_TOKEN          中转的鉴权令牌
  ALCEDO_BILI_COOKIE          B 站登录 cookie, 能拿到更高清晰度
  ALCEDO_XHS_COOKIE           小红书登录 cookie
  ALCEDO_REQUEST_TIMEOUT      单个请求超时秒数 (默认 20)
  ALCEDO_TOTAL_TIMEOUT        整体解析超时秒数 (默认 45)
  ALCEDO_SSRF_DNS=0           关闭 DNS 层的内网地址拦截 (自建镜像时才需要)

serve 模式:
  ALCEDO_LISTEN               监听地址, 同 --listen
  ALCEDO_PREWARM              预热并保温的平台, 同 --prewarm (默认 douyin,bilibili,redbook; none 关闭)
  ALCEDO_SERVE_TOKEN          设了就要求请求带 Authorization: Bearer <令牌>
  ALCEDO_MEDIA_SECRET         /media 签名密钥, 缺省进程内随机 (重启后旧签名失效)",
        ver = env!("CARGO_PKG_VERSION")
    );
}

fn print_download_help() {
    println!(
        "alcedo download {ver} —— 下载到本地

用法:
  alcedo download <链接或分享文案> [选项]

选项:
  --dir 目录     保存目录 (默认当前目录; 图集会在里面建同名子目录)
  --format 档位  用 --list 中的名称或编号选档, 例如 --format '#2'
  --best         下载最高清晰度 (音视频分离的档位需要 PATH 里有 ffmpeg)
  --music        只下载背景音乐
  --list         只列出档位, 不下载
  --version      版本号

示例:
  alcedo download \"https://v.douyin.com/xxx/\"          默认档
  alcedo download <链接> --best --dir ~/Videos         最高清晰度
  alcedo download <链接> --list                        看有哪些档位",
        ver = env!("CARGO_PKG_VERSION")
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_closed_stdout_pipe_is_silenced() {
        assert!(super::is_closed_pipe(
            "failed printing to stdout: Broken pipe (os error 32)"
        ));
        assert!(super::is_closed_pipe(
            "failed printing to stdout: The pipe is being closed. (os error 232)"
        ));
        // 磁盘写满这类错误要照常报出来
        assert!(!super::is_closed_pipe(
            "failed printing to stdout: No space left on device (os error 28)"
        ));
        assert!(!super::is_closed_pipe("index out of bounds"));
    }
}
