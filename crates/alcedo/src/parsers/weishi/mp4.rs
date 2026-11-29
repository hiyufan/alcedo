//! Read the video sample description and timing from a bounded MP4 header or trailer.
use crate::http::{Http, Req};
use crate::model::short_side;

const LIMIT: usize = 256 * 1024;
fn u32_at(data: &[u8], n: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(n..n + 4)?.try_into().ok()?))
}
fn u64_at(data: &[u8], n: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(n..n + 8)?.try_into().ok()?))
}
fn boxes(mut data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let tag = data.get(4..8)?;
        let (size, header) = match u32_at(data, 0)? {
            0 => (data.len(), 8),
            1 => (usize::try_from(u64_at(data, 8)?).ok()?, 16),
            n => (n as usize, 8),
        };
        let body = data.get(header..size)?;
        data = &data[size..];
        Some((tag, body))
    })
}
fn child<'a>(data: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data)
        .find(|(tag, _)| *tag == name)
        .map(|(_, body)| body)
}
#[derive(Clone, Copy)]
pub(super) struct Metadata {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub codec: &'static str,
}
fn track(trak: &[u8]) -> Option<Metadata> {
    let mdia = child(trak, b"mdia")?;
    if child(mdia, b"hdlr")?.get(8..12)? != b"vide" {
        return None;
    }
    let table = child(child(mdia, b"minf")?, b"stbl")?;
    let sample = child(table, b"stsd")?;
    let codec = match sample.get(12..16)? {
        b"avc1" | b"avc3" => "H.264",
        b"hvc1" | b"hev1" => "H.265",
        b"av01" => "AV1",
        b"vp09" => "VP9",
        _ => return None,
    };
    let dim = u32_at(sample, 40)?;
    let (width, height) = (dim >> 16, dim & 0xffff);
    if short_side(width, height) == 0 || width.max(height) > 16384 {
        return None;
    }
    let fps = child(mdia, b"mdhd")
        .and_then(|mdhd| {
            let (scale, ticks) = match mdhd.first()? {
                0 => (u32_at(mdhd, 12)?, f64::from(u32_at(mdhd, 16)?)),
                1 => (u32_at(mdhd, 20)?, {
                    let ticks = u64_at(mdhd, 24)?;
                    f64::from((ticks >> 32) as u32) * 4294967296.0 + f64::from(u32_at(mdhd, 28)?)
                }),
                _ => return None,
            };
            let frames = u32_at(child(table, b"stsz")?, 8)?;
            let fps = f64::from(frames) * f64::from(scale) / ticks;
            (fps > 0.0 && fps <= 1000.0).then_some(fps)
        })
        .unwrap_or_default();
    Some(Metadata {
        width,
        height,
        codec,
        fps,
    })
}
fn movie(moov: &[u8]) -> Option<Metadata> {
    boxes(moov)
        .filter(|(tag, _)| *tag == b"trak")
        .filter_map(|(_, body)| track(body))
        .max_by_key(|m| short_side(m.width, m.height))
}
fn metadata(data: &[u8], tail: bool) -> Option<Metadata> {
    if let Some(info) = child(data, b"moov").and_then(movie) {
        return Some(info);
    }
    if tail {
        for (index, _) in data
            .windows(4)
            .enumerate()
            .filter(|(_, w)| *w == b"moov")
            .take(32)
        {
            if let Some(info) = index
                .checked_sub(4)
                .and_then(|i| boxes(&data[i..]).next())
                .and_then(|(_, moov)| movie(moov))
            {
                return Some(info);
            }
        }
    }
    None
}
pub(super) async fn probe(http: &Http, url: &str) -> Option<Metadata> {
    for (tail, range) in [
        (false, format!("bytes=0-{}", LIMIT - 1)),
        (true, format!("bytes=-{LIMIT}")),
    ] {
        let response = http
            .send(
                Req::get(url)
                    .referer(super::REFERER)
                    .header("Range", range)
                    .head_bytes(LIMIT),
            )
            .await
            .ok()?;
        if !response.status.is_success() || (tail && response.status.as_u16() != 206) {
            return None;
        }
        if let Some(info) = metadata(response.bytes(), tail) {
            return Some(info);
        }
        if response.status.as_u16() == 200 && response.bytes().len() < LIMIT {
            return None;
        }
    }
    None
}
