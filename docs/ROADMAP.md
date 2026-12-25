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

### GPU compositing, ekspor tekstur, & pipeline efek (lanjutan pasca-`v0.1.0`)

- [x] **Crate opsional `ass-gpu`** — komposisi layer `RenderedImage` dengan `wgpu` 31 ke `wgpu::TextureView`/`wgpu::Texture` (`Rgba8Unorm`/`Bgra8Unorm`), premultiplied alpha, atlas `R8Unorm` multi-page, cache halaman + instance buffer, validasi input. Tidak masuk dependency graph `ass-capi`/`libass.so.9`.
- [x] **Milestone 2 pipeline efek GPU** — `ass-core` menerbitkan `GpuLayer::{Image,Effect}` dengan mask mentah CPU + metadata `GpuEffectLayer` (blur `\be`/`\blur`, offset shadow, cutout outline, clip, opacity) melalui `Renderer::render_gpu_frame`, memakai `collect_event_geometry` bersama serta jalur cached glyph agar anti-aliasing tetap setara CPU. `ass-gpu` menjalankan pass `\be` binomial, Gaussian/box blur, shadow shift, cutout, clip, dan opacity di `blur.wgsl`/`finalize.wgsl` (intermediate `Rgba16Float` ping-pong), lalu kompositing premultiplied. Line box (`BorderStyle = 3`) dan karaoke sweep sebagian dengan blur masih difinalisasi di CPU.
- [x] **Milestone 3 line box, karaoke sweep, & resource pooling** — `BorderStyle = 3` line boxes (box + shadow) diterbitkan sebagai `GpuEffectLayer` mask persegi mentah dengan blur/shadow offset/clip/opacity didefer ke GPU; split karaoke sebagian (`\kf`/`\K`) dipindah ke `finalize.wgsl` lewat metadata `GpuSweep` setelah blur (LTR/RTL, primary/secondary, jalur cached maupun umum). `EffectEngine` memakai slot resource per efek yang dipakai ulang lintas frame/ukuran: tekstur source/aux/ping-pong/final, uniform buffer growable, bind group blur/finalize/composite, serta scratch buffer upload; bind group diinvalidasi hanya saat ukuran/jumlah operasi/aux/backing buffer berubah.
- [x] **Milestone 4 defer finalize cutout/clip/opacity ke GPU** — di dalam event yang memakai pipeline efek GPU, outline tanpa blur (dengan cutout/clip/opacity), shadow tanpa blur dengan clip/opacity, serta character fill dengan clip/opacity sekarang diterbitkan sebagai `GpuLayer::Effect` alih-alih difinalisasi di CPU sebagai `GpuLayer::Image`. Rasio `img/eff` di `effect_bench`: `shadow_1080p` `7/3 → 5/5`, `heavy_1080p` `3/6 → 2/7`, `layered_1080p` `4/8 → 2/10`, `heavy_4k` `3/6 → 2/7`; semua `max_delta <= 2`. Yang tersisa di `GpuLayer::Image` hanyalah fill polos tanpa blur/cutout/clip/opacity/sweep (langsung ke atlas `R8Unorm`).
- [x] **Verifikasi GPU** — 6 unit test + 14 integration test GPU (parity kompositing; 7 fixture efek; 4 timestamp fixture line box `03`/`59`/`98` + line box sintetis blur/be/shadow offset/clip; 7 timestamp karaoke `16`/`100`/`14`/`55`/`79` cached+uncached dengan sweep effect; test sintetis `\be`/Gaussian/box/shadow offset/cutout/clip/opacity/sweep; pooling lintas ukuran/ops/aux dan dua frame terantre; validasi buffer) + 1 doctest; max delta ≤ 2 byte; lulus di Vulkan Tesla T4 (Colab) dan GL llvmpipe lokal.
- [x] **Baseline benchmark T4 release** — composite + wait (median): dialogue 1080p `0.157 ms` (referensi CPU `3.008 ms`), heavy 1080p `0.320 ms` (`10.182 ms`), dialogue 4K `0.354 ms` (`13.002 ms`), heavy 4K `0.860 ms` (`41.542 ms`). Referensi CPU adalah kompositor premultiplied naif, bukan total waktu render.
- [x] **Benchmark efek milestone 2 T4 release (`effect_bench`)** — uncached end-to-end (CPU frame + kompositor premultiplied naif vs GPU `render_gpu_frame` + pipeline efek + kompositing + wait, median): blur 1080p `9.43 → 5.60 ms`, shadow 1080p `14.02 → 8.46 ms`, heavy 1080p `16.55 → 5.48 ms`, layered 1080p `26.30 → 11.42 ms`, heavy 4K `57.63 → 9.35 ms`; max delta paritas ≤ 2 byte.
- [x] **Benchmark efek milestone 3 T4 release (`effect_bench`)** — uncached end-to-end median: blur 1080p `9.19 → 5.04 ms`, shadow 1080p `13.00 → 8.33 ms`, heavy 1080p `16.70 → 4.90 ms`, layered 1080p `24.71 → 10.71 ms`, heavy 4K `57.83 → 8.88 ms`; composite-only GPU median `0.880 / 0.435 / 1.047 / 1.588 / 2.639 ms`; max delta ≤ 2 byte. GPU total membaik dibanding milestone 2 (`5.60→5.04`, `8.46→8.33`, `5.48→4.90`, `11.42→10.71`, `9.35→8.88 ms`).
- [x] **Benchmark efek milestone 4 T4 release (`effect_bench`, Vulkan Tesla T4, driver `580.82.7.0`)** — setelah optimasi `Arc<Vec<u8>>` pada `GpuEffectLayer`, deduplikasi upload `aux` (`cutout`/`clip`) per frame via `Arc::as_ptr`, `write_r8_into` zero-copy saat stride selaras, `write_aux_into` bebas percabangan per piksel (`as_chunks_mut`), dan grow-only staging buffer. Uncached end-to-end median (CPU → GPU): blur 1080p `8.75 → 5.08 ms`, shadow 1080p `13.20 → 8.13 ms`, heavy 1080p `16.18 → 5.06 ms`, layered 1080p `24.02 → 10.66 ms`, heavy 4K `55.67 → 9.61 ms`; composite-only GPU median `0.788 / 0.586 / 0.996 / 1.588 / 2.532 ms`; max delta ≤ 2 byte. *(Composite-only lebih cepat dari M3 di 4 dari 5 kasus; total `shadow_1080p` dan `layered_1080p` juga melampaui M3.)*
- [x] **Milestone 5 GPU vector fill & anisotropic stroke rasterizer (`ass-gpu`, zero new deps)** — `ass-core` menyediakan `GpuVectorFill`, `flatten_bezpath_to_segments`, `flatten_bezpath_to_stroke_segments`, `GpuEffectLayer::{source_segments, source_stroke}`, dan `Renderer::render_gpu_frame_vector`. `ass-gpu` menambahkan `VectorFillRasterizer` (`vector.rs`, `vector_fill.wgsl` 8×8 = 64 sample/px non-zero winding, `vector_stroke.wgsl` 4×4 = 16 sample/px bitmask dengan early-exit dan jarak elips ter-skala `<= 1.0` setara `stroke_path_anisotropic`), row-binning 8 px (diperluas `±ry` untuk stroke), data texture `Rgba32Float` (`filterable: false`), serta slot upload per-efek. Terintegrasi penuh ke `EffectEngine` untuk character fill, karaoke sweep, outline, dan shadow uncached. Terverifikasi di **Vulkan Tesla T4** (`driver 580.82.7.0`, `ASS_GPU_REQUIRE_DEVICE=1`): 6/6 `gpu_vector_fill` (`anisotropic_stroke` `mean_abs=0.0000, max_abs=0`) + 14/14 `gpu_composite` + 6/6 unit + 1 doctest lulus.
- [x] **Benchmark `vector_bench` T4 release (Vulkan Tesla T4, `driver 580.82.7.0`, 2D 16×16 tile binning + dedup vector source)** — uncached end-to-end median (CPU / M4 / `vec` dengan prep CPU): `blur_1080p` `8.36 / 4.86 (4.12) / 3.57 (2.36) ms` (-27% vs M4), `shadow_1080p` `13.22 / 8.15 (7.54) / 6.79 (5.03) ms` (-17% vs M4), `heavy_1080p` `15.11 / 4.96 (3.85) / 3.44 (1.88) ms` (-31% vs M4), `layered_1080p` `24.25 / 11.56 (10.16) / 6.78 (3.77) ms` (-41% vs M4, 3.6× CPU), `heavy_4k` `52.22 / 9.02 (6.48) / 7.16 (3.09) ms` (-21% vs M4, 7.3× CPU). **Semua 5/5 kasus mengalahkan M4 maupun CPU.**
- [x] **Milestone 6 GPU `cutout_segments`, analytic `GpuRectClip`, & cached `vector_bench`** — menghapus rasterisasi/upload CPU `fill_all_mask` (pindah ke `cutout_tex` yang dideduplikasi per frame via `cutout_gen`) serta mask `\clip`/`\iclip` persegi (analitik langsung di `finalize.wgsl`).
- [x] **Milestone 6b GPU vector `\clip`/`\iclip` & 16×8 2D tile-binned `vector_fill.wgsl`** — menambah `GpuEffectLayer::{clip_segments, clip_inverse}` + `@binding(4) clip_tex` (dedup `clip_gen`, slot `slot_index * 3 + {0,1,2}`), serta 2D tile binning 16×8 dengan `base_winding` prefix-sum O(1) eksak pada `vector_fill.wgsl`. Terverifikasi di **Vulkan Tesla T4** (`driver 580.82.7.0`): 6/6 unit + 14/14 `gpu_composite` + 6/6 `gpu_vector_fill` (termasuk `vector_clip_diamond` `mean_abs=0.0109`, `vector_iclip_diamond` `mean_abs=0.0133`) + 1 doctest lulus. **10/10 baris `vector_bench` mengalahkan M4 dan CPU:**
  - Uncached (CPU / M4 / `vec` prep CPU): `blur_1080p` `9.11 / 5.10 / 3.36 (1.46) ms`, `shadow_1080p` `14.99 / 8.52 / 6.56 (4.52) ms`, `heavy_1080p` `17.77 / 5.33 / 3.36 (1.20) ms`, `layered_1080p` `26.17 / 10.75 / 6.62 (2.22) ms`, `heavy_4k` `59.23 / 8.62 / 6.51 (1.63) ms` (**9.1× CPU**).
  - Cached (CPU / M4 / `vec` prep CPU): `blur_1080p` `7.13 / 6.96 / 3.79 (1.68) ms`, `shadow_1080p` `11.29 / 0.91 / 0.89 (0.26) ms`, `heavy_1080p` `17.16 / 3.63 / 2.07 (0.51) ms`, `layered_1080p` `22.07 / 11.58 / 5.73 (2.34) ms`, `heavy_4k` `63.26 / 7.45 / 5.84 (0.95) ms` (**10.8× CPU**).

### Verifikasi yang sudah lulus

- [x] **Parity** — 139/139 baris lulus: dialogue min `SSIM_RGB 0.9738`, `bbox_delta_px <= 1`; typesetting min `SSIM_RGB 0.9573`, `bbox_delta_px <= 2`.
- [x] **Tests** — `ass-core` 40, `ass-capi` 6, `ass-gpu` 6 unit + 14 integration + 1 doctest, `abi_layout` 1; clippy `-D warnings` bersih.
- [x] **Benchmark cached** — target median + p95 lulus (1080p dialogue dynamic `0.199 ms`, heavy typesetting `2.781 ms`, static `0.000 ms`; 4K `0.560 ms`, `6.424 ms`).
- [x] **Pure Rust & supply chain** — tanpa `DT_NEEDED`/simbol FreeType, HarfBuzz, FriBidi, Fontconfig; `SONAME libass.so.9`; `dlopen_probe`, smoke test `mpv`/`ffmpeg`, `cargo audit`, dan `cargo deny check` lulus.
- [x] **Fuzz berbatas** — `fuzz_render` 5.095 eksekusi / 181 s, `fuzz_capi` 3.761 / 181 s, `fuzz_parse` 22.911 / 61 s; nol crash/OOM.

## Belum selesai / ditunda (v1.1+)

### Performa & arsitektur render

- [ ] GPU vector rasterizer penuh (`vello` atau compute shader): rasterisasi fill/stroke/geometri/transformasi dan mask mentah glyph/drawing masih di CPU; efek `\be`/`\blur`, shadow, cutout outline, clip, opacity, line box, dan split karaoke sudah dipindah ke pipeline efek GPU `ass-gpu`.
- [x] Custom CPU scanline rasterizer (`crates/ass-core/src/raster/scanline.rs`: analytic trapezoid prefix-sum `ftgrays`-style, fused zero-on-read + dirty `[row_min, row_max]` span, menggantikan `tiny-skia::Mask::fill_path` di `raster/mod.rs` & `raster/gpu.rs`), plus zero-row skip Q8 box blur & branchless fixed-point opacity. Parity **139/139** (`dialogue` min `SSIM_RGB 0.9746`, `typesetting` `0.9574`). Cached `typesetting` 1080p `2.800 → 2.015 ms` (-28%, p95 -40%), `typeset_4k` `6.247 → 5.609 ms` (-10%, p95 -29%); uncached `dialogue` 1080p `3.233 → 1.954 ms` (-40%), `dialogue_dynamic` `8.399 → 4.940 ms` (-41%), `dialogue_4k` `5.594 → 3.792 ms` (-32%).
- [ ] Intrinsik SIMD manual (AVX2/NEON) dan/atau paralelisasi `rayon`.
- [x] Desain 4-tier LRU dan composite-frame cache multi-frame (`CompositeCache` sebagai tier ke-4 di `RenderCaches`: `glyph_limit / 8` = 4 MiB default, max 8 entri, menjaga `ChangeKind::Content` saat berpindah frame dan `ChangeKind::Unchanged` pada frame berurutan identik; terverifikasi unit test scrubbing/looping + bench `dialogue_dynamic` `0.232 ms`, 4K `0.560 ms`, `typesetting` `2.030 ms`, `typeset_4k` `5.735 ms`).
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
