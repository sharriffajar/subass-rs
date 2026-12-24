# Changelog

All notable changes to this project are documented in this file.

## [Unreleased]

Post-`0.1.0` (#4) feature and corpus expansion. The workspace version remains `0.1.0`.

### Fixed

- Legacy `[V4 Styles]` parsing now matches libass/VSFilter behavior: `BackColour`
  is used for both outline and shadow (`TertiaryColour` ignored), `AlphaLevel`
  sets front alpha while `BackColour` alpha is forced to `0x80`, and legacy style
  alignment quirks (`4 -> middle-right`, `8 -> bottom-right`) are applied.
- Legacy `\a` override alignment now matches libass quirks (`\a4`/`\a8` act as
  `\a5`; out-of-range values are ignored instead of forcing alignment 2).

### Added

- Complete `YCbCr Matrix` metadata parsing and `ASS_Track.YCbCrMatrix` ABI mapping
  (`Default`, `Unknown`, `None`, TV/PC 601/709, SMPTE 240M, FCC), with parser and
  C API round-trip tests.
- Cross-platform system font directory builder with unit tests for Linux, macOS,
  and Windows paths (`%WINDIR%\Fonts` fallback included), plus a scanner test for
  mixed-case font extensions and names.
- Parity fixtures `20_v4_styles_legacy.ass`, `21_v11_semi_border_alpha.ass`, and
  `22_v11_legacy_a_alignment.ass`; fixture `17_v11_p2_ko_kt.ass` now also covers
  `\p3` drawing mode and a second karaoke timestamp. Corpus is now 22 fixtures /
  25 parity rows.
- Q2 semi-transparent border evaluation: fixture `21` measures `SSIM_RGB 0.9914`
  and `bbox_delta_px 0`, so the coverage compositing path is kept and a
  boolean-union stroker is deferred.

### Verification

- Parity: 25/25 rows pass; dialogue `SSIM_RGB >= 0.9833`, `bbox_delta_px <= 2`;
  typesetting `SSIM_RGB >= 0.9795`, `bbox_delta_px <= 1`.
- Tests: `ass-core` 35 tests, `ass-capi` 3 tests, `abi_layout` 1 test; clippy
  `-D warnings` clean; `cargo audit` and `cargo deny check` pass.
- Cached benchmarks pass median and p95 targets at 1080p/4K; `--no-cache` remains
  labelled `BASE`.
- Long fuzz run: 2,118,284 executions in 181 s, zero crashes/OOM; `dlopen_probe`,
  `mpv`, and `ffmpeg` smoke tests pass with `libass.so.9`.

## [0.1.0] - 2026-12-24

Initial release of `subass-rs`: a pure-Rust ASS/SSA subtitle renderer exposing a drop-in
`libass.so.9` ABI subset for `mpv` and FFmpeg.

### Added

- Pure-Rust `ass-core` engine (`#![forbid(unsafe_code)]`) with:
  - ASS/SSA parser, streaming `ReadOrder` handling, embedded `[Fonts]`/UUencoded fonts, and
    bounded input/allocation limits.
  - OS font scanning with static Linux font aliases, per-character fallback, and lazy `cmap`
    support without FreeType, HarfBuzz, FriBidi, or Fontconfig.
  - Layout engine with `\pos`/`\an`/`\org`, `\move`, `\t`, `\fad`/`\fade`, `\fs`/`\fscx`/`\fscy`,
    spacing, borders/shadows, `\clip`/`\iclip`, `\p1` vector drawings, 3D transforms,
    `WrapStyle 0..3`, UAX #9 BiDi, Arabic OpenType shaping, karaoke `\k`/`\kf`/`\ko`/`\kt`,
    and `Collisions: Normal`.
  - CPU rasterizer with anisotropic outlines, `BorderStyle = 3`, `\be`/`\blur` blur, dual-layer
    karaoke sweeps, shadow compositing, and screen cropping.
- `ass-capi` C ABI crate exporting the audited `mpv`/`ffmpeg` symbol subset, including
  `ass_set_cache_limits`, `ass_set_aspect_ratio`, `ass_fonts_update`, streaming subtitle
  chunks, and `ASS_Image` linked-list rendering.
- Targeted caches: `OutlineCache`, per-glyph `GlyphBitmapCache`, event layer `BitmapCache`,
  shaped/wrapped geometry `LayoutCache`, and pre-layout `detect_change` digest.
- `ass-diff-test` parity and benchmark harness:
  - 19 deterministic fixtures (21 parity rows) compared against reference `libass` with
    `SSIM_RGB` and `bbox_delta_px`.
  - Single-thread 1080p/4K benchmarks enforcing median and p95 latency targets, plus
    labelled `--no-cache` uncached baselines.
- CI workflow covering pure-Rust build/tests/clippy, zero C font/shaping link checks, ABI
  layout tests, `dlopen` probe, parity verification, and smoke coverage.

### Verification for 0.1.0

- Parity: 21/21 rows pass; dialogue `SSIM_RGB >= 0.9833`, `bbox_delta_px <= 2`; typesetting
  `SSIM_RGB >= 0.9795`, `bbox_delta_px <= 1`.
- Benchmarks (cached, release): dynamic dialogue 1080p median `0.545 ms` / p95 `1.106 ms`,
  dynamic dialogue 4K median `1.536 ms` / p95 `2.482 ms`, heavy typesetting 1080p median
  `3.164 ms` / p95 `3.766 ms`, heavy typesetting 4K median `9.754 ms` / p95 `12.340 ms`,
  static `0.001 ms`.
- `cargo test --workspace --exclude ass-diff-test` (32 + 2 tests), clippy `-D warnings`,
  `cargo test -p ass-diff-test --test abi_layout`, `cargo audit`, `cargo deny check`,
  `dlopen` probe, and `mpv`/`ffmpeg` `LD_PRELOAD` smoke tests pass.
- Binary links only OS runtime libraries (`libc`, `libm`, `libgcc_s`, `ld-linux`) and declares
  `SONAME libass.so.9`.

### Known limitations

- This is the v0.1.0 renderer scope; crates remain `publish = false` until the public crate
  name is finalized.
- Legacy `[V4 Styles]`, non-Linux font directory aliases, Arabic fallback shaping without
  OpenType `GSUB`, YCbCr matrix color conversion, and some v1.1+ syntax remain out of scope
  for this release. See the design document for the full non-goals list.
