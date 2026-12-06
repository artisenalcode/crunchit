use crate::output;
use crate::webpmux::WebP;
use anyhow::Result;
use image::codecs::webp::WebPEncoder;
use img_parts::Bytes;
use std::fs;
use std::path::Path;

/// Lossless re-encode, kept only when smaller. Metadata (ICC, EXIF, XMP) is read
/// from the original and written back; `--strip-metadata` keeps only ICC.
pub(crate) fn optimize(path: &Path, _lossy: bool, strip: bool) -> Result<u64> {
    let original = Bytes::from(fs::read(path)?);
    let initial = original.len();
    let source = WebP::parse(original.clone())?;
    if source.is_animated() {
        // The decoder yields only the first frame: re-encoding would drop the rest.
        return Ok(0);
    }
    let mut meta = source.metadata();
    let owner = source.owner();
    if strip {
        meta.strip_private();
    }

    let img = image::load_from_memory(&original)?;
    let mut encoded = Vec::new();
    img.write_with_encoder(WebPEncoder::new_lossless(&mut encoded))?;
    let mut best = WebP::parse(encoded.into())?.encode(&meta, owner.as_deref())?;

    if strip {
        // Removing the metadata alone (no re-encode) may already be the smallest.
        let remuxed = source.encode(&meta, owner.as_deref())?;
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
