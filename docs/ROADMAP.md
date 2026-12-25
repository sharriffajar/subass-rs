# Roadmap subrs

Status per 2026-12-25. Versi workspace `0.2.0` (tag `v0.2.0`).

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
- [x] **#9 Profiling & optimasi awal** — profiling jalur cached, fusi konversi u8→f32 pada pass horizontal pertama box blur (bit-identical), benchmark cached + `--no-cache` BASE tercatat.

### GPU (`subrs-gpu`, opsional, tidak masuk `libass.so.9`)

- [x] **Milestone 1 kompositing & ekspor tekstur** — `wgpu` 31 ke `wgpu::TextureView`/`wgpu::Texture` (`Rgba8Unorm`/`Bgra8Unorm`), premultiplied alpha, atlas `R8Unorm` multi-page, cache halaman + instance buffer. Baseline T4 release (composite + wait, median): dialogue 1080p `0.157 ms` (CPU naif `3.008 ms`), heavy 1080p `0.320 ms` (`10.182 ms`), dialogue 4K `0.354 ms` (`13.002 ms`), heavy 4K `0.860 ms` (`41.542 ms`).
- [x] **Milestone 2 pipeline efek GPU** — `GpuLayer::{Image,Effect}` melalui `Renderer::render_gpu_frame`, blur `\be`/`\blur`, shadow shift, cutout outline, clip, dan opacity di `blur.wgsl`/`finalize.wgsl` (`Rgba16Float` ping-pong).
- [x] **Milestone 3 line box, karaoke sweep, & resource pooling** — `BorderStyle = 3` line boxes dan split karaoke `\kf`/`\K` (`GpuSweep`, LTR/RTL) didefer ke GPU; pooling slot resource lintas frame/ukuran di `EffectEngine`.
- [x] **Milestone 4 defer finalize cutout/clip/opacity ke GPU** — outline/shadow/fill tanpa blur dengan cutout/clip/opacity diterbitkan sebagai `GpuLayer::Effect`, `Arc<Vec<u8>>` sharing, dedup upload `aux` per frame.
- [x] **Milestone 5 & 5b vector fill + anisotropic stroke rasterizer (zero new deps)** — `VectorFillRasterizer` (`vector.rs`, `vector_fill.wgsl` 8×8 = 64 sample/px non-zero winding, `vector_stroke.wgsl` 4×4 = 16 sample/px bitmask + early-exit + jarak elips ter-skala `<= 1.0`), 2D 16×16 tile binning untuk stroke, dedup vector source per frame (`source_gen`), dan `Renderer::render_gpu_frame_vector`.
- [x] **Milestone 6 & 6b cutout, rect/vector clip di GPU, & 16×8 tile-binned fill** — `cutout_segments` (`@binding(3) cutout_tex`), analytic `GpuRectClip`, vector `\clip`/`\iclip` (`@binding(4) clip_tex`), serta 2D 16×8 tile binning dengan `base_winding` prefix-sum O(1) di `vector_fill.wgsl`. Terverifikasi di **Vulkan Tesla T4** (`driver 580.82.7.0`, `ASS_GPU_REQUIRE_DEVICE=1`): **10/10 baris `vector_bench` mengalahkan M4 dan CPU:**
  - Uncached (CPU / M4 / `vec` prep CPU): `blur_1080p` `9.11 / 5.10 / 3.36 (1.46) ms`, `shadow_1080p` `14.99 / 8.52 / 6.56 (4.52) ms`, `heavy_1080p` `17.77 / 5.33 / 3.36 (1.20) ms`, `layered_1080p` `26.17 / 10.75 / 6.62 (2.22) ms`, `heavy_4k` `59.23 / 8.62 / 6.51 (1.63) ms` (**9.1× CPU**).
  - Cached (CPU / M4 / `vec` prep CPU): `blur_1080p` `7.13 / 6.96 / 3.79 (1.68) ms`, `shadow_1080p` `11.29 / 0.91 / 0.89 (0.26) ms`, `heavy_1080p` `17.16 / 3.63 / 2.07 (0.51) ms`, `layered_1080p` `22.07 / 11.58 / 5.73 (2.34) ms`, `heavy_4k` `63.26 / 7.45 / 5.84 (0.95) ms` (**10.8× CPU**).

### Optimasi CPU & Cache (pasca-GPU M6b)

- [x] **Custom CPU analytic scanline rasterizer** (`crates/subrs-core/src/raster/scanline.rs`) — prefix-sum trapezoid area ala `ftgrays` (`#![forbid(unsafe_code)]`, zero new deps), fused zero-on-read + dirty span `[row_min, row_max]`, menggantikan `tiny-skia::Mask::fill_path` di `raster/mod.rs` dan `raster/gpu.rs`, ditambah zero-row skip Q8 box blur & branchless fixed-point opacity. Cached `typesetting` 1080p `2.800 → 2.015 ms` (-28%, p95 -40%), `typeset_4k` `6.247 → 5.609 ms` (-10%, p95 -29%); uncached `dialogue` 1080p `3.233 → 1.954 ms` (-40%), `dialogue_dynamic` `8.399 → 4.940 ms` (-41%), `dialogue_4k` `5.594 → 3.792 ms` (-32%).
- [x] **4-tier LRU & multi-frame `CompositeCache`** — `CompositeCache` (`glyph_limit / 8` = 4 MiB default, max 8 entri) sebagai tier ke-4 di `RenderCaches` untuk scrubbing/looping bolak-balik sambil menjaga `ChangeKind::Content` saat pindah frame dan `ChangeKind::Unchanged` pada frame berurutan identik.

### Verifikasi terakhir yang sudah lulus

- [x] **Parity vs `libass.so.9`** — **139/139 lulus**: `dialogue` 44/44 (min `SSIM_RGB 0.9746`, `bbox_delta_px <= 1`), `typesetting` 95/95 (min `SSIM_RGB 0.9574`, `bbox_delta_px <= 2`).
- [x] **Tests** — `subrs-core` 44/44, `subrs-capi` 6/6, `subrs-gpu` 6 unit + 14 `gpu_composite` + 6 `gpu_vector_fill` + 1 doctest; `clippy -D warnings` bersih untuk workspace dan `subrs-diff-test`. *(Pasca-scanline CPU, `gpu_vector_fill` diverifikasi lokal di `Gl llvmpipe`.)*
- [x] **Benchmark CPU cached** — single-thread release, semua target lulus: `dialogue`/`static`/`dialogue_4k` `0.000 ms`, `dialogue_dynamic` 1080p `0.232 ms` (≤ 2 ms), `dialogue_dynamic_4k` `0.560 ms` (≤ 4 ms), `typesetting` 1080p `2.030 ms` (≤ 10 ms), `typeset_4k` `5.735 ms` (≤ 40 ms).
- [x] **Pure Rust & supply chain** — tanpa `DT_NEEDED`/simbol FreeType, HarfBuzz, FriBidi, Fontconfig; `SONAME libass.so.9`; `dlopen_probe`, smoke test `mpv`/`ffmpeg`, `cargo audit`, `cargo deny check`, dan `abi_layout` lulus.
- [x] **Fuzz berbatas** — `fuzz_render` 5.095 eksekusi / 181 s, `fuzz_capi` 3.761 / 181 s, `fuzz_parse` 22.911 / 61 s; nol crash/OOM.

## Prioritas dekat (kandidat `v0.2.0`)

- [x] **Release gate & rilis `v0.2.0`** — `abi_layout`, `SONAME libass.so.9`, simbol/link bebas C font/shaping & `wgpu`, `cargo audit`, `cargo deny check`, smoke test `mpv`/`ffmpeg`, `subrs-core` 47/47, `subrs-capi` 6/6, `subrs-gpu` 6 unit + 14 `gpu_composite` + 6 `gpu_vector_fill` + 1 doctest, parity **139/139** (`dialogue` min `0.9746`, `typesetting` `0.9574`). *(Catatan: pasca-scanline CPU & fix `aux_gen`, `gpu_vector_fill` diverifikasi lokal di `Gl llvmpipe`.)*
- [x] **Auto-deteksi encoding non-UTF-8** tanpa argumen `codepage` eksplisit (`SHIFT_JIS`, `EUC_KR`, `GBK`, `BIG5`, `WINDOWS_1252` via `encoding_rs`, UTF-8/ASCII tetap zero-copy fast path; terverifikasi unit test `auto_detects_non_utf8_without_codepage`).
- [x] **HTML heatmap interaktif** untuk `subrs-diff-test` (`target/diff/report.html` self-contained dari `crates/subrs-diff-test/src/html.rs`: KPI cards, filter kategori/status, pencarian, sorting, grid heatmap SSIM, dan preview modal diff PNG).

## Ditunda / opsional (`v1.1+`)

### Performa & arsitektur render

- [ ] **Cakupan GPU tersisa** — pindahkan pure unblurred fills (`GpuLayer::Image`), `BorderStyle = 3` masks, dan cached glyph masks ke jalur GPU jika memang diperlukan (efek, vector fill, anisotropic stroke, cutout, rect/vector clip uncached sudah di GPU).
- [ ] **Intrinsik SIMD manual (AVX2/NEON) dan/atau paralelisasi `rayon`** — belum mendesak karena CPU sudah jauh di bawah target frame.
- [ ] **Boolean path-union stroker untuk `\bord`** — opsional (fixture semi-transparan Q2 sudah `SSIM_RGB 0.9914`, bbox delta `0`).
- [ ] **Konversi/ekspor warna YCbCr** di renderer/konsumen (metadata `YCbCr Matrix` sudah lengkap; output tetap RGB seperti `libass`).

### Fitur & kompatibilitas

- [ ] **Paritas piksel identik faux bold / faux italic** terhadap FreeType.
- [ ] **Graphite, WebAssembly shaper, dan font warna `COLR`/bitmap emoji**.
- [ ] **Arabic fallback lookup synthesis** untuk font tanpa tabel OpenType `GSUB` (batasan hulu `harfrust`).
- [ ] **Validasi end-to-end di mesin fisik macOS/Windows** (logika path & scanner sudah diuji unit di CI Linux).
- [ ] **Perluasan C ABI** di luar subset simbol `mpv`/`ffmpeg` yang diaudit, bila dibutuhkan konsumen lain.
- [ ] **Publikasi ke crates.io** setelah nama publik final (`publish = false`).

### Jaminan rilis lanjutan

- [ ] **Kampanye fuzzing jangka panjang** (10 juta iterasi / continuous fuzzing).
