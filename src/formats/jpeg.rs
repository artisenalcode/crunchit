use crate::metadata::{encode_jpeg, read_jpeg, write_jpeg};
use crate::output;
use anyhow::Result;
use img_parts::Bytes;
use img_parts::jpeg::{Jpeg, JpegSegment};
use std::fs;
use std::path::Path;

const APP13: u8 = 0xED; // IPTC / Photoshop resources
const COM: u8 = 0xFE;

/// Re-encodes the JPEG and keeps the result only when smaller. The encoder drops
/// every marker segment, so the metadata is read from the original first and put
/// back: EXIF, ICC, XMP, IPTC and comments, or only ICC with `--strip-metadata`.
pub(crate) fn optimize(path: &Path, lossy: bool, strip: bool) -> Result<u64> {
    let original = Bytes::from(fs::read(path)?);
    let initial = original.len();
    let source = Jpeg::from_bytes(original.clone())?;
    let (mut meta, owner) = read_jpeg(&source);
    if strip {
        meta.strip_private();
    }
    // IPTC and comments have no slot in `Metadata`: carry them over as raw segments.
    // Our own owner marker (also a COM segment) is handled by `write_jpeg`.
    let extras: Vec<JpegSegment> = if strip {
        Vec::new()
    } else {
        source
            .segments()
            .iter()
            .filter(|s| s.marker() == APP13 || s.marker() == COM)
            .filter(|s| !s.contents().starts_with(crate::metadata::OWNER_PREFIX))
            .cloned()
            .collect()
    };

    // Pure Rust "lossless" is re-encoding at high quality.
    let quality = if lossy { 85 } else { 100 };
    let img = image::load_from_memory(&original)?;
    let mut encoded = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, quality).encode_image(&img)?;
    let mut reencoded = Jpeg::from_bytes(encoded.into())?;
    write_jpeg(&mut reencoded, &meta, owner.as_deref());
    let segments = reencoded.segments_mut();
    let at = segments
        .iter()
        .rposition(|s| (0xE0..=0xEF).contains(&s.marker()))
        .map_or(0, |p| p + 1);
    segments.splice(at..at, extras);
    let mut best = encode_jpeg(reencoded)?;

    if strip {
        // Removing the metadata alone (no re-encode) may already be the smallest.
        let mut remuxed = source;
        remuxed
            .segments_mut()
            .retain(|s| s.marker() != APP13 && s.marker() != COM);
        write_jpeg(&mut remuxed, &meta, owner.as_deref());
        let remuxed = encode_jpeg(remuxed)?;
        if remuxed.len() < best.len() {
            best = remuxed;
        }
    }

    if best.len() < initial {
        output::replace(path, &best)?;
        Ok((initial - best.len()) as u64)
    } else {
        Ok(0)
    }
}
