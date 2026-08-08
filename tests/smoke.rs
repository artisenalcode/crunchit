use image::codecs::jpeg::JpegEncoder;
use image::{ImageBuffer, Rgba};
use std::fs;
use std::path::Path;
use std::process::Command;

fn run_crunchit(dir: &Path, lossy: bool) {
    let mut args = vec![];
    if lossy {
        args.push("--lossy");
    }
    run_crunchit_args(dir, &args);
}

fn run_crunchit_args(dir: &Path, args: &[&str]) {
    let status = Command::new(env!("CARGO_BIN_EXE_crunchit"))
        .arg(dir)
        .args(args)
        .status()
        .expect("failed to run crunchit");
    assert!(status.success(), "crunchit exited with {status}");
}

fn assert_webp_magic(path: &Path) {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[..4], b"RIFF", "missing RIFF header");
    assert_eq!(&bytes[8..12], b"WEBP", "missing WEBP fourcc");
}

fn gradient(w: u32, h: u32) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    ImageBuffer::from_fn(w, h, |x, y| {
        Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
    })
}

#[test]
fn png_shrinks_and_stays_valid() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.png");
    gradient(128, 128).save(&path).unwrap();
    let before = fs::metadata(&path).unwrap().len();

    run_crunchit(dir.path(), false);

    let after = fs::metadata(&path).unwrap().len();
    assert!(
        after < before,
        "expected png to shrink: {before} -> {after}"
    );
    let img = image::open(&path).unwrap();
    assert_eq!((img.width(), img.height()), (128, 128));
}

#[test]
fn png_optimize_preserves_exif() {
    use img_parts::ImageEXIF;
    use img_parts::png::Png;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.png");
    gradient(64, 64).save(&path).unwrap();

    // A real photo's PNG export can carry an eXIf chunk (orientation, GPS,
    // capture time) — inject a fake one so the test doesn't depend on the
    // encoder we happen to use to build the fixture.
    let bytes = fs::read(&path).unwrap();
    let mut png = Png::from_bytes(bytes.into()).unwrap();
    let exif = img_parts::Bytes::from_static(b"fake-exif-payload");
    png.set_exif(Some(exif.clone()));
    let out = fs::File::create(&path).unwrap();
    png.encoder().write_to(out).unwrap();

    run_crunchit(dir.path(), false);

    let optimized = fs::read(&path).unwrap();
    let optimized_png = Png::from_bytes(optimized.into()).unwrap();
    assert_eq!(
        optimized_png.exif(),
        Some(exif),
        "EXIF was stripped from PNG"
    );
}

#[test]
fn jpeg_lossy_shrinks_and_stays_valid() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.jpg");
    let mut file = fs::File::create(&path).unwrap();
    let mut encoder = JpegEncoder::new_with_quality(&mut file, 100);
    encoder
        .encode_image(&image::DynamicImage::ImageRgba8(gradient(128, 128)))
        .unwrap();
    drop(file);
    let before = fs::metadata(&path).unwrap().len();

    run_crunchit(dir.path(), true);

    let after = fs::metadata(&path).unwrap().len();
    assert!(
        after < before,
        "expected jpeg to shrink: {before} -> {after}"
    );
    let img = image::open(&path).unwrap();
    assert_eq!((img.width(), img.height()), (128, 128));
}

#[test]
fn jpeg_optimize_preserves_icc_and_exif() {
    use img_parts::jpeg::Jpeg;
    use img_parts::{ImageEXIF, ImageICC};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.jpg");
    let mut file = fs::File::create(&path).unwrap();
    let mut encoder = JpegEncoder::new_with_quality(&mut file, 100);
    encoder
        .encode_image(&image::DynamicImage::ImageRgba8(gradient(64, 64)))
        .unwrap();
    drop(file);

    // Inject fake ICC + EXIF, matching what a real camera-shot JPEG carries
    // (a wide-gamut ICC profile and an EXIF block with orientation/GPS).
    let bytes = fs::read(&path).unwrap();
    let mut jpeg = Jpeg::from_bytes(bytes.into()).unwrap();
    let icc = img_parts::Bytes::from_static(b"fake-icc-profile-payload");
    let exif = img_parts::Bytes::from_static(b"fake-exif-payload");
    jpeg.set_icc_profile(Some(icc.clone()));
    jpeg.set_exif(Some(exif.clone()));
    let out = fs::File::create(&path).unwrap();
    jpeg.encoder().write_to(out).unwrap();

    run_crunchit(dir.path(), false);

    let optimized = fs::read(&path).unwrap();
    let optimized_jpeg = Jpeg::from_bytes(optimized.into()).unwrap();
    assert_eq!(
        optimized_jpeg.icc_profile(),
        Some(icc),
        "ICC profile was stripped from JPEG"
    );
    assert_eq!(
        optimized_jpeg.exif(),
        Some(exif),
        "EXIF was stripped from JPEG"
    );
}

#[test]
fn webp_survives_optimization() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.webp");
    let img = image::DynamicImage::ImageRgba8(gradient(64, 64));
    img.save_with_format(&path, image::ImageFormat::WebP)
        .unwrap();
    let before = fs::metadata(&path).unwrap().len();

    run_crunchit(dir.path(), false);

    let after = fs::metadata(&path).unwrap().len();
    assert!(after <= before, "webp grew: {before} -> {after}");
    let img = image::open(&path).unwrap();
    assert_eq!((img.width(), img.height()), (64, 64));
}

#[test]
fn webp_optimize_preserves_icc_and_exif() {
    use img_parts::webp::WebP;
    use img_parts::{ImageEXIF, ImageICC};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.webp");
    let img = image::DynamicImage::ImageRgba8(gradient(64, 64));
    img.save_with_format(&path, image::ImageFormat::WebP)
        .unwrap();

    let bytes = fs::read(&path).unwrap();
    let mut webp = WebP::from_bytes(bytes.into()).unwrap();
    let icc = img_parts::Bytes::from_static(b"fake-icc-profile-payload");
    // WebP's exif() getter validates the payload actually looks like EXIF
    // (a TIFF header) before returning it — unlike Jpeg/Png, which pass
    // raw bytes through unconditionally. Use a minimal valid little-endian
    // TIFF header (magic + IFD0 offset) with an empty IFD0, not arbitrary
    // bytes, so the fixture matches what a real WebP's EXIF chunk contains.
    let exif = img_parts::Bytes::from_static(b"II*\x00\x08\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    webp.set_icc_profile(Some(icc.clone()));
    webp.set_exif(Some(exif.clone()));
    let out = fs::File::create(&path).unwrap();
    webp.encoder().write_to(out).unwrap();

    run_crunchit(dir.path(), false);

    let optimized = fs::read(&path).unwrap();
    let optimized_webp = WebP::from_bytes(optimized.into()).unwrap();
    assert_eq!(
        optimized_webp.icc_profile(),
        Some(icc),
        "ICC profile was stripped from WebP"
    );
    assert_eq!(
        optimized_webp.exif(),
        Some(exif),
        "EXIF was stripped from WebP"
    );
}

#[test]
fn gif_survives_optimization() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.gif");
    let img = image::DynamicImage::ImageRgba8(gradient(64, 64));
    img.save_with_format(&path, image::ImageFormat::Gif)
        .unwrap();
    let before = fs::metadata(&path).unwrap().len();

    run_crunchit(dir.path(), false);

    let after = fs::metadata(&path).unwrap().len();
    assert!(after <= before, "gif grew: {before} -> {after}");
    let img = image::open(&path).unwrap();
    assert_eq!((img.width(), img.height()), (64, 64));
}

#[test]
fn svg_shrinks_and_stays_svg() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.svg");
    let verbose_svg = r##"<?xml version="1.0" encoding="UTF-8"?>
<!-- a comment that should be stripped by the optimiser -->
<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
    <!-- another comment -->
    <rect x="10"   y="10"   width="80"   height="80"   fill="#ff0000" />
</svg>
"##;
    fs::write(&path, verbose_svg).unwrap();
    let before = fs::metadata(&path).unwrap().len();

    run_crunchit(dir.path(), false);

    let after = fs::metadata(&path).unwrap().len();
    assert!(
        after < before,
        "expected svg to shrink: {before} -> {after}"
    );
    let content = fs::read_to_string(&path).unwrap();
    assert!(content.contains("<svg"));
    assert!(!content.contains("a comment"));
}

#[test]
fn convert_creates_webp_variant_once() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("photo.png");
    gradient(128, 128).save(&source).unwrap();

    run_crunchit_args(dir.path(), &["--convert", "webp"]);

    let variant = dir.path().join("photo.webp");
    assert!(variant.exists(), "webp variant not created");
    assert_webp_magic(&variant);
    let img = image::open(&variant).unwrap();
    assert_eq!((img.width(), img.height()), (128, 128));

    // Second run must be a no-op: the fresh variant is not regenerated.
    let mtime = fs::metadata(&variant).unwrap().modified().unwrap();
    run_crunchit_args(dir.path(), &["--convert", "webp"]);
    assert_eq!(
        mtime,
        fs::metadata(&variant).unwrap().modified().unwrap(),
        "variant was regenerated"
    );
}

#[test]
fn convert_creates_avif_variant() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("photo.png");
    gradient(64, 64).save(&source).unwrap();

    run_crunchit_args(dir.path(), &["--convert", "avif"]);

    let variant = dir.path().join("photo.avif");
    assert!(variant.exists(), "avif variant not created");
    let bytes = fs::read(&variant).unwrap();
    assert_eq!(&bytes[4..12], b"ftypavif", "missing avif brand");
}

#[test]
fn convert_animated_gif_to_animated_webp() {
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame};

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("anim.gif");
    let file = fs::File::create(&source).unwrap();
    let mut encoder = GifEncoder::new(file);
    let frames = (0..3u32).map(|i| {
        let buf = ImageBuffer::from_fn(64, 64, |x, y| {
            Rgba([(x + i * 40) as u8, y as u8, (i * 80) as u8, 255])
        });
        Frame::from_parts(buf, 0, 0, Delay::from_numer_denom_ms(100, 1))
    });
    encoder.encode_frames(frames).unwrap();
    drop(encoder);

    run_crunchit_args(dir.path(), &["--convert", "webp"]);

    let variant = dir.path().join("anim.webp");
    assert!(variant.exists(), "animated webp variant not created");
    assert_webp_magic(&variant);
}

#[test]
fn unsupported_files_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    fs::write(&path, "do not touch").unwrap();

    run_crunchit(dir.path(), false);

    assert_eq!(fs::read_to_string(&path).unwrap(), "do not touch");
}
