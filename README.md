<div align="center">

# alcedo

**Rust 视频平台解析库与命令行工具**

给一条分享链接，返回媒体地址、图集、封面、作者和可用清晰度。

[![CI](https://github.com/hiyufan/alcedo/actions/workflows/ci.yml/badge.svg)](https://github.com/hiyufan/alcedo/actions/workflows/ci.yml)
[![npm](https://img.shields.io/npm/v/alcedo-cli.svg)](https://www.npmjs.com/package/alcedo-cli)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)
[![Platforms](https://img.shields.io/badge/platforms-59-green.svg)](#支持的平台)

[English](README.en.md) · **简体中文**

</div>

---

<img src="docs/demo.svg" alt="alcedo 演示：贴抖音分享文案直接下载，再下载 YouTube 1080p 并合并音视频" width="100%">

```console
$ alcedo https://www.youtube.com/watch?v=dQw4w9WgXcQ
平台  : YouTube
标题  : Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)
作者  : Rick Astley
时长  : 213.0s
清晰度:
  - 2160p AV1  243.8 MB  (需合并音视频)
  - 2160p VP9  362.0 MB  (需合并音视频)
  - 1080p       84.3 MB  (需合并音视频)
  ...
  - 仅音频       3.4 MB
```

*Alcedo* 是翠鸟属的学名。

- [特性](#特性)
- [支持的平台](#支持的平台)
- [快速开始](#快速开始)
- [输出格式](#输出格式)
- [配置](#配置)
- [请求控制与访问限制](#请求控制与访问限制)
- [结果缓存](#结果缓存)
- [对冲请求](#对冲请求)
- [使用限制](#使用限制)
- [开发](#开发)

## 特性

| 特性 | 说明 |
| --- | --- |
| 59 个来源 | 支持下列国内与海外站点 |
| 原生 Rust | 内置解析路径不依赖 Python、Node 或无头浏览器 |
| 统一输出 | 视频地址、图集、实况照片和作者信息使用统一数据结构 |
| 多清晰度 | 返回平台可用的档位，包括部分内容的 4K、AV1、H.265 和纯音频；标明分离的音视频轨 |
| 结构化错误 | 区分内容不可用、需要登录、限流、网络故障等原因 |
| 接入 AI Agent | 自带 [MCP 服务器和 skill](#给-ai-agent-用)，Claude Code、Codex、Cursor 可直接调用 |
| 请求控制 | 复用 HTTP 连接，按平台限流与熔断，默认启用内网地址检查 |

## 支持的平台

<table>
<tr><th>国内</th><th>海外</th></tr>
<tr valign="top"><td>

抖音 · 快手 · 小红书 · 哔哩哔哩<br>
微博 · 微视 · 绿洲 · 最右<br>
西瓜视频 · 今日头条 · 皮皮虾 · 皮皮搞笑<br>
虎牙 · AcFun · 度小视 · 梨视频<br>
腾讯视频 · 搜狐视频 · 央视网<br>
逗拍 · 美拍 · 好看视频<br>
新片场 · 六间房 · 全民K歌

</td><td>

YouTube · TikTok · X (Twitter)<br>
Instagram · Threads · Facebook<br>
Vimeo · Twitch · Reddit<br>
Pinterest · Dailymotion

</td></tr>
</table>

音乐封面支持 Apple Music、QQ 音乐、网易云音乐和华为音乐。贴纸和表情支持 Telegram、Signal、Discord、LINE、7TV、BetterTTV、FrankerFaceZ 和 Noto Emoji。游戏和社区素材支持 Steam、米游社、HoYoPlay、鸣潮启动器、B 站装扮与数字藏品。其余来源包括 Pixiv、Pixiv Sketch、微信公众号、微信视频号、闲鱼以及 SVGA、PAG、VAP、Spine ZIP 动画文件。

`assets` 按原顺序列出同一作品的独立素材，`alcedo download` 会逐项保存。目录通过 `entries` 和 `next_page_url` 返回，小说正文在 `documents`，Ugoira 帧包附带 `animation_frames` 时序。抖音直播间在 `streams` 中提供播放器地址。Signal 贴纸包在解析进程内解密，HTTP 客户端可用 `/parse?media=1` 获取可读的签名地址。

本节描述仓库当前版本。安装已发布的二进制前可用 `alcedo --list` 核对版本中的来源。音乐作品返回封面，视频号在官方只给封面时会附带说明。

`alcedo --list` 打印完整清单和每个平台支持的域名。可用内容和清晰度受登录状态、
地区、网络出口及平台接口变化影响，详见[使用限制](#使用限制)。

## 快速开始

### 安装

**npm**（推荐）：预编译二进制，覆盖 Linux / macOS / Windows 的 x64 与 arm64，不需要 Rust 工具链。

```bash
npm install -g alcedo-cli     # 装好后命令是 alcedo
npx alcedo-cli --list         # 或者不安装直接运行
```

**预编译压缩包**：从 [GitHub Releases](https://github.com/hiyufan/alcedo/releases) 下载对应平台的
压缩包，解压后把 `alcedo` 放进 `PATH`。Linux 版本静态链接 musl，不依赖发行版。

**从源码构建**：需要 Rust 1.85+。Windows 推荐 MSVC 工具链并安装 Visual Studio Build Tools
的 C++ 构建工具，其他工具链和排障见[Windows 构建](CONTRIBUTING.md#windows-构建)。

```bash
cargo install --git https://github.com/hiyufan/alcedo alcedo-cli
```

### 命令行

```bash
alcedo "https://v.douyin.com/xxxxxx/"      # 人类可读摘要
alcedo --json "https://..."                # JSON
alcedo --list                              # 支持的平台
```

也可以传入整段分享文案，程序会提取其中的链接：

```bash
alcedo "7.99 复制打开抖音，看看【作者】的作品 https://v.douyin.com/iRNBho6u/ 很好看"
```

### 下载

`download` 子命令把解析结果存到本地：按 CDN 要求带上请求头流式下载，音视频分离的档位和
HLS 用 ffmpeg 合并，图集连同实况照片成对保存（`01.jpg` + `01.mov`）。

```bash
alcedo download "https://v.douyin.com/xxxxxx/"           # 默认档
alcedo download <链接> --list                            # 看有哪些档位
alcedo download <链接> --format 1080p --dir ~/Videos     # 指定档位和目录
alcedo download <链接> --best                            # 最高清晰度
alcedo download <链接> --music                           # 只要背景音乐
```

默认档是 HLS 清单时（YouTube 常见）会并发拉分片拼成 mp4，最高 1080p。分轨直链下载失败、
结果里又有 HLS 时，自动改下同清晰度的 HLS。合并音视频需要 PATH 里有 ffmpeg。

### 给 AI Agent 用

`alcedo mcp` 是在本机运行的 [MCP](https://modelcontextprotocol.io) 服务器（stdio）。装好后把分享链接贴给
Agent，说"把这篇的原图存下来"就行。0.6.0 起可用。

Claude Code：

```bash
claude mcp add alcedo -- npx -y alcedo-cli mcp
```

Codex：

```bash
codex mcp add alcedo -- npx -y alcedo-cli mcp
```

Cursor、Claude Desktop 等用 JSON 配置的客户端：

```json
{
  "mcpServers": {
    "alcedo": {
      "command": "npx",
      "args": ["-y", "alcedo-cli", "mcp", "--dir", "/Users/me/Downloads"]
    }
  }
}
```

| 工具 | 作用 |
| --- | --- |
| `parse_share_link` | 看标题、作者、封面、图片和实况数量、可选清晰度，不下载 |
| `download_media` | 存到本地并返回文件路径，可选清晰度或只要音频 |
| `list_platforms` | 列出支持的平台和域名 |

- 文件只会存到 `--dir` 指定的目录里面，默认是客户端启动服务器时的工作目录。
- 解析结果默认不含媒体直链，免得签名地址占满上下文；需要时让 Agent 传 `include_urls`。
- 同时支持 MCP `2026-07-28` 和使用 `initialize` 握手的旧版本。
- [环境变量](#配置)写在客户端的 `env` 里，和命令行通用。

不想配 MCP，可以只装 [skill](skills/alcedo/SKILL.md)，Agent 会直接调用命令行：

```bash
npx skills add hiyufan/alcedo
```

### 常驻服务

给 Python / Node 等其他语言的程序用。每次起一个 `alcedo` 进程都要重新握手，
常驻服务能复用连接池、游客身份和结果缓存：

```bash
alcedo serve                                  # 默认听 127.0.0.1:7878
alcedo serve --listen 0.0.0.0:7878 --prewarm douyin,bilibili
```

```bash
curl "127.0.0.1:7878/parse?url=https%3A%2F%2Fv.douyin.com%2Fxxxxxx%2F"
curl "127.0.0.1:7878/parse?source=bilibili&id=BV1GJ411x7h7"
curl "127.0.0.1:7878/health"
```

成功返回 200 和[输出格式](#输出格式)里的 JSON；失败返回对应状态码和
`{"reason": "...", "message": "...", "detail": "..."}`，`reason` 的取值见[错误处理](#错误处理)。

请求带上 `media=1` 时，响应多一个 `media` 字段，给每个直链配一个签名的 `/media?...` 地址，
6 小时内有效。浏览器的 `<video>`、`<img>` 直接用它：服务会补上 CDN 要的 Referer 等请求头，
透传 Range（拖进度条要用），YouTube 的媒体按 10 MB 分段拉取。`/media` 不检查令牌，签名就是鉴权。

```bash
curl "127.0.0.1:7878/parse?media=1&url=https%3A%2F%2Fv.douyin.com%2Fxxxxxx%2F"
```

- `--prewarm` / `ALCEDO_PREWARM`：启动时预热这些平台的连接，之后每 4 分钟再碰一次，
  免得低流量时连接池空闲回收。默认 `douyin,bilibili,redbook`，`none` 关闭。
- `--listen` / `ALCEDO_LISTEN`：监听地址，默认 `127.0.0.1:7878`。
- `ALCEDO_SERVE_TOKEN`：设了就要求请求头带 `Authorization: Bearer <令牌>`。
  监听公网地址时务必设置。
- `ALCEDO_MEDIA_SECRET`：`/media` 链接的签名密钥。不设就在启动时随机生成，重启后旧链接全部失效。

### 作为库使用

```toml
[dependencies]
alcedo = { git = "https://github.com/hiyufan/alcedo" }
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

```rust
use alcedo::Client;

#[tokio::main]
async fn main() -> alcedo::Result<()> {
    // 从环境变量读取配置，可复用这个 Client
    let client = Client::new()?;
    let info = client.parse("https://v.douyin.com/xxxxxx/").await?;

    println!("{} / {}", info.title, info.author.name);
    println!("直链: {}", info.video_url);
    for f in &info.formats {
        println!("  {} {}", f.label, if f.needs_merge() { "(需合并)" } else { "" });
    }
    Ok(())
}
```

### 错误处理

失败时拿到的是带原因的结构化错误：

```rust
use alcedo::Reason;

match client.parse(url).await {
    Ok(info) => { /* ... */ }
    Err(e) if e.reason == Reason::Deleted => { /* 内容没了 */ }
    Err(e) if e.reason == Reason::Login   => { /* 提示站长配 cookie */ }
    Err(e) => eprintln!("[{}] {}", e.reason, e),
}
```

| 原因 | 含义 | 建议处理 |
| --- | --- | --- |
| `parse` | 返回数据不符合解析器预期 | 维护者检查接口变化和解析逻辑 |
| `deleted` | 内容已删除 / 私密 / 链接过期 | 用户换个链接 |
| `login` | 平台要求登录 | 站长配 cookie |
| `blocked` | 被风控 / 限流 | 降低请求频率，检查网络出口或代理 |
| `restricted` | 平台限制访问这条内容 | 检查账号、地区或内容权限 |
| `unsupported` | 不认识这个链接 | 用户换个链接 |
| `network` / `timeout` | 网络问题 | 稍后重试 |
| `empty` | 未提取到媒体内容 | 检查链接；持续出现时反馈给维护者 |

## 输出格式

以下展示主要字段；空字符串、空集合和零值的部分字段会省略。

```jsonc
{
  "video_url": "https://...",     // 默认媒体地址；图集或只有分离轨时可能为空
  "cover_url": "https://...",
  "title": "...",
  "music_url": "https://...",     // 背景音乐 / 图集音轨
  "images": [                     // 图集字段示例，按内容类型返回
    { "url": "https://...", "live_photo_url": "https://..." }   // 实况照片带短视频
  ],
  "author": { "uid": "...", "name": "...", "avatar": "https://..." },
  "source": "douyin",
  "page_url": "https://...",
  "duration": 15.0,
  "width": 1080,
  "height": 1920,
  "formats": [
    { "label": "1080p", "url": "https://...", "ext": "mp4",
      "height": 1080, "filesize": 8400000, "codec": "" },

    // 分离轨使用 video_url/audio_url；需要合并后播放音视频
    { "label": "2160p AV1", "url": "", "ext": "mp4", "height": 2160, "codec": "AV1",
      "video_url": "https://...", "audio_url": "https://..." }
  ],
  "video_headers": { "Referer": "https://www.douyin.com/" }
}
```

> [!IMPORTANT]
> 下载媒体时应透传返回的 `video_headers`。部分 CDN 会校验 `Referer` 等请求头，
> 缺少这些头可能导致 403。

## 配置

CLI 和 `Client::new()` 从环境变量读取配置，不需要配置文件。作为库使用时，也可以
通过 `Client::with_config(Config)` 指定配置：

```rust
use std::time::Duration;
use alcedo::{Client, Config};

let client = Client::with_config(Config {
    total_timeout: Duration::from_secs(60),
    ..Config::default()
});
```

`Config::default()` 不读取环境变量；需要在环境配置上修改时，使用 `Config::from_env()`。

| 变量 | 说明 | 默认 |
| --- | --- | --- |
| `ALCEDO_PROXY` | 所有平台的代理，如 `http://127.0.0.1:7890`、`socks5://...`。`download` 和 `serve /media` 拉 YouTube 媒体时也走它（直链绑定解析时的出口 IP） | 无 |
| `ALCEDO_PROXY_CN` | 国内平台优先使用的代理，未设置时使用 `ALCEDO_PROXY` | 无 |
| `ALCEDO_RELAY_CN` | 国内出口中转地址（部署在国内边缘函数上的转发函数，如 `https://example.com/relay`），配置后国内平台的解析请求都经它发出，优先于 `ALCEDO_PROXY_CN` | 无 |
| `ALCEDO_RELAY_TOKEN` | 中转的鉴权令牌，与中转函数里的 `TOKEN` 一致 | 无 |
| `ALCEDO_BILI_COOKIE` | B 站登录 cookie，可用清晰度取决于账号和内容权限 | 无 |
| `ALCEDO_XHS_COOKIE` | 小红书登录 cookie，用于需要登录的访问 | 无 |
| `ALCEDO_DOUYIN_COOKIE` | 抖音 cookie；配了就不再去领匿名身份 | 无 |
| `ALCEDO_YOUTUBE_COOKIE` | YouTube cookie，用于需要登录的访问；不保证消除机器人校验 | 无 |
| `ALCEDO_SIGNER_DOUYIN` | 可选的抖音签名器，见[签名器协议](docs/signers.md) | 无 |
| `ALCEDO_CONNECT_TIMEOUT` | 建立连接超时秒数 | `8` |
| `ALCEDO_REQUEST_TIMEOUT` | 单请求超时秒数 | `20` |
| `ALCEDO_TOTAL_TIMEOUT` | 整次解析超时秒数 | `45` |
| `ALCEDO_MAX_REDIRECTS` | 最大重定向次数 | `8` |
| `ALCEDO_MAX_BODY_BYTES` | 响应体上限 | `16777216` |
| `ALCEDO_SSRF_DNS` | 设为 `0` 关掉 DNS 层内网地址拦截 | `1` |
| `ALCEDO_CACHE_TTL` | 结果缓存秒数，`0` 关闭。见[结果缓存](#结果缓存) | `300` |
| `ALCEDO_CACHE_CAPACITY` | 缓存最多存多少条 | `512` |
| `ALCEDO_HEDGE_AFTER_MS` | 对冲请求阈值，`0` 关闭。见[对冲请求](#对冲请求) | `0` |

代理、cookie 和 `ALCEDO_SSRF_DNS` 兼容对应的 `PARSE_VIDEO_*` 旧名称；超时、
响应大小、重定向和签名器设置使用表中的 `ALCEDO_*` 名称。签名器单独读取环境变量，
不属于 `Config`。

## 请求控制与访问限制

默认按平台限流与熔断。连续的平台侧失败会暂时暂停该平台的请求，并逐步延长冷却时间；
内容已删除等错误不计入熔断。部分解析路径会获取并缓存游客身份。

抖音可接入外部签名器，配置和 JSON 协议见[签名器文档](docs/signers.md)。未配置或调用
失败时会继续尝试不带签名的请求，最终是否成功仍取决于平台响应。

默认在 DNS 层拦截解析到内网的地址（防 SSRF）。解析结果里的内网记录会被丢掉，只连剩下的
公网地址，全是内网才拒绝。Clash / Surge / sing-box / mihomo 一类代理的 fake-ip 模式
（`198.18.0.0/15`，以及开了 IPv6 时同时给的 ULA 段 AAAA，如 sing-box 默认的 `fc00::/18`、
mihomo 默认的 `fdfe:dcba:9876::/64`）**不需要**关掉这个检查。`ALCEDO_SSRF_DNS=0` 只在
平台域名确实解析到内网（内网自建镜像、分区 DNS）时才需要。被拦下时报错里会写明
"解析到内网地址 …，已拒绝"。

连接复用、平台分发和地址检查的实现见[设计说明](docs/design.md)。

## 结果缓存

默认开启，TTL 5 分钟。热门内容在短时间里会被反复解析，命中缓存时解析耗时是 **0 ms**。

缓存不能比结果里的直链活得久：地址过期以后，用户拿到的是 403，也不知道该重试。
所以 TTL 从直链本身读出来：

| 平台 | 过期信息写在哪 | 实测有效期 |
| --- | --- | --- |
| 抖音 | 路径里的一段十六进制 | 约 80 分钟 |
| 哔哩哔哩 | `deadline` 参数 | 2 小时 |
| 其它 | `x-expires` / `expire` / `oe` 等参数 | 各异 |

取结果里**所有地址中最早的那个**过期时刻，减去 2 分钟安全余量，再和配置上限取小。
快到期的地址直接不缓存。

上限之所以短（默认 5 分钟）：地址还活着不代表**内容**还在——可能已被删除、改为私密。
而收益是递减的，同一条链接每小时被解析 100 次时，5 分钟已经能挡掉约 92%。

需要每次都拿最新结果时设 `ALCEDO_CACHE_TTL=0`。作为库使用时可以拿到缓存句柄：

```rust
let cache = alcedo::result_cache();
println!("缓存 {} 条", cache.len());
cache.clear();   // 平台改版或换了 cookie 之后调一次
```

## 对冲请求

主请求超过阈值还没回来就补发一份，谁先回用谁。**默认关闭。**

它只在"平台后端实例有快有慢"时有效。如果慢出在共享链路上（本地代理、跨境线路），
补发的请求会撞同一个瓶颈。本项目在代理环境下实测只有约 10% 的 p90 改善，进不了噪声
之外，而代价是偏慢的那部分请求翻倍——在风控平台上多发请求本身就是风险。

直连环境下可能有意义，但**开之前自己测**：

```bash
ALCEDO_HEDGE_AFTER_MS=0   cargo run --release -p alcedo --example bench -- <url> 30
ALCEDO_HEDGE_AFTER_MS=300 cargo run --release -p alcedo --example bench -- <url> 30
```

对比两次的 p90。阈值设在 p50 和 p90 之间。

## 使用限制

- 支持某个平台不代表支持其全部内容类型；登录状态、地区和平台接口变化会影响解析结果。
- 库只返回媒体信息和地址，下载、HLS 处理和音视频合并由调用方完成。命令行的 `alcedo download` 会处理这些，见[下载](#下载)。
- 水印、清晰度和编码取决于平台提供的媒体地址；部分内容只有图集、音频或分离的音视频轨。
- 限流、游客身份和外部签名器不能保证通过平台的访问限制。
- YouTube 靠游客身份通过机房和 WARP 出口的机器人校验。出口 IP 本身被封或被临时标记时仍会失败，需要换出口。
- YouTube 的直链绑定解析时的出口 IP，整段请求还会被限速。自己下载这些地址时，要走同一个出口并按 Range 分段请求；`download` 和 `serve /media` 已经这样做。

## 开发

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

测试策略、联网冒烟测试和 Windows 构建说明见[贡献指南](CONTRIBUTING.md)。
测量解析耗时的方法见[性能测量](docs/design.md#性能测量)。

## 贡献

欢迎 PR。添加平台的步骤、代码要求和提交约定见[贡献指南](CONTRIBUTING.md)。

发现漏洞请走[私密报告](https://github.com/hiyufan/alcedo/security/advisories/new)，
别开公开 issue，详见 [SECURITY.md](SECURITY.md)。

## 免责声明

本项目只负责从平台公开下发的数据里取出媒体地址，不破解加密内容、不绕过付费墙。
取到的内容版权归原作者所有，请遵守各平台的服务条款，仅在合理使用范围内使用。

## 许可

[MIT](LICENSE)
