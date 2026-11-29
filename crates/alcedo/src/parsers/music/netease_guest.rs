//! Anonymous web-session protocol used by music.163.com for motion artwork.
use super::{cdn, Http, Req, Result, Value};
use crate::Error;
use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use base64::{engine::general_purpose::STANDARD, Engine};
use num_bigint::BigUint;
use serde_json::json;
use tokio::sync::Mutex;

const SITE: &str = "https://music.163.com/";
static GUEST: Mutex<String> = Mutex::const_new(String::new());
const MODULUS:&str=concat!(
    "e0b509f6259df8642dbc35662901477df22677ec152b5ff68ace615bb7b725152b3ab17a876aea8a5aa76d2e417629ec4ee341f5",
    "615fccf695280104e0312ecbda92557c93870114af6c9d05c4f7f0c3685b7a46bee255932575cce10b424d813cfe4875d3e82047b97",
    "ddef52741d546b8e289dc6935b3ece0462db0a22b8e7");
fn encrypt(data: &[u8], key: &[u8; 16]) -> String {
    let mut buffer = vec![0u8; data.len() + 16];
    buffer[..data.len()].copy_from_slice(data);
    let cipher = cbc::Encryptor::<aes::Aes128>::new(key.into(), b"0102030405060708".into());
    STANDARD.encode(
        cipher
            .encrypt_padded_mut::<Pkcs7>(&mut buffer, data.len())
            .expect("one block of padding reserved"),
    )
}
fn registration_form() -> String {
    let mask = b"3go8&$8*3*3h0k(2)2";
    let username = loop {
        let device = rand::random::<[u8; 26]>()
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<String>();
        let mixed = device
            .bytes()
            .enumerate()
            .map(|(i, v)| v ^ mask[i % mask.len()])
            .collect::<Vec<_>>();
        let digest = STANDARD.encode(md5::compute(mixed).0);
        if !digest.contains(['+', '/']) {
            break STANDARD.encode(format!("{device} {digest}"));
        }
    };
    let payload = json!({"username":username,"csrf_token":""}).to_string();
    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let key = rand::random::<[u8; 16]>().map(|b| alphabet[usize::from(b) % alphabet.len()]);
    let params = encrypt(
        encrypt(payload.as_bytes(), b"0CoJUm6Qyw8W8jud").as_bytes(),
        &key,
    );
    let modulus = BigUint::parse_bytes(MODULUS.as_bytes(), 16).expect("web client public modulus");
    let sealed = BigUint::from_bytes_le(&key).modpow(&BigUint::from(65537u32), &modulus);
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("params", &params)
        .append_pair("encSecKey", &format!("{sealed:0256x}"))
        .finish()
}
async fn guest(http: &Http, stale: Option<&str>) -> Result<String> {
    let mut cached = GUEST.lock().await;
    if cached.is_empty() || stale == Some(cached.as_str()) {
        let response = http
            .send(
                Req::post("https://music.163.com/weapi/register/anonimous")
                    .referer(SITE)
                    .form_body(registration_form())
                    .no_follow(),
            )
            .await?;
        response.error_for_status()?;
        if response.json()?["code"] != 200 {
            return Err(Error::restricted("未获得网易云游客身份"));
        }
        *cached = response
            .set_cookies()
            .into_iter()
            .find(|(k, v)| k == "MUSIC_A" && !v.is_empty())
            .map(|(_, v)| v)
            .ok_or_else(|| Error::restricted("未获得网易云游客身份"))?;
    }
    Ok(cached.clone())
}
async fn lookup(http: &Http, song: &str, session: &str) -> Result<Value> {
    let response = http
        .send(
            Req::post("https://music.163.com/api/songplay/dynamic-cover")
                .referer(SITE)
                .cookie("MUSIC_A", session)
                .form_body(format!("songId={song}"))
                .no_follow(),
        )
        .await?;
    response.error_for_status()?;
    response.json()
}
pub(super) async fn motion(http: &Http, song: &str) -> Option<String> {
    let session = guest(http, None).await.ok()?;
    let mut data = lookup(http, song, &session).await.ok()?;
    if data["code"] == 301 {
        let session = guest(http, Some(&session)).await.ok()?;
        data = lookup(http, song, &session).await.ok()?;
    }
    if data["code"] != 200 {
        return None;
    }
    cdn(
        &data["data"]["videoPlayUrl"]
            .as_str()?
            .replacen("http:", "https:", 1),
        &["music.126.net"],
    )
    .ok()
}
