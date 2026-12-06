//! Colour conversion for encoders that cannot embed an ICC profile.

use anyhow::{Result, anyhow};
use image::RgbaImage;
use moxcms::{ColorProfile, Layout, TransformOptions};

/// Converts RGBA8 pixels from the colour space of `icc` to sRGB, so they render the
/// same without the profile. Alpha passes through. Costs one full pass over the
/// pixels plus one output buffer of the same size.
pub fn rgba_to_srgb(rgba: &RgbaImage, icc: &[u8]) -> Result<RgbaImage> {
    let source = ColorProfile::new_from_slice(icc).map_err(|e| anyhow!("icc: {e:?}"))?;
    let transform = source
        .create_transform_8bit(
            Layout::Rgba,
            &ColorProfile::new_srgb(),
            Layout::Rgba,
            TransformOptions::default(),
        )
        .map_err(|e| anyhow!("icc transform: {e:?}"))?;
    let mut out = vec![0u8; rgba.as_raw().len()];
    transform
        .transform(rgba.as_raw(), &mut out)
        .map_err(|e| anyhow!("icc transform: {e:?}"))?;
    RgbaImage::from_raw(rgba.width(), rgba.height(), out)
        .ok_or_else(|| anyhow!("icc transform: size mismatch"))
}

/// An encoded Display P3 profile, for HEIC files that signal P3 with an nclx box
/// instead of embedding an ICC profile.
#[cfg(feature = "heic")]
pub fn display_p3_icc() -> Result<Vec<u8>> {
    ColorProfile::new_display_p3()
        .encode()
        .map_err(|e| anyhow!("icc encode: {e:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p3_red_maps_to_srgb_red_and_srgb_is_identity() {
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        let srgb = ColorProfile::new_srgb().encode().unwrap();
        let img = RgbaImage::from_pixel(2, 2, image::Rgba([200, 120, 40, 128]));

        let same = rgba_to_srgb(&img, &srgb).unwrap();
        for (a, b) in same.pixels().zip(img.pixels()) {
            for c in 0..4 {
                assert!(a[c].abs_diff(b[c]) <= 1, "{a:?} vs {b:?}");
            }
        }

        // P3 is wider: the same values in P3 are more saturated, so in sRGB the red
        // channel rises and blue falls; alpha is untouched.
        let converted = rgba_to_srgb(&img, &p3).unwrap();
        let px = converted.get_pixel(0, 0);
        assert!(px[0] > 200 && px[2] < 40, "{px:?}");
        assert_eq!(px[3], 128);
    }

    #[test]
    fn garbage_profile_is_an_error() {
        let img = RgbaImage::new(1, 1);
        assert!(rgba_to_srgb(&img, b"not an icc profile").is_err());
    }
}
