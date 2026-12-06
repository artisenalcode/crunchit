//! End-to-end metadata tests: drive the binary and inspect what it wrote.

use image::codecs::jpeg::JpegEncoder;
use image::{ImageBuffer, Rgba};
use img_parts::jpeg::{Jpeg, JpegSegment};
use img_parts::{Bytes, ImageEXIF, ImageICC};
use std::fs;
use std::path::Path;
use std::process::Command;

const DATE: &[u8; 20] = b"2023:09:08 18:57:52\0";
const XMP: &[u8] = b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF/></x:xmpmeta>";
const XMP_PREFIX: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

fn run(dir: &Path, args: &[&str]) {
    let status = Command::new(env!("CARGO_BIN_EXE_crunchit"))
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success());
}

/// Little-endian TIFF with IFD0 = { Orientation, DateTime }.
fn exif(orientation: u16) -> Vec<u8> {
    let mut v = b"II*\0".to_vec();
    v.extend_from_slice(&8u32.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    // Orientation: SHORT, 1, inline
    v.extend_from_slice(&0x0112u16.to_le_bytes());
    v.extend_from_slice(&3u16.to_le_bytes());
    v.extend_from_slice(&1u32.to_le_bytes());
    v.extend_from_slice(&orientation.to_le_bytes());
    v.extend_from_slice(&[0, 0]);
    // DateTime: ASCII, 20, at offset 38 (8 + 2 + 2*12 + 4)
    v.extend_from_slice(&0x0132u16.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&20u32.to_le_bytes());
    v.extend_from_slice(&38u32.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(DATE);
    v
}

fn orientation_of(exif: &[u8]) -> u16 {
    u16::from_le_bytes([exif[18], exif[19]])
}

fn p3_icc() -> Vec<u8> {
    moxcms::ColorProfile::new_display_p3().encode().unwrap()
}

/// A 40x20 JPEG carrying EXIF (rotate 90°), a Display P3 profile and XMP.
fn tagged_jpeg(path: &Path) {
    let img = ImageBuffer::from_fn(40, 20, |x, _| Rgba([(x * 6) as u8, 90, 160, 255]));
    let mut encoded = Vec::new();
    JpegEncoder::new_with_quality(&mut encoded, 95)
        .encode_image(&image::DynamicImage::ImageRgba8(img))
        .unwrap();
    let mut jpeg = Jpeg::from_bytes(encoded.into()).unwrap();
    jpeg.set_exif(Some(exif(6).into()));
    jpeg.set_icc_profile(Some(p3_icc().into()));
    jpeg.segments_mut().insert(
        3,
        JpegSegment::new_with_contents(0xE1, [XMP_PREFIX, XMP].concat().into()),
    );
    jpeg.encoder()
        .write_to(fs::File::create(path).unwrap())
        .unwrap();
}

fn riff_chunk<'a>(file: &'a [u8], id: &[u8; 4]) -> Option<&'a [u8]> {
    let mut pos = 12;
    while pos + 8 <= file.len() {
        let len = u32::from_le_bytes(file[pos + 4..pos + 8].try_into().unwrap()) as usize;
        if &file[pos..pos + 4] == id {
            return Some(&file[pos + 8..pos + 8 + len]);
        }
        pos += 8 + len + (len & 1);
    }
    None
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn webp_and_avif_variants_keep_metadata_upright() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("photo.jpg");
    tagged_jpeg(&src);
    let src_mtime = fs::metadata(&src).unwrap().modified().unwrap();

    run(
        dir.path(),
        &["--convert", "webp,avif", "--avif-speed", "10"],
    );

    let webp = fs::read(dir.path().join("photo.webp")).unwrap();
    let vp8x = riff_chunk(&webp, b"VP8X").expect("VP8X header");
    assert_eq!(vp8x[0] & 0x2c, 0x2c, "ICC, EXIF and XMP flags must be set");
    let webp_exif = riff_chunk(&webp, b"EXIF").expect("EXIF kept");
    assert!(contains(webp_exif, DATE), "capture date kept");
    assert_eq!(
        orientation_of(webp_exif),
        1,
        "orientation reset after rotating"
    );
    assert_eq!(riff_chunk(&webp, b"ICCP").unwrap(), &p3_icc()[..]);
    assert_eq!(riff_chunk(&webp, b"XMP ").unwrap(), XMP);
    let decoded = image::load_from_memory(&webp).unwrap();
    assert_eq!(
        (decoded.width(), decoded.height()),
        (20, 40),
        "pixels rotated"
    );

    let avif = fs::read(dir.path().join("photo.avif")).unwrap();
    assert_eq!(&avif[4..12], b"ftypavif");
    assert!(contains(&avif, DATE), "EXIF embedded in AVIF");
    assert!(
        contains(&avif, b"crunchit:source=photo.jpg"),
        "owner marker"
    );

    for variant in ["photo.webp", "photo.avif"] {
        let mtime = fs::metadata(dir.path().join(variant))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(mtime, src_mtime, "{variant} takes the source's date");
    }
}

#[test]
fn strip_metadata_drops_exif_and_xmp_but_keeps_icc() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("photo.jpg");
    tagged_jpeg(&src);

    run(dir.path(), &["--convert", "webp", "--strip-metadata"]);

    let webp = fs::read(dir.path().join("photo.webp")).unwrap();
    assert!(riff_chunk(&webp, b"EXIF").is_none());
    assert!(riff_chunk(&webp, b"XMP ").is_none());
    assert_eq!(riff_chunk(&webp, b"ICCP").unwrap(), &p3_icc()[..]);
    // Orientation is still applied to the pixels before the EXIF goes.
    let decoded = image::load_from_memory(&webp).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (20, 40));

    // The in-place optimized source loses EXIF/XMP too, and keeps its ICC.
    let jpeg = Jpeg::from_bytes(fs::read(&src).unwrap().into()).unwrap();
    // Only the Orientation survives (it decides which way up the pixels display).
    let kept = jpeg.exif().expect("orientation-only EXIF");
    assert_eq!(kept.len(), 26);
    assert_eq!(orientation_of(&kept), 6);
    assert!(!contains(&kept, DATE), "capture date removed");
    assert_eq!(jpeg.icc_profile().as_deref(), Some(&p3_icc()[..]));
    assert!(!contains(&fs::read(&src).unwrap(), XMP));
}

#[test]
fn jpeg_optimize_keeps_xmp_and_iptc() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("photo.jpg");
    tagged_jpeg(&src);
    let mut jpeg = Jpeg::from_bytes(fs::read(&src).unwrap().into()).unwrap();
    let iptc = Bytes::from_static(b"Photoshop 3.0\08BIM-caption");
    jpeg.segments_mut()
        .insert(3, JpegSegment::new_with_contents(0xED, iptc.clone()));
    jpeg.encoder()
        .write_to(fs::File::create(&src).unwrap())
        .unwrap();
    let before = fs::metadata(&src).unwrap().len();

    run(dir.path(), &["--lossy"]);

    let bytes = fs::read(&src).unwrap();
    assert!((bytes.len() as u64) < before, "lossy pass should shrink");
    let jpeg = Jpeg::from_bytes(bytes.clone().into()).unwrap();
    assert_eq!(
        jpeg.exif().as_deref(),
        Some(&exif(6)[..]),
        "EXIF untouched in place"
    );
    assert!(contains(&bytes, XMP), "XMP kept");
    assert!(contains(&bytes, &iptc), "IPTC kept");
}

#[test]
fn foreign_file_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("photo.jpg");
    tagged_jpeg(&src);
    let theirs = dir.path().join("photo.webp");
    fs::write(&theirs, b"someone else's file").unwrap();
    // Make theirs older than the source, the case the old code overwrote.
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000);
    fs::File::options()
        .write(true)
        .open(&theirs)
        .unwrap()
        .set_modified(old)
        .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_crunchit"))
        .arg(dir.path())
        .args(["--convert", "webp"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(fs::read(&theirs).unwrap(), b"someone else's file");
    assert!(!dir.path().join("photo-1.webp").exists(), "no duplicate");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not overwriting"), "{stderr}");
}

#[test]
fn heic_style_collision_uses_numbered_name_and_is_stable() {
    // A JPEG source cannot collide with its own .jpg, so exercise numbering on WebP
    // variants marked by another source: photo.png owns photo.webp, so photo.jpg's
    // variant goes to photo-1.webp, and re-runs keep that assignment.
    let dir = tempfile::tempdir().unwrap();
    tagged_jpeg(&dir.path().join("photo.jpg"));
    ImageBuffer::from_pixel(8, 8, Rgba([1u8, 2, 3, 255]))
        .save(dir.path().join("photo.png"))
        .unwrap();
    run(dir.path(), &["--convert", "webp"]);
    run(dir.path(), &["--convert", "webp"]);
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["photo-1.webp", "photo.jpg", "photo.png", "photo.webp"]
    );
}

#[test]
fn animated_webp_is_not_flattened() {
    let dir = tempfile::tempdir().unwrap();
    let frames: Vec<_> = (0..3u8)
        .map(|i| image::Frame::new(ImageBuffer::from_pixel(16, 16, Rgba([i * 80, 0, 0, 255]))))
        .collect();
    let gif_path = dir.path().join("anim.gif");
    {
        let mut enc = image::codecs::gif::GifEncoder::new(fs::File::create(&gif_path).unwrap());
        enc.encode_frames(frames).unwrap();
    }
    run(dir.path(), &["--convert", "webp"]);
    fs::remove_file(&gif_path).unwrap();
    let webp_path = dir.path().join("anim.webp");
    let before = fs::read(&webp_path).unwrap();
    assert!(riff_chunk(&before, b"ANIM").is_some());

    run(dir.path(), &[]);
    let after = fs::read(&webp_path).unwrap();
    assert!(riff_chunk(&after, b"ANIM").is_some(), "animation kept");
    assert_eq!(after, before);
}
