//! Where generated files go and how they are written.
//!
//! Every file crunchit generates carries an owner marker naming its source (a JPEG
//! COM segment, a WebP chunk, an AVIF `free` box). A later run uses it to tell its own
//! variants from the user's files: `photo.heic` → `photo.jpg`, but if a `photo.jpg` that
//! crunchit did not make is already there, the variant goes to `photo-1.jpg`, and so on.

use crate::metadata::OWNER_PREFIX;
use crate::webpmux::OWNER_CHUNK;
use anyhow::{Context, Result};
use img_parts::Bytes;
use std::collections::HashSet;
use std::fs;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// `stem.ext`, then `stem-1.ext` .. `stem-9.ext`.
const MAX_SUFFIX: u32 = 9;

/// Targets claimed during this run, so two sources with the same stem
/// (`photo.png`, `photo.jpg`) never write the same `photo.webp` in parallel.
#[derive(Default)]
pub struct Claims(Mutex<HashSet<PathBuf>>);

impl Claims {
    fn claim(&self, path: &Path) -> bool {
        // A poisoned lock only means another worker panicked; the set stays valid.
        let mut set = self.0.lock().unwrap_or_else(|e| e.into_inner());
        set.insert(path.to_path_buf())
    }
}

pub enum Target {
    /// Free, or a variant crunchit made from this same source: write (if stale).
    Usable(PathBuf),
    /// A file without an owner marker sits on the name: the user's own, or a variant
    /// from a crunchit version before markers. Never overwritten.
    Unmarked(PathBuf),
    /// Every candidate name is taken.
    Exhausted,
}

/// How to treat an unmarked file on a candidate name.
#[derive(Clone, Copy)]
pub enum OnUnmarked {
    /// Try the next numbered name (HEIC → JPEG: an unmarked JPEG is the user's).
    NextName,
    /// Stop and report it (WebP/AVIF: it may be a variant from an older version).
    Stop,
}

/// Picks the path for the `ext` variant of `source`: `stem.ext`, then
/// `stem-1.ext` .. `stem-9.ext`. Names marked as made from another source, or
/// claimed by another source in this run, are passed over.
pub fn pick_target(
    source: &Path,
    stem: &str,
    ext: &str,
    claims: &Claims,
    on_unmarked: OnUnmarked,
) -> Target {
    let Some(source_name) = source.file_name() else {
        return Target::Exhausted;
    };
    let source_name = source_name.to_string_lossy();
    let dir = source.parent().unwrap_or(Path::new(""));
    for n in 0..=MAX_SUFFIX {
        let candidate = match n {
            0 => dir.join(format!("{stem}.{ext}")),
            n => dir.join(format!("{stem}-{n}.{ext}")),
        };
        if candidate == source {
            continue;
        }
        let usable = match fs::symlink_metadata(&candidate) {
            Err(_) => true,
            Ok(_) => match owner_of(&candidate) {
                Some(owner) => owner == source_name.as_bytes(),
                None => match on_unmarked {
                    OnUnmarked::NextName => false,
                    OnUnmarked::Stop => return Target::Unmarked(candidate),
                },
            },
        };
        if usable && claims.claim(&candidate) {
            return Target::Usable(candidate);
        }
    }
    Target::Exhausted
}

/// Longest owner marker payload we read back; real ones are a file name.
const MAX_OWNER_BYTES: u64 = 4096;

/// The source name recorded in a file crunchit generated, if any. Reads only
/// headers and seeks past image data, so checking a large variant stays cheap.
pub fn owner_of(path: &Path) -> Option<Bytes> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mut file = BufReader::new(fs::File::open(path).ok()?);
    match ext.as_str() {
        "jpg" | "jpeg" => jpeg_owner(&mut file),
        "webp" => riff_owner(&mut file),
        "avif" => isobmff_owner(&mut file),
        _ => None,
    }
}

fn read_owner_payload<R: Read>(r: &mut R, len: u64) -> Option<Option<Bytes>> {
    if len > MAX_OWNER_BYTES {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf).ok()?;
    let payload = Bytes::from(buf);
    Some(
        payload
            .starts_with(OWNER_PREFIX)
            .then(|| payload.slice(OWNER_PREFIX.len()..)),
    )
}

/// Walks JPEG marker segments up to the image data looking for the COM marker.
fn jpeg_owner<R: Read + Seek>(r: &mut R) -> Option<Bytes> {
    let mut two = [0u8; 2];
    r.read_exact(&mut two).ok()?;
    if two != [0xFF, 0xD8] {
        return None;
    }
    let mut byte = [0u8; 1];
    loop {
        r.read_exact(&mut byte).ok()?;
        if byte[0] != 0xFF {
            return None;
        }
        while byte[0] == 0xFF {
            r.read_exact(&mut byte).ok()?; // skip fill bytes
        }
        match byte[0] {
            0xD0..=0xD7 | 0x01 => continue, // markers without a length
            0xDA | 0xD9 => return None,     // image data or end: no marker before it
            marker => {
                r.read_exact(&mut two).ok()?;
                let body = u64::from(u16::from_be_bytes(two)).checked_sub(2)?;
                if marker == 0xFE {
                    if let Some(Some(owner)) = read_owner_payload(r, body) {
                        return Some(owner);
                    }
                } else {
                    r.seek(SeekFrom::Current(body as i64)).ok()?;
                }
            }
        }
    }
}

fn riff_owner<R: Read + Seek>(r: &mut R) -> Option<Bytes> {
    let mut header = [0u8; 12];
    r.read_exact(&mut header).ok()?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WEBP" {
        return None;
    }
    let mut chunk = [0u8; 8];
    while r.read_exact(&mut chunk).is_ok() {
        let len = u64::from(u32::from_le_bytes(chunk[4..8].try_into().ok()?));
        if chunk[0..4] == OWNER_CHUNK {
            return read_owner_payload(r, len)?;
        }
        r.seek(SeekFrom::Current((len + (len & 1)) as i64)).ok()?;
    }
    None
}

/// Appends the owner marker as a trailing ISOBMFF `free` box. Readers skip `free`
/// boxes, and appending moves no existing data, so item offsets stay valid.
pub fn append_isobmff_owner(file: &mut Vec<u8>, source_name: &str) {
    let payload_len = OWNER_PREFIX.len() + source_name.len();
    file.reserve(8 + payload_len);
    file.extend_from_slice(&((8 + payload_len) as u32).to_be_bytes());
    file.extend_from_slice(b"free");
    file.extend_from_slice(OWNER_PREFIX);
    file.extend_from_slice(source_name.as_bytes());
}

/// Walks top-level ISOBMFF boxes looking for the owner `free` box.
fn isobmff_owner<R: Read + Seek>(r: &mut R) -> Option<Bytes> {
    let mut header = [0u8; 8];
    while r.read_exact(&mut header).is_ok() {
        let size32 = u64::from(u32::from_be_bytes(header[0..4].try_into().ok()?));
        let payload = match size32 {
            0 => return None, // box runs to end of file: nothing after it
            1 => {
                let mut large = [0u8; 8];
                r.read_exact(&mut large).ok()?;
                u64::from_be_bytes(large).checked_sub(16)?
            }
            n => n.checked_sub(8)?,
        };
        if &header[4..8] == b"free" {
            if let Some(Some(owner)) = read_owner_payload(r, payload) {
                return Some(owner);
            }
            continue;
        }
        r.seek(SeekFrom::Current(i64::try_from(payload).ok()?))
            .ok()?;
    }
    None
}

/// A variant is fresh when it exists and is at least as new as its source.
pub fn is_fresh(target: &Path, source: &Path) -> bool {
    let target_mtime = fs::metadata(target).and_then(|m| m.modified());
    let source_mtime = fs::metadata(source).and_then(|m| m.modified());
    matches!((target_mtime, source_mtime), (Ok(t), Ok(s)) if t >= s)
}

/// Writes `data` to `target` through a temporary sibling and a rename, so a crash
/// never leaves a half-written file. The new file takes the modification time of
/// `times_from` (and its permissions when `keep_permissions`), so the file's date is
/// not lost and freshness checks still hold.
pub fn write_atomic(
    target: &Path,
    data: &[u8],
    times_from: &Path,
    keep_permissions: bool,
) -> Result<()> {
    let name = target.file_name().context("target has no file name")?;
    let tmp = target.with_file_name(format!(".{}.crunchit-tmp", name.to_string_lossy()));
    let reference = fs::metadata(times_from).ok();

    let result = (|| -> Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(data)?;
        if let Some(meta) = &reference {
            if let Ok(mtime) = meta.modified() {
                file.set_modified(mtime)?;
            }
            if keep_permissions {
                file.set_permissions(meta.permissions())?;
            }
        }
        drop(file);
        fs::rename(&tmp, target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.with_context(|| format!("writing {}", target.display()))
}

/// Replaces `path` in place with `data`, keeping its date and permissions.
pub fn replace(path: &Path, data: &[u8]) -> Result<()> {
    write_atomic(path, data, path, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isobmff_owner_round_trips_and_ignores_junk() {
        use std::io::Cursor;
        let mut file = vec![
            0, 0, 0, 16, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f', 0, 0, 0, 0,
        ];
        assert_eq!(isobmff_owner(&mut Cursor::new(file.clone())), None);
        append_isobmff_owner(&mut file, "photo.png");
        assert_eq!(
            isobmff_owner(&mut Cursor::new(file)).as_deref(),
            Some(&b"photo.png"[..])
        );
        // A box claiming more bytes than the file holds ends the scan.
        let junk = [0, 0, 1, 0, b'f', b'r', b'e', b'e'];
        assert_eq!(isobmff_owner(&mut Cursor::new(junk)), None);
    }

    #[test]
    fn jpeg_and_webp_owner_markers_are_found() {
        use crate::metadata::{Metadata, encode_jpeg, write_jpeg};
        use std::io::Cursor;
        let img = image::RgbImage::new(4, 4);
        let mut jpg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpg)
            .encode_image(&img)
            .unwrap();
        assert_eq!(jpeg_owner(&mut Cursor::new(jpg.clone())), None);
        let mut jpeg = img_parts::jpeg::Jpeg::from_bytes(jpg.into()).unwrap();
        write_jpeg(&mut jpeg, &Metadata::default(), Some(b"a.heic"));
        let jpg = encode_jpeg(jpeg).unwrap();
        assert_eq!(
            jpeg_owner(&mut Cursor::new(jpg)).as_deref(),
            Some(&b"a.heic"[..])
        );

        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
            .encode(&[0u8; 64], 4, 4, image::ExtendedColorType::Rgba8)
            .unwrap();
        let webp = crate::webpmux::WebP::parse(webp.into())
            .unwrap()
            .encode(&Metadata::default(), Some(b"a.png"))
            .unwrap();
        assert_eq!(
            riff_owner(&mut Cursor::new(webp)).as_deref(),
            Some(&b"a.png"[..])
        );
    }

    #[test]
    fn foreign_file_pushes_variant_to_numbered_name() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.heic");
        fs::write(&source, b"x").unwrap();
        fs::write(dir.path().join("photo.jpg"), b"not ours").unwrap();

        let claims = Claims::default();
        let pick =
            |src: &Path| match pick_target(src, "photo", "jpg", &claims, OnUnmarked::NextName) {
                Target::Usable(p) => p,
                _ => panic!("expected a usable name"),
            };
        assert_eq!(pick(&source), dir.path().join("photo-1.jpg"));
        // A second source with the same stem in the same run gets the next slot.
        assert_eq!(
            pick(&dir.path().join("photo.heif")),
            dir.path().join("photo-2.jpg")
        );

        // WebP/AVIF stop at an unmarked file instead of numbering past it.
        fs::write(dir.path().join("photo.webp"), b"old variant").unwrap();
        assert!(matches!(
            pick_target(&source, "photo", "webp", &claims, OnUnmarked::Stop),
            Target::Unmarked(p) if p == dir.path().join("photo.webp")
        ));
    }

    #[test]
    fn write_atomic_copies_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a");
        fs::write(&source, b"x").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let target = dir.path().join("b");
        write_atomic(&target, b"data", &source, false).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"data");
        assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), old);
        assert!(is_fresh(&target, &source));
    }
}
