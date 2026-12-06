//! Metadata carried from a source image to its optimized file or converted variant.
//!
//! Kept by default. `--strip-metadata` drops EXIF and XMP (capture time, GPS, camera,
//! edit history). The ICC profile always stays: it defines how the pixel values map to
//! colours, so dropping it shifts the colours of wide-gamut (e.g. Display P3) photos.

use anyhow::{Result, anyhow, bail};
use image::metadata::Orientation;
use img_parts::jpeg::{Jpeg, JpegSegment};
use img_parts::{Bytes, ImageEXIF, ImageICC};

/// Largest payload one JPEG marker segment can hold (u16 length minus itself).
const JPEG_SEGMENT_MAX: usize = 65_533;
const JPEG_EXIF_PREFIX_LEN: usize = 6; // "Exif\0\0"
const JPEG_XMP_PREFIX: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const APP1: u8 = 0xE1;
const COM: u8 = 0xFE;

/// Prefix of the marker crunchit embeds in every file it generates, followed by the
/// source file name. It lets a later run tell its own variants from the user's files.
pub const OWNER_PREFIX: &[u8] = b"crunchit:source=";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metadata {
    /// Raw TIFF stream, starting at the "II*\0" / "MM\0*" header.
    pub exif: Option<Bytes>,
    pub icc: Option<Bytes>,
    /// XMP packet (UTF-8 XML).
    pub xmp: Option<Bytes>,
}

impl Metadata {
    /// Applies `--strip-metadata`: drop EXIF and XMP, keep the colour profile.
    /// A non-default EXIF Orientation survives as a one-tag EXIF block: it decides
    /// which way up the stored pixels display, so dropping it would turn the image.
    pub fn strip_private(&mut self) {
        self.exif = self
            .exif
            .take()
            .and_then(|exif| match take_orientation(&exif) {
                Ok((Some(o), _)) if o != Orientation::NoTransforms => {
                    Some(orientation_only_exif(o))
                }
                _ => None,
            });
        self.xmp = None;
    }

    pub fn is_empty(&self) -> bool {
        self.exif.is_none() && self.icc.is_none() && self.xmp.is_none()
    }
}

// ---------------------------------------------------------------------------
// EXIF helpers

fn tiff_byte_order(exif: &[u8]) -> Result<bool> {
    match exif.get(0..4) {
        Some(b"II*\0") => Ok(true),
        Some(b"MM\0*") => Ok(false),
        _ => bail!("exif: missing TIFF header"),
    }
}

/// Reads the EXIF Orientation tag and returns it together with a copy of the EXIF
/// whose Orientation is set to 1 ("normal"). Use it when the pixels get rotated
/// upright, so viewers do not rotate them a second time. A stream without the tag
/// comes back unchanged with `None`.
pub fn take_orientation(exif: &[u8]) -> Result<(Option<Orientation>, Bytes)> {
    let le = tiff_byte_order(exif)?;
    let u16_at = |offset: usize| -> Result<u16> {
        let raw: [u8; 2] = exif
            .get(offset..offset + 2)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| anyhow!("exif: truncated IFD0"))?;
        Ok(if le {
            u16::from_le_bytes(raw)
        } else {
            u16::from_be_bytes(raw)
        })
    };
    let u32_at = |offset: usize| -> Result<u32> {
        let raw: [u8; 4] = exif
            .get(offset..offset + 4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| anyhow!("exif: truncated IFD0"))?;
        Ok(if le {
            u32::from_le_bytes(raw)
        } else {
            u32::from_be_bytes(raw)
        })
    };

    let ifd0 = u32_at(4)? as usize;
    let entries = u16_at(ifd0)? as usize;
    for i in 0..entries {
        let entry = ifd0 + 2 + i * 12;
        if u16_at(entry)? != 0x0112 {
            continue;
        }
        // SHORT (type 3), one value, stored inline in the first two value bytes.
        if u16_at(entry + 2)? != 3 || u32_at(entry + 4)? != 1 {
            bail!("exif: unexpected Orientation encoding");
        }
        let orientation = Orientation::from_exif(u16_at(entry + 8)?.min(255) as u8);
        let mut patched = exif.to_vec();
        let one = if le {
            1u16.to_le_bytes()
        } else {
            1u16.to_be_bytes()
        };
        patched[entry + 8..entry + 10].copy_from_slice(&one);
        return Ok((orientation, Bytes::from(patched)));
    }
    Ok((None, Bytes::copy_from_slice(exif)))
}

/// A minimal little-endian EXIF block holding only IFD0 Orientation.
pub fn orientation_only_exif(orientation: Orientation) -> Bytes {
    let mut v = Vec::with_capacity(26);
    v.extend_from_slice(b"II*\0");
    v.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset
    v.extend_from_slice(&1u16.to_le_bytes()); // one entry
    v.extend_from_slice(&0x0112u16.to_le_bytes());
    v.extend_from_slice(&3u16.to_le_bytes()); // SHORT
    v.extend_from_slice(&1u32.to_le_bytes());
    v.extend_from_slice(&u16::from(orientation.to_exif()).to_le_bytes());
    v.extend_from_slice(&[0, 0]);
    v.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
    Bytes::from(v)
}

/// HEIF and AVIF store EXIF behind a big-endian u32 offset to the TIFF header.
#[cfg_attr(not(feature = "heic"), allow(dead_code))] // read side is HEIC-only
pub fn exif_from_isobmff_item(item: &[u8]) -> Result<Bytes> {
    let offset: [u8; 4] = item
        .get(0..4)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| anyhow!("exif item: too short"))?;
    let start = 4usize
        .checked_add(u32::from_be_bytes(offset) as usize)
        .ok_or_else(|| anyhow!("exif item: bad offset"))?;
    let tiff = item
        .get(start..)
        .ok_or_else(|| anyhow!("exif item: offset past end"))?;
    tiff_byte_order(tiff)?;
    Ok(Bytes::copy_from_slice(tiff))
}

/// The inverse of [`exif_from_isobmff_item`], for encoders that embed the item as-is.
pub fn exif_to_isobmff_item(tiff: &[u8]) -> Vec<u8> {
    let mut item = Vec::with_capacity(4 + tiff.len());
    item.extend_from_slice(&0u32.to_be_bytes());
    item.extend_from_slice(tiff);
    item
}

// ---------------------------------------------------------------------------
// JPEG

pub fn read_jpeg(jpeg: &Jpeg) -> (Metadata, Option<Bytes>) {
    let mut xmp = None;
    let mut owner = None;
    for segment in jpeg.segments() {
        let contents = segment.contents();
        if segment.marker() == APP1 && contents.starts_with(JPEG_XMP_PREFIX) && xmp.is_none() {
            xmp = Some(contents.slice(JPEG_XMP_PREFIX.len()..));
        } else if segment.marker() == COM && contents.starts_with(OWNER_PREFIX) {
            owner = Some(contents.slice(OWNER_PREFIX.len()..));
        }
    }
    let meta = Metadata {
        exif: jpeg.exif(),
        icc: jpeg.icc_profile(),
        xmp,
    };
    (meta, owner)
}

/// Replaces the metadata segments of `jpeg` with `meta` and the owner marker.
/// Blocks too large for one JPEG segment are dropped; their names are returned so
/// the caller can warn.
pub fn write_jpeg(jpeg: &mut Jpeg, meta: &Metadata, owner: Option<&[u8]>) -> Vec<&'static str> {
    let mut dropped = Vec::new();

    let exif = meta.exif.clone().filter(|e| {
        let fits = e.len() + JPEG_EXIF_PREFIX_LEN <= JPEG_SEGMENT_MAX;
        if !fits {
            dropped.push("EXIF");
        }
        fits
    });
    jpeg.set_exif(exif);
    jpeg.set_icc_profile(meta.icc.clone());

    let segments = jpeg.segments_mut();
    segments.retain(|s| {
        let c = s.contents();
        !(s.marker() == APP1 && c.starts_with(JPEG_XMP_PREFIX)
            || s.marker() == COM && c.starts_with(OWNER_PREFIX))
    });
    // APP segments go first; insert after the last one so the order stays valid.
    let mut at = segments
        .iter()
        .rposition(|s| (0xE0..=0xEF).contains(&s.marker()))
        .map_or(0, |p| p + 1);
    if let Some(xmp) = &meta.xmp {
        if xmp.len() + JPEG_XMP_PREFIX.len() <= JPEG_SEGMENT_MAX {
            let mut contents = Vec::with_capacity(JPEG_XMP_PREFIX.len() + xmp.len());
            contents.extend_from_slice(JPEG_XMP_PREFIX);
            contents.extend_from_slice(xmp);
            segments.insert(at, JpegSegment::new_with_contents(APP1, contents.into()));
            at += 1;
        } else {
            dropped.push("XMP");
        }
    }
    if let Some(owner) = owner {
        let mut contents = Vec::with_capacity(OWNER_PREFIX.len() + owner.len());
        contents.extend_from_slice(OWNER_PREFIX);
        contents.extend_from_slice(owner);
        segments.insert(at, JpegSegment::new_with_contents(COM, contents.into()));
    }
    dropped
}

pub fn encode_jpeg(jpeg: Jpeg) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(jpeg.len());
    jpeg.encoder().write_to(&mut out)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// PNG (read-only: PNG is never a conversion target, and in-place optimization
// keeps every chunk through oxipng)

pub fn read_png(bytes: Bytes) -> Metadata {
    use img_parts::png::Png;
    const XMP_KEYWORD: &[u8] = b"XML:com.adobe.xmp\0";

    let Ok(png) = Png::from_bytes(bytes) else {
        return Metadata::default();
    };
    // iTXt: keyword\0, compression flag, method, language\0, translated keyword\0, text.
    let xmp = png
        .chunks()
        .iter()
        .filter(|c| &c.kind() == b"iTXt")
        .map(|c| c.contents())
        .find(|c| c.starts_with(XMP_KEYWORD))
        .and_then(|c| {
            let rest = c.slice(XMP_KEYWORD.len()..);
            if rest.first() != Some(&0) {
                return None; // compressed XMP: not carried across formats
            }
            let after_flags = rest.slice(2..);
            let lang_end = after_flags.iter().position(|&b| b == 0)?;
            let translated = after_flags.slice(lang_end + 1..);
            let translated_end = translated.iter().position(|&b| b == 0)?;
            Some(translated.slice(translated_end + 1..))
        });
    Metadata {
        exif: png.exif(),
        icc: png.icc_profile(),
        xmp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exif_with_orientation(le: bool, value: u16) -> Vec<u8> {
        let u16b = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let u32b = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut v = Vec::new();
        v.extend_from_slice(if le { b"II*\0" } else { b"MM\0*" });
        v.extend_from_slice(&u32b(8));
        v.extend_from_slice(&u16b(1)); // one entry
        v.extend_from_slice(&u16b(0x0112));
        v.extend_from_slice(&u16b(3));
        v.extend_from_slice(&u32b(1));
        v.extend_from_slice(&u16b(value));
        v.extend_from_slice(&[0, 0]);
        v.extend_from_slice(&u32b(0)); // no next IFD
        v
    }

    #[test]
    fn orientation_is_read_and_reset() {
        for le in [true, false] {
            let exif = exif_with_orientation(le, 6);
            let (orientation, patched) = take_orientation(&exif).unwrap();
            assert_eq!(orientation, Some(Orientation::Rotate90));
            let (again, _) = take_orientation(&patched).unwrap();
            assert_eq!(again, Some(Orientation::NoTransforms));
        }
    }

    #[test]
    fn malformed_exif_is_an_error_not_a_panic() {
        assert!(take_orientation(b"junk").is_err());
        let mut exif = exif_with_orientation(true, 6);
        exif.truncate(14);
        assert!(take_orientation(&exif).is_err());
        let mut bad_offset = exif_with_orientation(true, 6);
        bad_offset[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(take_orientation(&bad_offset).is_err());
    }

    #[test]
    fn strip_keeps_only_a_non_default_orientation() {
        let mut meta = Metadata {
            exif: Some(exif_with_orientation(false, 8).into()),
            icc: Some(Bytes::from_static(b"icc")),
            xmp: Some(Bytes::from_static(b"<x/>")),
        };
        meta.strip_private();
        let exif = meta.exif.clone().unwrap();
        assert_eq!(exif.len(), 26);
        assert_eq!(
            take_orientation(&exif).unwrap().0,
            Some(Orientation::Rotate270)
        );
        assert!(meta.xmp.is_none() && meta.icc.is_some());

        let mut upright = Metadata {
            exif: Some(exif_with_orientation(true, 1).into()),
            ..Metadata::default()
        };
        upright.strip_private();
        assert!(upright.exif.is_none());
    }

    #[test]
    fn isobmff_exif_item_round_trips() {
        let tiff = exif_with_orientation(false, 1);
        let item = exif_to_isobmff_item(&tiff);
        assert_eq!(exif_from_isobmff_item(&item).unwrap(), tiff);
        assert!(exif_from_isobmff_item(&[0, 0, 0, 200, 1]).is_err());
    }
}
