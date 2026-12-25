# Roadmap subass-rs

Status per 2026-12-25. Versi workspace tetap `0.1.0` (tag `v0.1.0`).

Legenda:

- `[x]` selesai dan sudah diverifikasi
- `[ ]` belum selesai atau sengaja ditunda

## Sudah selesai

### Rilis `v0.1.0` (Fase 0–3)

- [x] **Fase 0** — skeleton 3 crate, audit ABI `mpv`/`ffmpeg`, verifikasi layout `#[repr(C)]`, probe `dlopen`, dan vertical slice pertama.
- [x] **Fase 1** — parser ASS/SSA, streaming `ReadOrder`, `[Fonts]` UUencode, pemindai font OS + alias statis, layout UAX #9 + `harfrust`, raster dasar, pemutaran di `mpv` dan `ffmpeg`.
- [x] **Fase 2** — vektor & efek: drawing `\p1`, transformasi 3D, animasi `\t`/`\move`/`\fad`/`\fade`, `\clip`/`\iclip`, blur `\be`/`\blur`, karaoke, collision, border/shadow.
- [x] **Fase 3** — benchmark 1080p/4K, cache LRU berbatas (`OutlineCache`, `GlyphBitmapCache`, `BitmapCache`, `LayoutCache`), `detect_change`, baseline `--no-cache`, hardening, dan `fuzz_parse`.
- [x] **Rilis awal `v0.1.0`** — 19 fixture / 21 baris parity saat rilis.

### Pasca-`v0.1.0` (#4–#9)

- [x] **#4 Legacy & metadata** — `[V4 Styles]` beserta quirk `AlphaLevel`/alignment/`\a`, drawing `\p2..\p4`, karaoke `\ko`/`\kt`, `Collisions: Reverse` mengikuti libass 0.17.x, parsing + ABI `YCbCr Matrix`, builder direktori font Linux/macOS/Windows + scanner case-insensitive.
- [x] **#5 Perilaku C ABI** — `ass_set_style_overrides`, `ass_process_force_style`, selective style override (`ass_set_selective_style_override[_enabled]`, default bits `1 << 1`), `ass_read_styles`, `ass_step_sub`, `ass_track_set_feature`, ekstraksi embedded font, default font/family, dan lifecycle memory font.
- [x] **#6 Encoding & font** — decoding codepage eksplisit via `encoding_rs` (`parse_script_with_codepage`, `parse_styles_with_codepage`, argumen codepage C ABI), fixture Shift-JIS/Windows-1252, perluasan alias/fallback font.
- [x] **#7 Corpus parity** — 100 fixture / 139 baris parity dengan `scripts/gen_corpus.py`; parser/layout drawing diselaraskan dengan semantik libass 0.17.1.
- [x] **#8 Fuzzing** — target `fuzz_render` dan `fuzz_capi` di samping `fuzz_parse`; kampanye berbatas 180 s / 180 s / 60 s tanpa crash/OOM.
- [x] **#9 Profiling & optimasi** — profiling jalur cached, fusi konversi u8→f32 pada pass horizontal pertama box blur (bit-identical), benchmark cached + `--no-cache` BASE tercatat.

### GPU compositing & ekspor tekstur (lanjutan pasca-`v0.1.0`)

- [x] **Crate opsional `ass-gpu`** — komposisi layer `RenderedImage` dengan `wgpu` 31 ke `wgpu::TextureView`/`wgpu::Texture` (`Rgba8Unorm`/`Bgra8Unorm`), premultiplied alpha, atlas `R8Unorm` multi-page, cache halaman + instance buffer, validasi input. Tidak masuk dependency graph `ass-capi`/`libass.so.9`.
- [x] **Verifikasi GPU** — 5 unit test atlas + 5 integration test GPU (parity vs referensi CPU; max delta ≤ 2 byte, fixture `01_dialogue_latin.ass` max delta 1) + 1 doctest; lulus di Vulkan Tesla T4 (Colab) dan GL llvmpipe lokal.
- [x] **Baseline benchmark T4 release** — composite + wait (median): dialogue 1080p `0.157 ms` (referensi CPU `3.008 ms`), heavy 1080p `0.320 ms` (`10.182 ms`), dialogue 4K `0.354 ms` (`13.002 ms`), heavy 4K `0.860 ms` (`41.542 ms`). Referensi CPU adalah kompositor premultiplied naif, bukan total waktu render.

### Verifikasi yang sudah lulus

- [x] **Parity** — 139/139 baris lulus: dialogue min `SSIM_RGB 0.9738`, `bbox_delta_px <= 1`; typesetting min `SSIM_RGB 0.9573`, `bbox_delta_px <= 2`.
- [x] **Tests** — `ass-core` 40, `ass-capi` 6, `ass-gpu` 5 unit + 5 integration + 1 doctest, `abi_layout` 1; clippy `-D warnings` bersih.
- [x] **Benchmark cached** — target median + p95 lulus (1080p dialogue dynamic `0.560 ms`, heavy typesetting `3.181 ms`, static `0.001 ms`; 4K `1.705 ms`, `7.512 ms`).
- [x] **Pure Rust & supply chain** — tanpa `DT_NEEDED`/simbol FreeType, HarfBuzz, FriBidi, Fontconfig; `SONAME libass.so.9`; `dlopen_probe`, smoke test `mpv`/`ffmpeg`, `cargo audit`, dan `cargo deny check` lulus.
- [x] **Fuzz berbatas** — `fuzz_render` 5.095 eksekusi / 181 s, `fuzz_capi` 3.761 / 181 s, `fuzz_parse` 22.911 / 61 s; nol crash/OOM.

## Belum selesai / ditunda (v1.1+)

### Performa & arsitektur render

- [ ] GPU vector rasterizer dan efek berat di GPU (`vello` atau compute shader): fill/stroke/blur/shadow/clip/transform masih di CPU; `ass-gpu` saat ini hanya komposisi layer + ekspor tekstur.
- [ ] Custom CPU scanline rasterizer.
- [ ] Intrinsik SIMD manual (AVX2/NEON) dan/atau paralelisasi `rayon`.
- [ ] Desain 4-tier LRU dan composite-frame cache multi-frame (saat ini cache LRU berbatas per komponen + cache 1 frame untuk `detect_change == 0`).
- [ ] Boolean path-union stroker untuk `\bord` (saat ini coverage `max` + `saturating_sub`; fixture Q2 semi-transparan sudah `SSIM_RGB 0.9914`, bbox delta `0`).
- [ ] Konversi/ekspor warna YCbCr di renderer/konsumen (metadata matrix sudah lengkap; output tetap RGB seperti libass).

### Fitur & kompatibilitas

- [ ] Paritas piksel identik faux bold / faux italic terhadap FreeType.
- [ ] Auto-deteksi encoding non-UTF-8 tanpa argumen `codepage` eksplisit (saat ini fallback lossy ke UTF-8/`U+FFFD`).
- [ ] Dukungan Graphite, WebAssembly shaper, dan font warna `COLR`/bitmap emoji.
- [ ] Arabic fallback lookup synthesis untuk font tanpa tabel OpenType `GSUB` (batasan hulu `harfrust`).
- [ ] Validasi end-to-end di mesin fisik macOS/Windows (logika path/scanner sudah diuji unit lintas platform di CI Linux).
- [ ] Perluasan C ABI di luar subset simbol `mpv`/`ffmpeg` yang diaudit, bila dibutuhkan konsumen lain.
- [ ] Publikasi ke crates.io setelah nama publik final (`publish = false`).

### Tooling & jaminan rilis lanjutan

- [ ] HTML heatmap interaktif untuk laporan diff (saat ini `report.json` + PNG `ref|rust|diff` untuk fixture gagal).
- [ ] Kampanye fuzzing jangka panjang/10 juta iterasi atau fuzzing berkelanjutan (kampanye berbatas sudah selesai).
