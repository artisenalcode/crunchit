use anyhow::Result;
use image::codecs::webp::WebPEncoder;
use img_parts::webp::WebP;
use img_parts::{Bytes, ImageEXIF, ImageICC};
use std::fs;
use std::path::Path;

pub(crate) fn optimize(path: &Path, _lossy: bool) -> Result<u64> {
    let initial_size = fs::metadata(path)?.len();

    let original_bytes = fs::read(path)?;
    let (exif, icc) = match WebP::from_bytes(Bytes::from(original_bytes)) {
        Ok(webp) => (webp.exif(), webp.icc_profile()),
        Err(_) => (None, None),
    };

    let img = image::open(path)?;

    let temp_path = path.with_extension("tmp.webp");
    {
        let file = fs::File::create(&temp_path)?;
        let encoder = WebPEncoder::new_lossless(file);
        img.write_with_encoder(encoder)?;
    }

    if exif.is_some() || icc.is_some() {
        let encoded = fs::read(&temp_path)?;
        let mut webp = WebP::from_bytes(Bytes::from(encoded))?;
        webp.set_exif(exif);
        webp.set_icc_profile(icc);
        let out = fs::File::create(&temp_path)?;
        webp.encoder().write_to(out)?;
    }

    let final_size = fs::metadata(&temp_path)?.len();
    if initial_size > final_size {
        fs::rename(&temp_path, path)?;
        Ok(initial_size - final_size)
    } else {
        fs::remove_file(&temp_path)?;
        Ok(0)
    }
}
