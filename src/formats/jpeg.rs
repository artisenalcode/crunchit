use anyhow::Result;
use img_parts::jpeg::Jpeg;
use img_parts::{Bytes, ImageEXIF, ImageICC};
use std::fs;
use std::path::Path;

pub(crate) fn optimize(path: &Path, lossy: bool) -> Result<u64> {
    let initial_size = fs::metadata(path)?.len();

    // The image crate's decode/encode round-trip below drops EXIF/ICC — pull
    // them from the original container first so they can be reinjected after.
    let original_bytes = fs::read(path)?;
    let (exif, icc) = match Jpeg::from_bytes(Bytes::from(original_bytes)) {
        Ok(jpeg) => (jpeg.exif(), jpeg.icc_profile()),
        Err(_) => (None, None),
    };

    // Pure rust "lossless" is re-encoding at high quality
    let quality = if lossy { 85 } else { 100 };

    let img = image::open(path)?;

    let temp_path = path.with_extension("tmp.jpg");
    {
        let mut file = fs::File::create(&temp_path)?;
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, quality);
        encoder.encode_image(&img)?;
    }

    if exif.is_some() || icc.is_some() {
        let encoded = fs::read(&temp_path)?;
        let mut jpeg = Jpeg::from_bytes(Bytes::from(encoded))?;
        jpeg.set_exif(exif);
        jpeg.set_icc_profile(icc);
        let out = fs::File::create(&temp_path)?;
        jpeg.encoder().write_to(out)?;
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
