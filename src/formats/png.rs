use crate::output;
use anyhow::Result;
use img_parts::ImageEXIF;
use oxipng::{Options as OxiOptions, StripChunks, optimize_from_memory};
use std::fs;
use std::path::Path;

/// Lossless oxipng pass. Keeps every chunk by default (EXIF, XMP, text such as
/// generator parameters, timestamps). With `--strip-metadata` it drops everything
/// that does not affect rendering; colour chunks (iCCP, sRGB, gAMA, cHRM, cICP) stay.
pub(crate) fn optimize(path: &Path, _lossy: bool, strip: bool) -> Result<u64> {
    let original = img_parts::Bytes::from(fs::read(path)?);

    let mut options = OxiOptions::from_preset(6); // Max compression
    options.strip = if strip {
        StripChunks::Safe
    } else {
        StripChunks::None
    };
    let mut optimized = optimize_from_memory(&original, &options)?;
    if strip {
        // Safe drops eXIf; put back a non-default Orientation so the image keeps
        // displaying the right way up.
        let mut meta = crate::metadata::read_png(original.clone());
        meta.strip_private();
        if let Some(exif) = meta.exif {
            let mut png = img_parts::png::Png::from_bytes(optimized.into())?;
            png.set_exif(Some(exif));
            let mut out = Vec::new();
            png.encoder().write_to(&mut out)?;
            optimized = out;
        }
    }

    if optimized.len() < original.len() {
        output::replace(path, &optimized)?;
        Ok((original.len() - optimized.len()) as u64)
    } else {
        Ok(0)
    }
}
