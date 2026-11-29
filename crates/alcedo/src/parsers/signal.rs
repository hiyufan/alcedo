//! Authenticate and decrypt the public sticker pack named by a complete Signal share link.
use crate::{
    http::{Http, Req},
    AssetKind, Error, MediaAsset, Result, VideoInfo,
};
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use parking_lot::Mutex;
use prost::Message;
use sha2::Sha256;
use std::{
    collections::VecDeque,
    sync::LazyLock,
    time::{Duration, Instant},
};

const PREFIX: &str = "alcedo-signal:";
const CDN: &str = "https://cdn-ca.signal.org/stickers/";
const TTL: Duration = Duration::from_secs(3 * 3600);
struct Pack {
    token: String,
    expires: Instant,
    id: String,
    keys: [u8; 64],
    stickers: Vec<u32>,
}
static PACKS: LazyLock<Mutex<VecDeque<Pack>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));
#[derive(Clone, PartialEq, Message)]
struct Manifest {
    #[prost(string, tag = "1")]
    title: String,
    #[prost(string, tag = "2")]
    author: String,
    #[prost(message, repeated, tag = "4")]
    stickers: Vec<Sticker>,
}
#[derive(Clone, PartialEq, Message)]
struct Sticker {
    #[prost(uint32, tag = "1")]
    id: u32,
    #[prost(string, tag = "2")]
    emoji: String,
}

fn decrypt(mut data: Vec<u8>, keys: &[u8; 64]) -> Result<Vec<u8>> {
    let bad = || Error::parse("Signal 贴纸文件认证失败");
    if data.len() < 64 {
        return Err(bad());
    }
    let cut = data.len() - 32;
    let mut mac = Hmac::<Sha256>::new_from_slice(&keys[32..]).map_err(|_| bad())?;
    mac.update(&data[..cut]);
    mac.verify_slice(&data[cut..]).map_err(|_| bad())?;
    data.truncate(cut);
    let (iv, payload) = data.split_at_mut(16);
    let plain = cbc::Decryptor::<aes::Aes256>::new_from_slices(&keys[..32], iv)
        .map_err(|_| bad())?
        .decrypt_padded_mut::<Pkcs7>(payload)
        .map_err(|_| bad())?;
    Ok(plain.to_vec())
}
async fn fetch(http: &Http, pack: &str, path: &str, limit: usize) -> Result<Vec<u8>> {
    let r = http
        .send(Req::get(format!("{CDN}{pack}/{path}")).head_bytes(limit + 1))
        .await?;
    r.error_for_status()?;
    if r.bytes().len() > limit {
        return Err(Error::parse("Signal 文件过大"));
    }
    Ok(r.bytes().to_vec())
}
fn hex_key(raw: &str) -> Result<[u8; 32]> {
    if raw.len() != 64 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::unsupported("分享链接缺少有效包密钥"));
    }
    let mut output = [0; 32];
    for (i, b) in output.iter_mut().enumerate() {
        *b = u8::from_str_radix(&raw[i * 2..i * 2 + 2], 16)
            .map_err(|_| Error::parse("无效包密钥"))?;
    }
    Ok(output)
}
/// Parse and authenticate the manifest. Output file references contain no pack key.
pub async fn parse(http: &Http, link: &str) -> Result<VideoInfo> {
    let url = url::Url::parse(link)?;
    if url.scheme() != "https"
        || url.host_str() != Some("signal.art")
        || url.path().trim_end_matches('/') != "/addstickers"
    {
        return Err(Error::unsupported("请提供完整 Signal 贴纸包链接"));
    }
    let params: url::form_urlencoded::Parse<'_> =
        url::form_urlencoded::parse(url.fragment().unwrap_or_default().as_bytes());
    let id = params
        .clone()
        .find(|(k, _)| k == "pack_id")
        .map(|(_, v)| v.into_owned())
        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| Error::unsupported("无效的 Signal 包编号"))?;
    let raw = params
        .into_iter()
        .find(|(k, _)| k == "pack_key")
        .ok_or_else(|| Error::unsupported("链接缺少包密钥"))?;
    let mut keys = [0; 64];
    hkdf::Hkdf::<Sha256>::new(None, &hex_key(&raw.1)?)
        .expand(b"Sticker Pack", &mut keys)
        .map_err(|_| Error::parse("密钥派生失败"))?;
    let plain = decrypt(fetch(http, &id, "manifest.proto", 1 << 20).await?, &keys)?;
    let pack = Manifest::decode(plain.as_slice()).map_err(|_| Error::parse("Signal 清单无效"))?;
    if pack.stickers.is_empty() || pack.stickers.len() > 200 {
        return Err(Error::restricted("贴纸包为空或超过 200 项"));
    }
    let token = format!("{:032x}", rand::random::<u128>());
    let mut ids = Vec::new();
    let mut assets = Vec::new();
    for s in pack.stickers {
        if s.id > 100000 || ids.contains(&s.id) {
            return Err(Error::parse("贴纸清单编号无效"));
        }
        ids.push(s.id);
        assets.push(MediaAsset {
            url: format!("{PREFIX}{token}/{}", s.id),
            label: s.emoji,
            kind: AssetKind::Animation,
        });
    }
    let mut info = super::assets::collection(pack.title, assets)?;
    info.author = crate::Author::named(pack.author);
    info.page_url = format!("https://signal.art/addstickers/#pack_id={id}");
    let mut packs = PACKS.lock();
    let now = Instant::now();
    while packs.front().is_some_and(|p| p.expires <= now) || packs.len() >= 512 {
        packs.pop_front();
    }
    packs.push_back(Pack {
        token,
        id,
        keys,
        stickers: ids,
        expires: now + TTL,
    });
    Ok(info)
}
/// Read a previously issued reference from the same process, verify its MAC, then return the original sticker.
pub async fn read(http: &Http, reference: &str) -> Result<(Vec<u8>, &'static str)> {
    let (token, num) = reference
        .strip_prefix(PREFIX)
        .and_then(|s| s.split_once('/'))
        .ok_or_else(|| Error::unsupported("无效贴纸引用"))?;
    let num = num
        .parse::<u32>()
        .map_err(|_| Error::unsupported("无效贴纸编号"))?;
    let (id, keys) = PACKS
        .lock()
        .iter()
        .find(|p| p.token == token && p.expires > Instant::now() && p.stickers.contains(&num))
        .map(|p| (p.id.clone(), p.keys))
        .ok_or_else(|| Error::deleted("贴纸引用过期，请重新解析"))?;
    let plain = decrypt(
        fetch(http, &id, &format!("full/{num}"), 2 << 20).await?,
        &keys,
    )?;
    let ty = if plain.starts_with(b"RIFF") && plain.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else if plain.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if plain.starts_with(b"GIF8") {
        "image/gif"
    } else {
        return Err(Error::parse("Signal 返回未知贴纸格式"));
    };
    Ok((plain, ty))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncryptMut;

    fn seal(data: &[u8], keys: &[u8; 64]) -> Vec<u8> {
        let iv = [9; 16];
        let mut padded = data.to_vec();
        padded.resize(data.len() + 16, 0);
        let cipher = cbc::Encryptor::<aes::Aes256>::new_from_slices(&keys[..32], &iv).unwrap();
        let encrypted = cipher
            .encrypt_padded_mut::<Pkcs7>(&mut padded, data.len())
            .unwrap();
        let mut payload = iv.to_vec();
        payload.extend_from_slice(encrypted);
        let mut mac = Hmac::<Sha256>::new_from_slice(&keys[32..]).unwrap();
        mac.update(&payload);
        payload.extend_from_slice(&mac.finalize().into_bytes());
        payload
    }
    #[tokio::test]
    async fn manifest_issues_only_authenticated_keyless_sticker_references() {
        let id = "42".repeat(16);
        let key = [7; 32];
        let mut keys = [0; 64];
        hkdf::Hkdf::<Sha256>::new(None, &key)
            .expand(b"Sticker Pack", &mut keys)
            .unwrap();
        let manifest = Manifest {
            title: "sample".into(),
            author: "author".into(),
            stickers: vec![Sticker {
                id: 0,
                emoji: "wave".into(),
            }],
        };
        let image = b"RIFF0000WEBP";
        let entries = [
            (
                format!("{CDN}{id}/manifest.proto"),
                seal(&manifest.encode_to_vec(), &keys),
            ),
            (format!("{CDN}{id}/full/0"), seal(image, &keys)),
        ];
        let http = Http::with_responses(crate::Source::Signal, entries.clone());
        let input = format!(
            "https://signal.art/addstickers/#pack_id={id}&pack_key={}",
            "07".repeat(32)
        );
        let info = parse(&http, &input).await.unwrap();
        let output = serde_json::to_string(&info).unwrap();
        assert!(!output.contains("pack_key") && !output.contains(&"07".repeat(32)));
        assert_eq!(
            read(&http, &info.assets[0].url).await.unwrap(),
            (image.to_vec(), "image/webp")
        );
        let mut corrupt = entries;
        corrupt[1].1[18] ^= 1;
        let http = Http::with_responses(crate::Source::Signal, corrupt);
        assert!(read(&http, &info.assets[0].url).await.is_err());
    }
}
