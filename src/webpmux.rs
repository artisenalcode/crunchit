//! Minimal WebP container muxer for metadata (ICC, EXIF, XMP) and the crunchit owner
//! marker.
//!
//! img-parts 0.4 cannot add a VP8X header to a lossless (VP8L) file (it panics) and
//! never updates the VP8X flags, so readers ignore the metadata it adds. This module
//! rebuilds the container per the WebP spec instead: VP8X, ICCP, image data, EXIF,
//! XMP, then unknown chunks.

use crate::metadata::{Metadata, OWNER_PREFIX};
use anyhow::{Result, anyhow, bail, ensure};
use img_parts::Bytes;

pub(crate) const OWNER_CHUNK: [u8; 4] = *b"CRNC";

const FLAG_ANIMATION: u8 = 0x02;
const FLAG_XMP: u8 = 0x04;
const FLAG_EXIF: u8 = 0x08;
const FLAG_ALPHA: u8 = 0x10;
const FLAG_ICC: u8 = 0x20;

struct Chunk {
    id: [u8; 4],
    data: Bytes,
}

pub struct WebP {
    chunks: Vec<Chunk>,
}

impl WebP {
    pub fn parse(bytes: Bytes) -> Result<WebP> {
        ensure!(
            bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
            "webp: not a RIFF/WEBP file"
        );
        let riff_len = u32::from_le_bytes(bytes[4..8].try_into()?) as usize;
        let end = riff_len.saturating_add(8).min(bytes.len());

        let mut chunks = Vec::new();
        let mut pos = 12;
        while pos + 8 <= end {
            let id: [u8; 4] = bytes[pos..pos + 4].try_into()?;
            let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into()?) as usize;
            let start = pos + 8;
            let stop = start
                .checked_add(len)
                .filter(|&s| s <= end)
                .ok_or_else(|| anyhow!("webp: chunk {} overruns file", fourcc(&id)))?;
            chunks.push(Chunk {
                id,
                data: bytes.slice(start..stop),
            });
            pos = stop + (len & 1); // chunks are padded to even length
        }
        ensure!(!chunks.is_empty(), "webp: no chunks");
        Ok(WebP { chunks })
    }

    fn chunk(&self, id: &[u8; 4]) -> Option<&Bytes> {
        self.chunks.iter().find(|c| &c.id == id).map(|c| &c.data)
    }

    pub fn is_animated(&self) -> bool {
        self.chunk(b"ANIM").is_some()
    }

    pub fn metadata(&self) -> Metadata {
        Metadata {
            exif: self.chunk(b"EXIF").map(|d| strip_exif_prefix(d.clone())),
            icc: self.chunk(b"ICCP").cloned(),
            xmp: self.chunk(b"XMP ").cloned(),
        }
    }

    pub fn owner(&self) -> Option<Bytes> {
        self.chunk(&OWNER_CHUNK)
            .filter(|d| d.starts_with(OWNER_PREFIX))
            .map(|d| d.slice(OWNER_PREFIX.len()..))
    }

    /// Canvas size and whether the image uses alpha, from VP8X or the bitstream.
    fn canvas(&self) -> Result<(u32, u32, bool)> {
        if let Some(vp8x) = self.chunk(b"VP8X") {
            ensure!(vp8x.len() >= 10, "webp: short VP8X");
            let w = u24(&vp8x[4..7]) + 1;
            let h = u24(&vp8x[7..10]) + 1;
            let alpha = vp8x[0] & FLAG_ALPHA != 0 || self.chunk(b"ALPH").is_some();
            return Ok((w, h, alpha));
        }
        if let Some(vp8l) = self.chunk(b"VP8L") {
            ensure!(vp8l.len() >= 5 && vp8l[0] == 0x2f, "webp: bad VP8L header");
            let bits = u32::from_le_bytes(vp8l[1..5].try_into()?);
            let w = (bits & 0x3fff) + 1;
            let h = ((bits >> 14) & 0x3fff) + 1;
            let alpha = (bits >> 28) & 1 == 1;
            return Ok((w, h, alpha));
        }
        if let Some(vp8) = self.chunk(b"VP8 ") {
            ensure!(
                vp8.len() >= 10 && vp8[3..6] == [0x9d, 0x01, 0x2a],
                "webp: bad VP8 header"
            );
            let w = u16::from_le_bytes([vp8[6], vp8[7]]) as u32 & 0x3fff;
            let h = u16::from_le_bytes([vp8[8], vp8[9]]) as u32 & 0x3fff;
            return Ok((w, h, false));
        }
        bail!("webp: no image data")
    }

    /// Serializes the image with `meta` and the owner marker in place of whatever
    /// metadata it carried.
    pub fn encode(&self, meta: &Metadata, owner: Option<&[u8]>) -> Result<Vec<u8>> {
        let is_meta = |id: &[u8; 4]| {
            matches!(id, b"VP8X" | b"ICCP" | b"EXIF" | b"XMP ") || *id == OWNER_CHUNK
        };
        let image: Vec<&Chunk> = self.chunks.iter().filter(|c| !is_meta(&c.id)).collect();
        let owner_data = owner.map(|o| [OWNER_PREFIX, o].concat());
        let animated = self.is_animated();
        let had_vp8x = self.chunk(b"VP8X").is_some();
        let needs_vp8x = had_vp8x || !meta.is_empty() || owner_data.is_some();

        let mut out_chunks: Vec<([u8; 4], &[u8])> = Vec::with_capacity(image.len() + 5);
        let vp8x;
        if needs_vp8x {
            let (w, h, alpha) = self.canvas()?;
            ensure!(
                (1..=1 << 24).contains(&w) && (1..=1 << 24).contains(&h),
                "webp: bad canvas size"
            );
            let mut flags = 0;
            for (set, flag) in [
                (meta.icc.is_some(), FLAG_ICC),
                (alpha, FLAG_ALPHA),
                (meta.exif.is_some(), FLAG_EXIF),
                (meta.xmp.is_some(), FLAG_XMP),
                (animated, FLAG_ANIMATION),
            ] {
                if set {
                    flags |= flag;
                }
            }
            let mut data = [0u8; 10];
            data[0] = flags;
            data[4..7].copy_from_slice(&(w - 1).to_le_bytes()[..3]);
            data[7..10].copy_from_slice(&(h - 1).to_le_bytes()[..3]);
            vp8x = data;
            out_chunks.push((*b"VP8X", &vp8x));
        }
        if let Some(icc) = &meta.icc {
            out_chunks.push((*b"ICCP", icc));
        }
        // Known image chunks first, unknown ones after the metadata (spec order).
        let known = |id: &[u8; 4]| matches!(id, b"ANIM" | b"ANMF" | b"ALPH" | b"VP8 " | b"VP8L");
        out_chunks.extend(
            image
                .iter()
                .filter(|c| known(&c.id))
                .map(|c| (c.id, &c.data[..])),
        );
        if let Some(exif) = &meta.exif {
            out_chunks.push((*b"EXIF", exif));
        }
        if let Some(xmp) = &meta.xmp {
            out_chunks.push((*b"XMP ", xmp));
        }
        out_chunks.extend(
            image
                .iter()
                .filter(|c| !known(&c.id))
                .map(|c| (c.id, &c.data[..])),
        );
        if let Some(owner) = &owner_data {
            out_chunks.push((OWNER_CHUNK, owner));
        }

        let body: usize = out_chunks
            .iter()
            .map(|(_, d)| 8 + d.len() + (d.len() & 1))
            .sum();
        let riff_len = u32::try_from(4 + body).map_err(|_| anyhow!("webp: file too large"))?;
        let mut out = Vec::with_capacity(8 + riff_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_len.to_le_bytes());
        out.extend_from_slice(b"WEBP");
        for (id, data) in out_chunks {
            out.extend_from_slice(&id);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
            if data.len() & 1 == 1 {
                out.push(0);
            }
        }
        Ok(out)
    }
}

fn u24(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], 0])
}

fn fourcc(id: &[u8; 4]) -> String {
    String::from_utf8_lossy(id).into_owned()
}

/// Some writers prefix the WebP EXIF chunk with JPEG's "Exif\0\0".
fn strip_exif_prefix(data: Bytes) -> Bytes {
    if data.starts_with(b"Exif\0\0") {
        data.slice(6..)
    } else {
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lossless_webp(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
        let mut out = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut out)
            .encode(img.as_raw(), w, h, image::ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    #[test]
    fn lossless_gains_vp8x_with_flags_and_round_trips() {
        let webp = WebP::parse(lossless_webp(33, 17).into()).unwrap();
        let meta = Metadata {
            exif: Some(Bytes::from_static(b"II*\0exif")),
            icc: Some(Bytes::from_static(b"icc")),
            xmp: Some(Bytes::from_static(b"<x/>")),
        };
        let out = webp.encode(&meta, Some(b"photo.png")).unwrap();

        let again = WebP::parse(out.clone().into()).unwrap();
        assert_eq!(again.metadata(), meta);
        assert_eq!(again.owner().as_deref(), Some(&b"photo.png"[..]));
        let vp8x = again.chunk(b"VP8X").unwrap();
        // The alpha bit mirrors the VP8L header (the image crate always sets it).
        let (w, h, alpha) = webp.canvas().unwrap();
        let expected = FLAG_ICC | FLAG_EXIF | FLAG_XMP | if alpha { FLAG_ALPHA } else { 0 };
        assert_eq!(vp8x[0], expected);
        assert_eq!((w, h), (33, 17));
        assert_eq!(again.canvas().unwrap(), (33, 17, alpha));

        let decoded = image::load_from_memory(&out).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (33, 17));
    }

    #[test]
    fn no_metadata_keeps_simple_format() {
        let src = lossless_webp(8, 8);
        let out = WebP::parse(src.clone().into())
            .unwrap()
            .encode(&Metadata::default(), None)
            .unwrap();
        assert_eq!(out, src);
    }

    #[test]
    fn truncated_input_is_an_error() {
        let mut src = lossless_webp(8, 8);
        src[16] = 0xff; // first chunk length now overruns the file
        assert!(WebP::parse(src.into()).is_err());
        assert!(WebP::parse(Bytes::from_static(b"RIFF")).is_err());
    }
}
