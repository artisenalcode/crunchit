use crate::output;
use anyhow::Result;
use std::fs;
use std::path::Path;

/// Lossless re-encode of every frame, kept only when smaller. The encoder does not
/// write XMP or ICC extensions, so a GIF carrying an ICC profile is left alone, and
/// one carrying XMP is left alone unless `--strip-metadata` is set.
pub(crate) fn optimize(path: &Path, _lossy: bool, strip: bool) -> Result<u64> {
    let original = fs::read(path)?;

    let mut decoder = gif::DecodeOptions::new();
    decoder.set_color_output(gif::ColorOutput::Indexed);
    let mut reader = decoder
        .read_info(original.as_slice())
        .map_err(|e| anyhow::anyhow!(e))?;

    let mut out = Vec::with_capacity(original.len());
    {
        let mut encoder = gif::Encoder::new(
            &mut out,
            reader.width(),
            reader.height(),
            reader.global_palette().unwrap_or(&[]),
        )
        .map_err(|e| anyhow::anyhow!(e))?;
        encoder
            .set_repeat(reader.repeat())
            .map_err(|e| anyhow::anyhow!(e))?;

        while let Some(frame) = reader.read_next_frame().map_err(|e| anyhow::anyhow!(e))? {
            encoder.write_frame(frame).map_err(|e| anyhow::anyhow!(e))?;
        }
    }

    let would_lose_metadata =
        reader.icc_profile().is_some() || (!strip && reader.xmp_metadata().is_some());
    if !would_lose_metadata && out.len() < original.len() {
        output::replace(path, &out)?;
        Ok((original.len() - out.len()) as u64)
    } else {
        Ok(0)
    }
}
