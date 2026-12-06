# crunchit

[![CI](https://github.com/artisenalcode/crunchit/actions/workflows/ci.yml/badge.svg)](https://github.com/artisenalcode/crunchit/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Crunch every image. One binary.**

The web-image pipeline in a single static Rust binary: optimize PNG, JPEG, GIF, SVG and WebP in place, spawn WebP/AVIF variants up to 97% smaller, ingest iPhone HEIC — ImageOptim for your terminal, with no external tools required (`jpegoptim`, `gifsicle`, `cwebp`, etc).

It natively optimizes the following formats completely in-process:
- **PNG**: Lossless optimization powered by `oxipng`
- **JPEG**: Pseudo-lossless (Quality 100) or lossy (Quality 85) optimization powered by the `image` crate
- **GIF**: Lossless palette and frame compression via the `gif` crate
- **SVG**: Vector graphics minification via the `oxvg` family
- **WebP**: Lossless re-encode via the `image` crate

**Metadata is preserved, not stripped.** ICC color profiles and EXIF (orientation,
GPS, capture time, camera info) survive optimization on PNG, JPEG, and WebP — the
same guarantee ImageOptim gives you, so optimizing never silently shifts colors
(missing ICC) or loses provenance (missing EXIF).

It can also **generate next-gen web variants** alongside your originals — see
[`--convert`](#generating-next-gen-variants) below.

## Installation

Homebrew (macOS Intel/Apple Silicon, Linux x86_64):

```bash
brew install artisenalcode/tap/crunchit
```

Or the one-liner (Linux x86_64, macOS Intel/Apple Silicon — installs the latest
[release binary](https://github.com/artisenalcode/crunchit/releases) to `~/.local/bin`):

```bash
curl -fsSL https://raw.githubusercontent.com/artisenalcode/crunchit/main/install.sh | sh
```

Set `CRUNCHIT_INSTALL_DIR` to choose a different directory.

Or compile from source and install to your local path:

```bash
git clone https://github.com/artisenalcode/crunchit
cd crunchit
cargo build --release
mkdir -p ~/.local/bin
cp target/release/crunchit ~/.local/bin/
```

Make sure `~/.local/bin` is in your `PATH` by adding it to your `~/.bashrc`, `~/.zshrc`, or `~/.profile`:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

## Usage

Run `crunchit` on any directory to recursively scan and optimize all supported images (`.png`, `.jpg`, `.jpeg`, `.gif`, `.svg`, `.webp`):

```bash
# Optimize all images in the current directory and subdirectories losslessly
crunchit .

# Or point it to a specific directory
crunchit ~/Pictures/ToOptimize
```

### Options

```bash
Usage: crunchit [OPTIONS] [PATH]

Arguments:
  [PATH]  Directory to scan for images [default: .]

Options:
  -t, --threads <THREADS>            Number of threads to use (default: number of logical cores)
      --lossy                        Run in lossy mode (default is lossless)
      --convert <CONVERT>            Generate next-gen variants next to originals (comma-separated:
                                     webp, avif)
      --webp-quality <WEBP_QUALITY>  Quality for generated WebP variants (0-100) [default: 80]
      --avif-quality <AVIF_QUALITY>  Quality for generated AVIF variants (0-100). Encoding is
                                     CPU-heavy [default: 60]
      --avif-speed <AVIF_SPEED>      Speed preset for the pure-Rust AVIF encoder: 1 (slowest,
                                     smallest) to 10 (fastest) [default: 6]
      --strip-metadata               Remove EXIF, XMP, IPTC and comments (capture time, GPS, camera,
                                     edit history). The colour profile always stays. By default all
                                     metadata is kept
  -h, --help                         Print help
  -V, --version                      Print version
```

### Examples

**Maximum performance**: Utilize 16 threads specifically:
```bash
crunchit -t 16 ./my_images
```

**Lossy Mode**: If you want to compress aggressively and are okay with dropping JPEG quality slightly (to 85):
```bash
crunchit --lossy ./web_assets
```

## Generating next-gen variants

By default crunchit only optimizes in place and never creates files. Opt in with
`--convert` to spawn modern-format siblings next to each original:

```bash
# photo.jpg → photo.webp, anim.gif → anim.webp (animated)
crunchit --convert webp ./web_assets

# Tune variant quality (default 80)
crunchit --convert webp --webp-quality 70 ./web_assets
```

Conversion rules:
- **PNG / JPEG → WebP** (lossy, quality `--webp-quality`, alpha preserved)
- **PNG / JPEG → AVIF** (`--convert avif`, quality `--avif-quality`, default 60)
- **Animated GIF → animated WebP** — typically a dramatic size reduction

AVIF encoding is tiered: the default build uses the pure-Rust `ravif` encoder
(portable, zero dependencies, ~13s for a 3MB PNG), while builds with `--features heic`
automatically use the system's libaom via libheif when available — **~20x faster
(~0.6s for the same image)** — falling back to `ravif` if no AV1 plugin is installed.
Either way it pays for itself: the same screenshot that WebP takes to 125K, AVIF
takes to **~64–75K (97% smaller)**.

Re-runs are idempotent: a variant is only regenerated when its source is newer.
Variants take their source's modification time, so this check survives copies and syncs.

### Naming and never overwriting your files

Every file crunchit generates carries a small owner marker naming its source (a JPEG
comment segment, a WebP chunk, an AVIF `free` box — all ignored by viewers). The
marker is how later runs recognise their own variants, so nothing is duplicated and
files crunchit did not make are never overwritten:

- **HEIC → JPEG**: if `photo.jpg` exists without the marker, it is yours, and the JPEG
  goes to the next free name: `photo-1.jpg`, `photo-2.jpg`, … up to `-9`.
- **WebP / AVIF**: an unmarked `photo.webp` may be a variant from a crunchit version
  before markers. If it is newer than its source it counts as up to date; if older,
  crunchit leaves it alone and prints a warning — delete it to regenerate.
- Two sources with one stem (`photo.png`, `photo.jpg`) get `photo.webp` and
  `photo-1.webp`, and keep those names on later runs.

Files crunchit generated are never used as conversion sources themselves.

## Metadata

All metadata is kept by default, through in-place optimization and every conversion:

| | In place | → JPEG | → WebP | → AVIF |
|---|---|---|---|---|
| EXIF (capture time, GPS, camera) | ✓ | ✓ | ✓ | ✓ |
| ICC colour profile | ✓ | ✓ | ✓ | ✓ with `heic` build; otherwise pixels converted to sRGB |
| XMP (ratings, captions, edits) | ✓ | ✓ | ✓ | ✓ with `heic` build |
| IPTC, comments, PNG text chunks | ✓ | – | – | – |
| File modification time | ✓ | ✓ | ✓ | ✓ |

Converted variants have their pixels rotated upright and the EXIF Orientation reset to
match, so viewers never rotate them twice (AVIF viewers ignore EXIF orientation).

`--strip-metadata` removes EXIF, XMP, IPTC, comments and PNG text chunks. The colour
profile always stays, because removing it changes how the colours look, and a
non-default EXIF Orientation survives as a one-tag block so images keep displaying the
right way up. SVG `<metadata>` and `<desc>` are kept unless `--strip-metadata` is set.

Known gaps: GIF files carrying XMP or an ICC profile are left unoptimized rather than
losing it (the GIF encoder cannot write them back), and EXIF or XMP larger than one
JPEG segment (64 KB) is dropped from JPEG output with a warning.

### HEIC input (optional feature)

Built with `--features heic` (requires system `libheif` ≥ 1.17 at build and run time),
crunchit also accepts iPhone photos as **input**: `photo.heic` (or `.heif`) → `photo.jpg`,
plus `photo.webp` / `photo.avif` with `--convert webp,avif`, all from the same decoded
pixels. The Display P3 profile, EXIF (capture time, GPS, camera) and XMP are carried
over, and the HEIF rotation is applied. HEIC originals are never modified or deleted. This feature is off by default and
not included in prebuilt binaries — build from source to enable it:

```bash
cargo install crunchit --features heic
```

## Benchmarks

Lossless mode on a mixed PNG corpus — screenshots (`ss_*`, the common web-asset case)
and AI-generated photographic PNGs (already tightly compressed, a worst case for
lossless optimization):

| File | Before | After | Saved |
|---|---|---|---|
| ss_cat.png | 3.1M | 2.4M | 21.9% |
| ss_dog.png | 3.0M | 2.4M | 21.9% |
| russian_blue_cat.png | 2.1M | 2.0M | 6.5% |
| scottish_terrier.png | 2.1M | 2.0M | 7.5% |
| **Total** | 11M | 8.6M | **15.8%** |

Next-gen variant generation (`--convert webp`, default quality 80) on the same corpus:

| Source | Optimized | WebP variant | Smaller by |
|---|---|---|---|
| ss_cat.png | 2.4M | 125K | 94.8% |
| ss_dog.png | 2.4M | 126K | 94.7% |
| russian_blue_cat.png | 2.0M | 104K | 94.7% |
| scottish_terrier.png | 2.0M | 105K | 94.6% |

Reproduce with `bash bench/run.sh` after placing sample images in `bench/images/`
(the corpus itself is not committed).

## Development

```bash
cargo test            # smoke tests: every format optimizes and stays decodable
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The optional `asm` feature (`cargo build --release --features asm`) uses hand-written
SIMD in the AVIF encoder for ~15% less CPU; it requires the `nasm` assembler at build
time. Prebuilt release binaries ship with it enabled; the default build needs no
assembler and compiles anywhere.

Tagging `v*` builds and attaches release binaries (Linux x86_64, macOS arm64/x86_64) via GitHub Actions.

## License

[MIT](LICENSE)