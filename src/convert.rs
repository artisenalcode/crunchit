//! Variant generation: PNG/JPEG → WebP/AVIF, animated GIF → animated WebP,
//! HEIC/HEIF → JPEG (+ WebP/AVIF from the same decoded pixels).
//!
//! Every variant keeps the source's metadata (EXIF, XMP, ICC) unless
//! `--strip-metadata` is set, has its pixels rotated upright with the EXIF
//! Orientation reset to match, takes the source's modification time, and carries
//! an owner marker (see `output`). Files crunchit generated are never used as
//! sources themselves.

use crate::metadata::{self, Metadata};
use crate::output::{self, Claims, OnUnmarked, Target};
use crate::webpmux::WebP;
use anyhow::{Result, anyhow};
use image::buffer::ConvertBuffer;
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, RgbImage, RgbaImage};
use img_parts::Bytes;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

pub struct ConvertOptions {
    pub webp: bool,
    pub webp_quality: f32,
    pub avif: bool,
    pub avif_quality: f32,
    pub avif_speed: u8,
}

/// Per-run settings shared by all workers.
pub struct Ctx<'a> {
    pub strip: bool,
    pub claims: &'a Claims,
    pub warn: &'a (dyn Fn(&Path, &str) + Sync),
}

/// Upright pixels plus the metadata that goes with them.
struct Decoded {
    rgba: RgbaImage,
    meta: Metadata,
}

/// (variants created, bytes written) for `path`; (0, 0) if none were due.
pub fn convert_file(path: &Path, opts: &ConvertOptions, ctx: &Ctx) -> Result<(usize, u64)> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_heic = matches!(ext.as_str(), "heic" | "heif");
    if !is_heic && !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif") {
        return Ok((0, 0));
    }
    if is_heic && !cfg!(feature = "heic") {
        return Ok((0, 0));
    }
    if matches!(ext.as_str(), "jpg" | "jpeg") && output::owner_of(path).is_some() {
        return Ok((0, 0)); // a variant crunchit made; its own source handles it
    }

    // Pick targets and skip fresh ones before decoding: decoding is the costly part.
    let source_stem = path
        .file_stem()
        .ok_or_else(|| anyhow!("source has no file name"))?
        .to_string_lossy()
        .into_owned();
    let pick = |stem: &str, target_ext: &str| {
        let on_unmarked = if target_ext == "jpg" {
            OnUnmarked::NextName
        } else {
            OnUnmarked::Stop
        };
        output::pick_target(path, stem, target_ext, ctx.claims, on_unmarked)
    };
    // Some(path) when the variant must be (re)written.
    let due = |target: Target, target_ext: &str| -> Option<PathBuf> {
        match target {
            Target::Usable(t) if output::is_fresh(&t, path) => None,
            Target::Usable(t) => Some(t),
            // Up to date: most likely a variant from a version before owner markers.
            Target::Unmarked(t) if output::is_fresh(&t, path) => None,
            Target::Unmarked(t) => {
                let msg = format!(
                    "{} is older than its source but was not made by this version of \
                     crunchit; not overwriting it (delete it to regenerate)",
                    t.display()
                );
                (ctx.warn)(path, &msg);
                None
            }
            Target::Exhausted => {
                (ctx.warn)(
                    path,
                    &format!("no free name for the .{target_ext} variant; skipped"),
                );
                None
            }
        }
    };

    if ext == "gif" {
        if !opts.webp {
            return Ok((0, 0));
        }
        return match due(pick(&source_stem, "webp"), "webp") {
            Some(target) => gif_to_animated_webp(path, &target, opts.webp_quality).map(|n| (1, n)),
            None => Ok((0, 0)),
        };
    }

    // A HEIC's WebP/AVIF follow the name its JPEG got (photo-1.jpg → photo-1.webp),
    // so each set stays grouped.
    let mut variant_stem = source_stem.clone();
    let jpeg_target = if is_heic {
        let target = pick(&source_stem, "jpg");
        if let Target::Usable(t) = &target
            && let Some(stem) = t.file_stem()
        {
            variant_stem = stem.to_string_lossy().into_owned();
        }
        due(target, "jpg")
    } else {
        None
    };
    let webp_target = opts
        .webp
        .then(|| due(pick(&variant_stem, "webp"), "webp"))
        .flatten();
    let avif_target = opts
        .avif
        .then(|| due(pick(&variant_stem, "avif"), "avif"))
        .flatten();
    if jpeg_target.is_none() && webp_target.is_none() && avif_target.is_none() {
        return Ok((0, 0));
    }

    let mut decoded = if is_heic {
        decode_heic(path, ctx)?
    } else {
        decode_still(path, &ext, ctx)?
    };
    if ctx.strip {
        decoded.meta.strip_private();
    }
    let source_name = path
        .file_name()
        .ok_or_else(|| anyhow!("source has no file name"))?
        .to_string_lossy()
        .into_owned();

    let mut created = 0;
    let mut bytes = 0;
    let mut record = |data: Vec<u8>, target: &Path| -> Result<()> {
        output::write_atomic(target, &data, path, false)?;
        created += 1;
        bytes += data.len() as u64;
        Ok(())
    };
    if let Some(target) = jpeg_target {
        record(encode_jpeg(&decoded, &source_name, path, ctx)?, &target)?;
    }
    if let Some(target) = webp_target {
        record(
            encode_webp(&decoded, &source_name, opts.webp_quality)?,
            &target,
        )?;
    }
    if let Some(target) = avif_target {
        record(
            encode_avif(&decoded, &source_name, opts, path, ctx)?,
            &target,
        )?;
    }
    Ok((created, bytes))
}

/// Decodes PNG/JPEG, applies the EXIF orientation to the pixels and resets the tag.
fn decode_still(path: &Path, ext: &str, ctx: &Ctx) -> Result<Decoded> {
    let bytes = Bytes::from(fs::read(path)?);
    let mut meta = match ext {
        "png" => metadata::read_png(bytes.clone()),
        _ => img_parts::jpeg::Jpeg::from_bytes(bytes.clone())
            .map(|jpeg| metadata::read_jpeg(&jpeg).0)
            .unwrap_or_default(),
    };
    let mut img = image::load_from_memory(&bytes)?;
    if let Some(exif) = meta.exif.take() {
        match metadata::take_orientation(&exif) {
            Ok((orientation, patched)) => {
                if let Some(orientation) = orientation {
                    img.apply_orientation(orientation);
                }
                meta.exif = Some(patched);
            }
            Err(e) => (ctx.warn)(path, &format!("unreadable EXIF dropped ({e})")),
        }
    }
    Ok(Decoded {
        rgba: img.into_rgba8(),
        meta,
    })
}

fn encode_jpeg(d: &Decoded, source_name: &str, path: &Path, ctx: &Ctx) -> Result<Vec<u8>> {
    let rgb: RgbImage = d.rgba.convert();
    let mut encoded = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 85).encode_image(&rgb)?;
    let mut jpeg = img_parts::jpeg::Jpeg::from_bytes(encoded.into())?;
    for block in metadata::write_jpeg(&mut jpeg, &d.meta, Some(source_name.as_bytes())) {
        (ctx.warn)(
            path,
            &format!("{block} too large for a JPEG segment; dropped"),
        );
    }
    metadata::encode_jpeg(jpeg)
}

fn encode_webp(d: &Decoded, source_name: &str, quality: f32) -> Result<Vec<u8>> {
    let encoded =
        webp::Encoder::from_rgba(&d.rgba, d.rgba.width(), d.rgba.height()).encode(quality);
    WebP::parse(Bytes::copy_from_slice(&encoded))?.encode(&d.meta, Some(source_name.as_bytes()))
}

fn encode_avif(
    d: &Decoded,
    source_name: &str,
    opts: &ConvertOptions,
    path: &Path,
    ctx: &Ctx,
) -> Result<Vec<u8>> {
    // System libaom (via libheif) encodes ~20x faster than pure-Rust ravif and can
    // embed the ICC profile and XMP; prefer it when compiled in, fall back to ravif
    // if the AV1 plugin is missing.
    #[cfg(feature = "heic")]
    if let Ok(mut data) = avif_via_libheif(d, opts.avif_quality) {
        output::append_isobmff_owner(&mut data, source_name);
        return Ok(data);
    }

    // ravif cannot embed an ICC profile: convert the pixels to sRGB instead, so
    // wide-gamut sources keep their colours.
    let converted;
    let pixels = match &d.meta.icc {
        Some(icc) => match crate::color::rgba_to_srgb(&d.rgba, icc) {
            Ok(srgb) => {
                converted = srgb;
                &converted
            }
            Err(e) => {
                (ctx.warn)(path, &format!("AVIF: colour profile not applied ({e})"));
                &d.rgba
            }
        },
        None => &d.rgba,
    };
    if d.meta.xmp.is_some() {
        (ctx.warn)(
            path,
            "AVIF: XMP not embedded (needs a --features heic build)",
        );
    }

    use rgb::FromSlice;
    let img = ravif::Img::new(
        pixels.as_raw().as_rgba(),
        pixels.width() as usize,
        pixels.height() as usize,
    );
    let exif_item = d.meta.exif.as_deref().map(metadata::exif_to_isobmff_item);
    let mut encoder = ravif::Encoder::new()
        .with_quality(opts.avif_quality)
        .with_alpha_quality(opts.avif_quality)
        .with_speed(opts.avif_speed);
    if let Some(item) = &exif_item {
        encoder = encoder.with_exif(&item[..]);
    }
    let mut data = encoder
        .encode_rgba(img)
        .map_err(|e| anyhow!("avif encode: {e}"))?
        .avif_file;
    output::append_isobmff_owner(&mut data, source_name);
    Ok(data)
}

#[cfg(feature = "heic")]
fn avif_via_libheif(d: &Decoded, quality: f32) -> Result<Vec<u8>> {
    use libheif_rs::{
        Channel, ColorProfileRaw, ColorSpace, CompressionFormat, EncoderQuality, HeifContext,
        LibHeif, RgbChroma, color_profile_types,
    };

    let (width, height) = d.rgba.dimensions();
    let mut heif_image = libheif_rs::Image::new(width, height, ColorSpace::Rgb(RgbChroma::Rgba))?;
    heif_image.create_plane(Channel::Interleaved, width, height, 8)?;
    {
        let mut planes = heif_image.planes_mut();
        let plane = planes
            .interleaved
            .as_mut()
            .ok_or_else(|| anyhow!("libheif: no interleaved plane"))?;
        let row_bytes = width as usize * 4;
        let stride = plane.stride;
        for (y, chunk) in d.rgba.as_raw().chunks_exact(row_bytes).enumerate() {
            plane.data[y * stride..y * stride + row_bytes].copy_from_slice(chunk);
        }
    }
    if let Some(icc) = &d.meta.icc {
        heif_image.set_color_profile_raw(&ColorProfileRaw::new(
            color_profile_types::PROF,
            icc.to_vec(),
        ))?;
    }

    let lib_heif = LibHeif::new();
    let mut encoder = lib_heif.encoder_for_format(CompressionFormat::Av1)?;
    encoder.set_quality(EncoderQuality::Lossy(quality.clamp(0.0, 100.0) as u8))?;
    let mut ctx = HeifContext::new()?;
    let handle = ctx.encode_image(&heif_image, &mut encoder, None)?;
    if let Some(exif) = &d.meta.exif {
        ctx.add_exif_metadata(&handle, exif)?;
    }
    if let Some(xmp) = &d.meta.xmp {
        ctx.add_xmp_metadata(&handle, xmp)?;
    }
    Ok(ctx.write_to_bytes()?)
}

/// Decodes the primary HEIC/HEIF image upright (libheif applies the container's
/// rotation and mirroring) and collects its ICC profile, EXIF and XMP.
#[cfg(feature = "heic")]
fn decode_heic(path: &Path, ctx: &Ctx) -> Result<Decoded> {
    use libheif_rs::{ColorPrimaries, ColorProfile, ItemId, color_profile_types};
    // Bounds on what one file may make us read.
    const MAX_BLOCKS: usize = 16;
    const MAX_BLOCK_BYTES: usize = 16 << 20;

    let lib_heif = libheif_rs::LibHeif::new();
    let heif = libheif_rs::HeifContext::read_from_file(
        path.to_str().ok_or_else(|| anyhow!("non-utf8 path"))?,
    )?;
    let handle = heif.primary_image_handle()?;
    let decoded = lib_heif.decode(
        &handle,
        libheif_rs::ColorSpace::Rgb(libheif_rs::RgbChroma::Rgba),
        None,
    )?;
    let plane = decoded
        .planes()
        .interleaved
        .ok_or_else(|| anyhow!("heic: no interleaved plane"))?;

    // libheif rows are stride-padded; repack to tight RGBA.
    let (width, height) = (plane.width, plane.height);
    let row_bytes = width as usize * 4;
    let mut rgba = Vec::with_capacity(row_bytes * height as usize);
    for row in 0..height as usize {
        let start = row * plane.stride;
        rgba.extend_from_slice(&plane.data[start..start + row_bytes]);
    }
    let rgba = RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| anyhow!("heic: decoded size mismatch"))?;

    let mut meta = Metadata::default();
    match handle.color_profile_raw() {
        Some(p)
            if {
                let t = p.profile_type();
                t == color_profile_types::PROF || t == color_profile_types::R_ICC
            } =>
        {
            meta.icc = Some(p.data.into());
        }
        _ => match handle.color_profile_nclx().map(|n| n.color_primaries()) {
            Some(ColorPrimaries::SMPTE_EG_432_1) => {
                meta.icc = Some(crate::color::display_p3_icc()?.into());
            }
            Some(ColorPrimaries::ITU_R_BT_709_5) | Some(ColorPrimaries::Unspecified) | None => {}
            Some(other) => (ctx.warn)(path, &format!("colour primaries {other:?} not tagged")),
        },
    }

    let block = |id: ItemId| -> Option<Vec<u8>> {
        if handle.metadata_size(id) > MAX_BLOCK_BYTES {
            (ctx.warn)(path, "oversized metadata block skipped");
            return None;
        }
        handle.metadata(id).ok()
    };
    let mut ids: [ItemId; MAX_BLOCKS] = [0; MAX_BLOCKS];

    let n = handle.metadata_block_ids(&mut ids, b"Exif");
    if let Some(item) = ids[..n].iter().find_map(|&id| block(id)) {
        // libheif already rotated the pixels: keep the EXIF, reset its Orientation.
        match metadata::exif_from_isobmff_item(&item)
            .and_then(|tiff| metadata::take_orientation(&tiff))
        {
            Ok((_, exif)) => meta.exif = Some(exif),
            Err(e) => (ctx.warn)(path, &format!("unreadable EXIF dropped ({e})")),
        }
    }

    let n = handle.metadata_block_ids(&mut ids, b"mime");
    meta.xmp = ids[..n]
        .iter()
        .filter(|&&id| handle.metadata_content_type(id) == Some("application/rdf+xml"))
        .find_map(|&id| block(id))
        .map(Bytes::from);

    Ok(Decoded { rgba, meta })
}

#[cfg(not(feature = "heic"))]
fn decode_heic(_path: &Path, _ctx: &Ctx) -> Result<Decoded> {
    Err(anyhow!("HEIC support needs a --features heic build"))
}

fn gif_to_animated_webp(path: &Path, target: &Path, quality: f32) -> Result<u64> {
    let decoder = GifDecoder::new(BufReader::new(fs::File::open(path)?))?;
    let frames = decoder.into_frames().collect_frames()?;
    let first = frames.first().ok_or_else(|| anyhow!("gif has no frames"))?;
    let (width, height) = first.buffer().dimensions();

    let options = webp_animation::EncoderOptions {
        encoding_config: Some(webp_animation::EncodingConfig {
            quality,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut encoder = webp_animation::Encoder::new_with_options((width, height), options)
        .map_err(|e| anyhow!("webp encoder: {e:?}"))?;

    let mut timestamp_ms: i32 = 0;
    for frame in &frames {
        encoder
            .add_frame(frame.buffer().as_raw(), timestamp_ms)
            .map_err(|e| anyhow!("webp frame: {e:?}"))?;
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay_ms = (numer / denom.max(1)) as i32;
        // Browsers play GIF delays under 20 ms as 100 ms; the WebP encoder rejects 0.
        timestamp_ms += if delay_ms < 20 { 100 } else { delay_ms };
    }

    let data = encoder
        .finalize(timestamp_ms)
        .map_err(|e| anyhow!("webp finalize: {e:?}"))?;
    let source_name = path.file_name().unwrap_or_default().to_string_lossy();
    let data = WebP::parse(Bytes::copy_from_slice(&data))?
        .encode(&Metadata::default(), Some(source_name.as_bytes()))?;
    output::write_atomic(target, &data, path, false)?;
    Ok(data.len() as u64)
}
