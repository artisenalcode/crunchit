use anyhow::Result;
use img_parts::png::Png;
use img_parts::{Bytes, ImageEXIF};
use oxipng::{InFile, Options as OxiOptions, OutFile, StripChunks, optimize as oxi_optimize};
use std::fs;
use std::path::Path;

pub(crate) fn optimize(path: &Path, _lossy: bool) -> Result<u64> {
    let initial_size = fs::metadata(path)?.len();

    // oxipng's Safe strip preset keeps color-affecting chunks (iCCP, sRGB,
    // cICP, ...) but eXIf isn't among them — it doesn't affect display, so
    // it's dropped. Pull it out first and reinject it after.
    let original_bytes = fs::read(path)?;
    let exif = match Png::from_bytes(Bytes::from(original_bytes)) {
        Ok(png) => png.exif(),
        Err(_) => None,
    };

    let mut options = OxiOptions::from_preset(6); // Max compression
    options.strip = StripChunks::Safe;

    let in_file = InFile::Path(path.to_path_buf());
    let out_file = OutFile::Path {
        path: Some(path.to_path_buf()),
        preserve_attrs: false,
    };

    oxi_optimize(&in_file, &out_file, &options)?;

    if let Some(exif) = exif {
        let encoded = fs::read(path)?;
        let mut png = Png::from_bytes(Bytes::from(encoded))?;
        png.set_exif(Some(exif));
        let out = fs::File::create(path)?;
        png.encoder().write_to(out)?;
    }

    let final_size = fs::metadata(path)?.len();
    if initial_size > final_size {
        Ok(initial_size - final_size)
    } else {
        Ok(0)
    }
}
