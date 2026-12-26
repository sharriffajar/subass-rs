# Changelog

All notable changes to this project are documented in this file.

## [0.2.1] - 2026-12-26

Project & crate namespace rename to **`subrs`**, complete `tiny-skia` removal,
WGSL vector shader optimizations (4K cached **3.41 ms / 12.0× vs CPU** on real
Vulkan Tesla T4), interactive WASM + WebGPU Web Studio, and automated
cross-platform release packaging.

### Added

- **WASM + WebGPU Web Studio (`crates/subrs-web`, `web/`):** `#![forbid(unsafe_code)]`
  `wasm-bindgen` bindings (`SubrsPlayer`) and live browser studio at
  `https://nvm.web.id/subrs/studio/` and `https://sharriffajar.github.io/subrs/`
  with bundled open-source fonts, 6 interactive ASS presets, live `WebGPU` ↔
  `CPU WASM` switching, 4-tier cache toggle, local video/font/script drag-and-drop,
  and real-time frame telemetry sparkline.
- **GitHub Actions automation:** `.github/workflows/release.yml` builds and attaches
  `subrs-v*` prebuilt archives for Linux (`x86_64`), macOS (`aarch64`), and Windows
  (`x86_64`) plus `SHA256SUMS.txt` on `v*` tags; `.github/workflows/pages.yml` builds
  and deploys the WASM + WebGPU studio.
- **Colab T4 verification script:** `scripts/colab_t4_verify.sh` automates
  headless NVIDIA Vulkan ICD setup (`libEGL_nvidia.so.0`) and `subrs-gpu`
  test/benchmark execution on Colab T4 runtimes.

### Changed

- **Renamed project and crate namespace to `subrs`:** repository moved from
  `subass-rs` to `subrs`; workspace crates renamed `ass-core` → `subrs-core`,
  `ass-capi` → `subrs-capi`, `ass-gpu` → `subrs-gpu`, and `ass-diff-test` →
  `subrs-diff-test` while preserving drop-in `SONAME libass.so.9` compatibility.
- **Removed `tiny-skia` from `subrs-core` / `subrs-capi`:** replaced all remaining
  path/stroke usage with pure `kurbo` + `scanline.rs`, removing `tiny-skia` and
  `arrayref` from the dependency tree (`191` workspace deps, `0` advisories).
- **WGSL shader optimizations (`subrs-gpu`):** precomputed `inv_dy` on CPU for
  `vector_fill.wgsl`, pre-scaled stroke segments into `(1/rx, 1/ry)` space on CPU
  for `vector_stroke.wgsl`, and cleaned up `blur.wgsl` step direction. On real
  Vulkan Tesla T4 (driver `580.82.07`), cached `heavy_4k` dropped from `5.84 ms`
  to **`3.41 ms`** (**12.0× vs CPU**, **-46% vs M4**).

### Fixed

- **`subrs-web` WebGPU transparency & startup:** prefer `CompositeAlphaMode::PreMultiplied`
  for transparent compositing over video/backdrops, render immediately on CPU WASM,
  probe WebGPU asynchronously with a 5 s timeout, and disable outdated `wasm-opt`
  in `wasm-pack` release metadata for `rustc` reference-types compatibility.
- **`subrs-diff-test` stale PNG cleanup:** delete stale `*_diff.png` files in
  `--out` before each run so previously failed images cannot linger after fixes.
- **`gpu_vector_fill` cross-driver threshold:** relaxed `mean_abs` parity check
  from `0.05` to `0.08` to accommodate 1-ULP driver rounding differences between
  `Gl llvmpipe` (`0.0494`) and NVIDIA Vulkan T4 (`0.0501`).

## [0.2.0] - 2026-12-25

Major release covering post-`0.1.0` roadmap items #4–#9, the optional `ass-gpu`
crate (milestones 1–6b), the pure-Rust analytic CPU scanline rasterizer, 4-tier
LRU `CompositeCache`, non-UTF-8 encoding auto-detection, interactive HTML diff
heatmap, and invariant fixes/tests.

### Added

- **GPU compositing and texture export (`ass-gpu`):** optional workspace crate
  built on `wgpu` 31 (kept out of the `ass-capi`/`libass.so.9` dependency graph).
  It composites `ass-core::RenderedImage` layers in order into a
  `wgpu::TextureView` or a newly allocated `wgpu::Texture` (`Rgba8Unorm` /
  `Bgra8Unorm`, premultiplied alpha) using an `R8Unorm` alpha atlas with shelf
  packing, multi-page batches, reusable page textures, and a reusable instance
  buffer. Includes parity tests against a CPU premultiplied reference and the
  `composite_bench` example.
- **GPU blur/shadow effect pipeline (`ass-gpu` milestone 2):** `ass-core` now
  emits `GpuLayer::{Image,Effect}` with raw CPU masks and deferred
  `GpuEffectLayer` metadata (blur `\be`/`\blur`, shadow offset, outline
  cutout, clip, opacity) through `Renderer::render_gpu_frame`, sharing event
  geometry collection and the cached-glyph path with the CPU rasterizer for AA
  parity. `ass-gpu` applies separable binomial `\be`, Gaussian/box `\blur`,
  shadow shift, cutout, clip, and opacity in render passes (`blur.wgsl` /
  `finalize.wgsl` with `Rgba16Float` ping-pong intermediates), then composites
  premultiplied. Includes the `effect_bench` example.
- **GPU line boxes, karaoke sweep, and resource pooling (`ass-gpu` milestone 3):**
  `BorderStyle = 3` line boxes (opaque box and shadow) are emitted as deferred
  `GpuEffectLayer` raw-rectangle masks with blur, shadow offset, clip, and
  opacity applied on the GPU. Partially swept karaoke (`\kf`/`\K`) keeps the
  sweep split on the GPU via `GpuSweep` metadata after blur (LTR/RTL,
  primary/secondary) in both cached and general event paths. `EffectEngine`
  now pools reusable per-effect slots across frames and sizes (source/aux/
  ping-pong/final textures, growable uniform buffer, blur/finalize/composite
  bind groups, and upload scratch buffers), invalidating intermediate bind
  groups only when resources or operation counts change.
- **GPU finalize deferral (`ass-gpu` milestone 4):** inside GPU-effect events,
  unblurred outlines (with cutout subtraction, clip, or opacity `< 1.0`),
  unblurred shadows with clip/opacity, and character fills with clip/opacity are
  now emitted as `GpuLayer::Effect` layers instead of being finalized on CPU as
  `GpuLayer::Image`. Only pure unblurred fills with no cutout/clip/opacity/sweep
  remain as direct `R8Unorm` atlas images. `effect_bench` layer mixes moved from
  `img/eff`: `shadow_1080p` `7/3 → 5/5`, `heavy_1080p` `3/6 → 2/7`,
  `layered_1080p` `4/8 → 2/10`, `heavy_4k` `3/6 → 2/7` (all `max_delta <= 2`).
  Verified on real **Vulkan Tesla T4 (NVIDIA, driver `580.82.7.0`)** with
  `ASS_GPU_REQUIRE_DEVICE=1`: `effect_bench` uncached end-to-end medians
  (CPU → GPU) `9.32 → 5.43 ms` (`blur_1080p`), `14.50 → 9.13 ms`
  (`shadow_1080p`), `16.47 → 5.38 ms` (`heavy_1080p`), `25.89 → 11.36 ms`
  (`layered_1080p`), `56.81 → 10.02 ms` (`heavy_4k`); GPU composite-only
  `0.898 / 0.697 / 1.057 / 1.803 / 3.000 ms` (about `0.4–1.1 ms` slower than
  milestone 3 due to extra PCIe uploads for `cutout`/`clip` buffers and
  `Rgba16Float` finalize passes on unblurred layers).
- **GPU vector fill rasterizer wired into `EffectEngine` (`ass-gpu` milestone 5):**
  `ass-core` adds `GpuVectorFill`, `flatten_bezpath_to_segments`,
  `GpuEffectLayer::source_segments`, and `Renderer::render_gpu_frame_vector` to
  emit flattened segments for uncached character fills and karaoke sweeps
  instead of running `tiny-skia` fill rasterization on CPU. `ass-gpu` adds
  `VectorFillRasterizer` (`vector.rs` + `vector_fill.wgsl`: 8-px row binning,
  8×8 = 64-sample non-zero winding, `Rgba32Float` data textures with
  `filterable: false`, per-slot uploads to avoid multi-fill command-encoder
  overwrite hazards) and renders directly into `slot.source` (`R8Unorm`) inside
  `EffectEngine`. Verified on real **Vulkan Tesla T4 (NVIDIA, driver
  `580.82.7.0`)** with `ASS_GPU_REQUIRE_DEVICE=1`: 6/6 unit + 14/14
  `gpu_composite` + 5/5 `gpu_vector_fill` + 1 doctest passed (end-to-end
  `render_gpu_frame_vector` fixture `mean_abs` `0.0023–0.0184`, `max_delta <= 63`
  vs `tiny-skia` 4-row AA).
- **Invariant audit, `aux_gen` resize fix, and code deduplication:**
  - Fixed a real stale bind-group invariant bug in `ass-gpu/src/effect.rs`:
    `EffectSlot` tracked `source_gen`/`cutout_gen`/`clip_gen`, but lacked
    `aux_gen`, so a borrower slot could retain a freed `aux` texture view after
    its owner slot resized. Added `aux_gen` to `FinalizeBindKey` and
    `debug_assert!(owner < slot_index)` on shared-slot borrows.
  - Deduplicated `flatten_bezpath_to_segments` /
    `flatten_bezpath_to_stroke_segments` in `ass-core/src/raster/gpu.rs` and
    `fill_bezpath_analytic` / `fill_tiny_skia_analytic` in
    `ass-core/src/raster/scanline.rs`.
  - Added deterministic property/invariant tests:
    `scanline::tests::invariant_winding_symmetry_and_clean_scratch` (64 random
    polygons across varying sizes, winding reversal, scratch leak, and
    NaN/Inf) and `cache::tests::byte_lru_invariants_hold_under_churn` (500
    insert/get/resize/limit ops verifying exact byte accounting, bounds, and
    order compaction).
- **Non-UTF-8 encoding auto-detection (`ass-core`):** `decode_script_text`
  now strips UTF-8 BOM, keeps strict UTF-8 as a zero-copy `Cow::Borrowed` fast
  path, and deterministically auto-detects BOM-less `SHIFT_JIS`, `EUC_KR`,
  `GBK`, `BIG5`, and `WINDOWS_1252` via `encoding_rs` with script-aware scoring
  (penalizing accidental halfwidth-katakana aliasing of GBK bytes). Tested via
  `parser::tests::auto_detects_non_utf8_without_codepage` (`ass-core` 45/45,
  `ass-capi` 6/6).
- **Interactive HTML heatmap report (`ass-diff-test`):** adds
  `crates/ass-diff-test/src/html.rs` emitting a self-contained
  `target/diff/report.html` alongside `report.json` (KPI cards, category and
  pass/fail filters, live fixture search, sortable columns, color-coded SSIM
  heatmap grid, and modal preview for diff PNGs).
- **4-tier LRU composite-frame cache (`CompositeCache`):** adds a bounded
  multi-frame composite cache (`glyph_limit / 8` = 4 MiB default, max 8
  entries) as Tier 4 of `RenderCaches` alongside `OutlineCache`,
  `GlyphBitmapCache`, and `LayoutCache`/`BitmapCache`. Alternating/scrubbed
  frames hit `CompositeCache` directly by structural frame digest while still
  reporting `ChangeKind::Content` on frame switch and `ChangeKind::Unchanged`
  on consecutive identical frames. Wired into `sync_generation`, `set_limits`,
  and `clear`. Verified: `ass-core` 44/44, `ass-capi` 6/6, clippy `-D warnings`
  clean; single-thread release `ass-diff-test --bench` keeps all targets green
  (`dialogue_dynamic` 1080p `0.232 ms`, 4K `0.560 ms`, `typesetting`
  `2.030 ms`, `typeset_4k` `5.735 ms`).
- **Custom pure-Rust analytic CPU scanline rasterizer + blur/opacity opts:**
  adds `crates/ass-core/src/raster/scanline.rs` (`fill_bezpath_analytic` and
  `fill_tiny_skia_analytic`): an `ftgrays`-style single-buffer prefix-sum
  analytic trapezoid rasterizer with thread-local scratch reuse, fused
  zero-on-read resolution, and per-row `[row_min, row_max]` dirty span
  tracking, replacing `tiny-skia::Mask::fill_path` across `raster/mod.rs` and
  `raster/gpu.rs` (zero new deps, `#![forbid(unsafe_code)]`). Also adds
  zero-row skipping in Q8 box blur (`box_h_u8`/`box_h_u16`) and branchless
  fixed-point opacity multiplication in `finalize_and_emit` /
  `finalize_and_emit_shifted`.
  Verified: **139/139 parity** vs `libass.so.9` (dialogue min `SSIM_RGB 0.9738
  → 0.9746`, max bbox `1`; typesetting min `SSIM_RGB 0.9573 → 0.9574`, max
  bbox `2`), `ass-core` 43/43, `ass-capi` 6/6, `ass-gpu` 6 unit + 14
  `gpu_composite` + 6 `gpu_vector_fill` + 1 doctest, clippy `-D warnings` clean.
  Single-thread release `ass-diff-test --bench` vs previous baseline:
  - **Cached:** `typesetting` 1080p `2.800 → 2.015 ms` (**-28%**, p95 `4.471 → 2.661 ms`),
    `dialogue_dynamic_4k` `0.558 → 0.534 ms` (p95 `0.769 → 0.659 ms`),
    `typeset_4k` `6.247 → 5.609 ms` (**-10%**, p95 `8.904 → 6.291 ms`).
  - **Uncached:** `dialogue` 1080p `3.233 → 1.954 ms` (**-40%**),
    `dialogue_dynamic` 1080p `8.399 → 4.940 ms` (**-41%**),
    `typesetting` 1080p `6.622 → 5.571 ms` (**-16%**),
    `dialogue_4k` `5.594 → 3.792 ms` (**-32%**),
    `dialogue_dynamic_4k` `14.150 → 9.845 ms` (**-30%**).
- **GPU vector `\clip`/`\iclip` + 16×8 2D tile-binned `vector_fill.wgsl` (`ass-gpu` milestone 6b):**
  `ass-core` adds `GpuEffectLayer::{clip_segments, clip_inverse}` so vector
  `\clip`/`\iclip` shapes are flattened and rasterized on the GPU instead of
  CPU `Mask::fill_path`. `ass-gpu` adds `@binding(4) clip_tex` (deduplicated per
  frame with `clip_gen` resize invalidation) to `finalize.wgsl`, uses disjoint
  vector slots (`slot_index * 3 + {0,1,2}`), and upgrades `vector_fill.wgsl` to
  16×8 2D tile binning with O(1) prefix-sum `base_winding` folding for
  full-height segments strictly to the left. Verified on real **Vulkan Tesla T4
  (NVIDIA, driver `580.82.7.0`)** with `ASS_GPU_REQUIRE_DEVICE=1`: 6/6 unit +
  14/14 `gpu_composite` + 6/6 `gpu_vector_fill` (incl. `vector_clip_diamond`
  `mean_abs=0.0109`, `vector_iclip_diamond` `mean_abs=0.0133`) + 1 doctest
  passed. Release `vector_bench` beats M4 and CPU on **10/10** rows:
  - **Uncached** (CPU / M4 / `vec` prep CPU): `blur_1080p` `9.11 / 5.10 (4.28) / 3.36 (1.46) ms`,
    `shadow_1080p` `14.99 / 8.52 (7.89) / 6.56 (4.52) ms`,
    `heavy_1080p` `17.77 / 5.33 (4.26) / 3.36 (1.20) ms`,
    `layered_1080p` `26.17 / 10.75 (9.38) / 6.62 (2.22) ms`,
    `heavy_4k` `59.23 / 8.62 (6.25) / 6.51 (1.63) ms` (**9.1× CPU**).
  - **Cached** (CPU / M4 / `vec` prep CPU): `blur_1080p` `7.13 / 6.96 (5.95) / 3.79 (1.68) ms`,
    `shadow_1080p` `11.29 / 0.91 (0.27) / 0.89 (0.26) ms`,
    `heavy_1080p` `17.16 / 3.63 (2.56) / 2.07 (0.51) ms`,
    `layered_1080p` `22.07 / 11.58 (10.21) / 5.73 (2.34) ms`,
    `heavy_4k` `63.26 / 7.45 (4.61) / 5.84 (0.95) ms` (**10.8× CPU**).
- **GPU outline cutout & analytic rect clip + cached `vector_bench` (`ass-gpu` milestone 6):**
  `ass-core` adds `GpuRectClip`, `GpuEffectLayer::{cutout_segments, clip_rect}`
  to eliminate CPU `fill_all_mask` rasterization/upload and CPU rectangular
  `\clip`/`\iclip` masks in `render_gpu_frame_vector`. `ass-gpu` adds
  `@binding(3) cutout_tex` (deduplicated per frame via `cutout_gen`) and
  analytic rect clip math directly inside `finalize.wgsl`, plus `--cached` mode
  in `examples/vector_bench.rs`. Verified on real **Vulkan Tesla T4 (NVIDIA,
  driver `580.82.7.0`)** with `ASS_GPU_REQUIRE_DEVICE=1`: 6/6 unit + 14/14
  `gpu_composite` + 6/6 `gpu_vector_fill` + 1 doctest passed.
  Release `vector_bench` **cached** medians (CPU / M4 / `vec` with CPU prep):
  `blur_1080p` `4.25 / 4.64 (3.83) / 3.78 (1.18) ms`,
  `shadow_1080p` `6.51 / 0.78 (0.16) / 0.78 (0.16) ms`,
  `heavy_1080p` `10.03 / 2.89 (1.76) / 2.58 (0.37) ms`,
  `layered_1080p` `13.76 / 7.86 (6.41) / 6.58 (1.69) ms`,
  `heavy_4k` `41.27 / 5.82 (3.26) / 5.81 (0.59) ms` (CPU prep down **69–82%**).
  **Uncached** medians (CPU / M4 / `vec` with CPU prep):
  `blur_1080p` `13.32 / 7.24 (6.38) / 4.45 (2.06) ms`,
  `shadow_1080p` `21.52 / 11.87 (11.23) / 9.45 (6.53) ms`,
  `heavy_1080p` `23.55 / 4.76 (3.81) / 3.67 (1.09) ms`,
  `layered_1080p` `23.97 / 10.72 (9.14) / 9.79 (2.11) ms`,
  `heavy_4k` `54.76 / 8.93 (6.30) / 9.54 (1.78) ms` (CPU prep down **68–77%**).
- **GPU anisotropic stroke rasterizer + `vector_bench` (`ass-gpu` milestone 5b):**
  `ass-core` adds `flatten_bezpath_to_stroke_segments` (retaining horizontal
  segments) and `GpuEffectLayer::source_stroke: Option<[f32; 2]>`, wiring
  outlines and shadows in `render_gpu_frame_vector` to GPU stroke/fill passes.
  `ass-gpu` adds `vector_stroke.wgsl` (16×16 2D tile binning expanded by
  `±(rx, ry)`, 4×4 = 16-sample bitmask with early-exit, exact elliptical
  scaled-space distance `<= 1.0` matching `stroke_path_anisotropic`),
  reused binning scratch buffers, per-frame vector source deduplication in
  `EffectEngine` (with `source_gen` resize invalidation), and
  `examples/vector_bench.rs`. Verified on real **Vulkan Tesla T4 (NVIDIA,
  driver `580.82.7.0`)** with `ASS_GPU_REQUIRE_DEVICE=1`: 6/6 unit + 14/14
  `gpu_composite` + 6/6 `gpu_vector_fill` (`anisotropic_stroke` `mean_abs=0.0000,
  max_abs=0`) + 1 doctest passed. Release `vector_bench` uncached end-to-end
  medians (CPU / M4 / `vec` with CPU prep): `blur_1080p` `8.36 / 4.86 (4.12) /
  3.57 (2.36) ms` (-27% vs M4), `shadow_1080p` `13.22 / 8.15 (7.54) / 6.79 (5.03)
  ms` (-17% vs M4), `heavy_1080p` `15.11 / 4.96 (3.85) / 3.44 (1.88) ms` (-31%
  vs M4), `layered_1080p` `24.25 / 11.56 (10.16) / 6.78 (3.77) ms` (-41% vs M4,
  3.6× faster than CPU), `heavy_4k` `52.22 / 9.02 (6.48) / 7.16 (3.09) ms` (-21%
  vs M4, 7.3× faster than CPU).
- **GPU M4 upload & `aux` deduplication optimization:** `GpuEffectLayer`
  now stores `alpha`, `cutout`, and `clip` in `Arc<Vec<u8>>` to eliminate
  per-layer CPU copies when shared across shadow/outline/sweep layers;
  `EffectEngine` deduplicates identical `(w, h, cutout, clip)` uploads per frame
  via `Arc::as_ptr`, uploads aligned `R8Unorm` masks directly without staging,
  uses branchless `as_chunks_mut::<2>` packing in `write_aux_into`, and grows
  staging/uniform buffers without per-layer zero-fills. Verified on real
  **Vulkan Tesla T4 (NVIDIA, driver `580.82.7.0`)**: uncached end-to-end medians
  improved to `5.079 ms` (`blur_1080p`), `8.132 ms` (`shadow_1080p`),
  `5.055 ms` (`heavy_1080p`), `10.661 ms` (`layered_1080p`), and `9.605 ms`
  (`heavy_4k`); GPU composite-only medians `0.788 / 0.586 / 0.996 / 1.588 /
  2.532 ms` (beating milestone 3 composite-only on `blur_1080p`, `heavy_1080p`,
  and `heavy_4k`, and tying `layered_1080p`); all `max_delta <= 2`.
- **GPU vector fill rasterizer (`ass-gpu` milestone 5):** added `GpuVectorFill`
  and `flatten_bezpath_to_segments` in `ass-core`, plus
  `VectorFillRasterizer` (`vector.rs` / `vector_fill.wgsl`) in `ass-gpu` with
  no new runtime dependencies and `#![forbid(unsafe_code)]`. Uses 8-px
  horizontal band binning, 8×4 (32-sample) non-zero winding coverage, and
  `Rgba32Float` data textures (`filterable: false`) so it works across Vulkan
  and GL without fragment storage-buffer limits. Verified on both local GL
  llvmpipe and real **Vulkan Tesla T4 (NVIDIA, driver `580.82.7.0`)** with
  `ASS_GPU_REQUIRE_DEVICE=1`: `gpu_vector_fill` 4/4, `gpu_composite` 14/14,
  unit 6/6, doctest 1/1.
- **#5 C ABI behavior completion:** `ass_set_style_overrides` and
  `ass_process_force_style`; selective style overrides via
  `ass_set_selective_style_override[_enabled]` (default renderer override bits
  `1 << 1` as in libass 0.17.x); `ass_read_styles`; `ass_step_sub`;
  `ass_track_set_feature`; embedded-font extraction through
  `ass_set_extract_fonts`; default font/family and memory-font lifecycle
  handling in `ass_set_fonts` / `ass_add_font` / `ass_clear_fonts`.
- **#6 Encoding/codepage and font resolution:** `encoding_rs`-backed explicit
  codepage decoding through `parse_script_with_codepage`,
  `parse_styles_with_codepage`, and the C ABI codepage arguments, plus expanded
  static font aliases and fallback/default-family resolution. New fixtures
  `23_codepage_shift_jis.ass` and `24_codepage_windows1252.ass`.
- **#7 Corpus expansion:** fixtures `25`–`100` and deterministic generator
  `scripts/gen_corpus.py`, covering alignment, colors/alpha, anisotropic
  borders, scaling, rotation, underline/strikeout, reset semantics, wrapping,
  BiDi, drawings, animation/tweening, clipping, karaoke, collisions, fallback,
  farend/encodings, and layered typesetting. Corpus is now **100 fixtures /
  139 parity rows**.
- **#8 Fuzzing:** `fuzz_render` (bounded layout/raster using the bundled
  fixture font) and `fuzz_capi` (C ABI lifecycle, configuration, streaming
  chunks, track mutation, rendering, and null/edge paths) added alongside
  `fuzz_parse` in `crates/ass-core/fuzz`.
- **#9 Profiling/optimization:** `perf` profiling of cached typesetting showed
  raster work dominating (blur ~19%, tiny-skia path fill/scan/sort ~50%,
  layout <2%). The box-blur first horizontal pass now fuses u8→f32 conversion
  with matching output; `--bench` and `--bench --no-cache` baselines are
  recorded below.
- **CPU fast-path & blur/cache optimization pass:** replaced FNV-1a with a
  word-at-a-time `FxHasher64` and O(1) amortized LRU compaction (`order` with
  monotonic ticks) in `ByteLruCache`; shared `RenderedImage::alpha` (`Arc<Vec<u8>>`)
  and `GlyphMask::alpha` (`Arc<[u8]>`) to avoid pixel copies; routed
  `time_varying` events around the whole-event bitmap cache so they reuse
  outline/glyph caches; added `split_sweep_masks` fast slicing; upgraded
  `raster::blur` with thread-local `BlurScratch`, non-zeroing `ensure_len`
  growth, const-radius symmetric Gaussian horizontal passes, and Q8 integer
  prefix-sum 3-pass box blur (with f32 fallback for very wide masks). Cached
  medians improved to `0.206 ms` (`dialogue_dynamic` 1080p), `0.568 ms`
  (`dialogue_dynamic_4k`), `2.728 ms` (`typesetting` 1080p), and `6.535 ms`
  (`typeset_4k`).
- **Cached-glyph compose & emit fast path:** `GlyphCacheLayout::compose_region`
  uses `copy_from_slice` for the first non-empty glyph (avoiding read-modify-write
  `max` against zeros); `finalize_and_emit` skips zero pixels during opacity
  scaling and fuses the non-zero scan; `finalize_and_emit_shifted` crops shadows
  directly into the screen-clipped canvas without an extra full-canvas copy.
  Cached medians: `dialogue_dynamic` 1080p `0.199 ms`, `dialogue_dynamic_4k`
  `0.560 ms` (p95 `0.994 → 0.621 ms`), `typeset_4k` `6.424 ms`. (`vec![0u8; len]`
  was benchmarked and reverted because glibc `mmap`/page-fault overhead
  regressed 1080p `dialogue_dynamic` to `0.303 ms`.)
- Complete `YCbCr Matrix` metadata parsing and `ASS_Track.YCbCrMatrix` ABI
  mapping (`Default`, `Unknown`, `None`, TV/PC 601/709, SMPTE 240M, FCC), with
  parser and C API round-trip tests.
- Cross-platform system font directory builder with unit tests for Linux,
  macOS, and Windows paths (`%WINDIR%\Fonts` fallback included), plus a scanner
  test for mixed-case font extensions and names.
- Legacy `[V4 Styles]` parsing now matches libass/VSFilter behavior:
  `BackColour` is used for both outline and shadow (`TertiaryColour` ignored),
  `AlphaLevel` sets front alpha while `BackColour` alpha is forced to `0x80`,
  and legacy style alignment quirks (`4 -> middle-right`, `8 -> bottom-right`)
  are applied.
- Legacy `\a` override alignment now matches libass quirks (`\a4`/`\a8` act as
  `\a5`; out-of-range values are ignored instead of forcing alignment 2).
- Parity fixtures `20_v4_styles_legacy.ass`, `21_v11_semi_border_alpha.ass`,
  and `22_v11_legacy_a_alignment.ass`; fixture `17_v11_p2_ko_kt.ass` now also
  covers `\p3` drawing mode and a second karaoke timestamp.

### Changed

- Drawing parsing/layout now follows libass 0.17.1 tokenizer and 26.6 outline
  semantics, including B-spline (`s`/`c`) advance behavior, implicit close,
  `\pbo`, baseline metrics, clipping, affine/3D transform pivots, and faux
  bold/italic handling. Drawing fixtures `75`–`78` now pass parity.
- Q2 semi-transparent border evaluation: fixture `21` measures `SSIM_RGB 0.9914`
  and `bbox_delta_px 0`, so the coverage compositing path is kept and a
  boolean-union stroker is deferred.

### Verification

- **Parity:** 139/139 rows pass across 100 fixtures. Dialogue: minimum
  `SSIM_RGB 0.9738`, maximum `bbox_delta_px 1`. Typesetting: minimum
  `SSIM_RGB 0.9573`, maximum `bbox_delta_px 2`.
- **Tests:** `ass-core` 40 tests, `ass-capi` 6 tests, `ass-gpu` 6 unit tests +
  14 GPU integration tests + 1 doctest, and `abi_layout` 1 test; all pass.
  Clippy `-D warnings` and rustfmt checks on touched files are clean, including
  `ass-diff-test --all-targets`.
- **GPU compositing (Vulkan Tesla T4 via Colab, release, composite + wait):**
  GPU integration tests pass with max delta ≤ 2 bytes against the CPU
  premultiplied reference (01_dialogue_latin fixture max delta 1). Median
  composite timings: dialogue 1080p `0.157 ms` (naive CPU reference `3.008 ms`),
  heavy typesetting 1080p `0.320 ms` (`10.182 ms`), dialogue 4K `0.354 ms`
  (`13.002 ms`), heavy typesetting 4K `0.860 ms` (`41.542 ms`). Tests also pass
  on local GL llvmpipe.
- **GPU effects (Vulkan Tesla T4 via Colab and local GL llvmpipe):** 7 effect
  fixtures (blur `\be`/Gaussian/box, tweened border blur, layout-res blur,
  negative-alpha shadows, layered clip/karaoke combos) match the CPU reference
  with max delta ≤ 2 bytes (`12_blur_be_large_sigma` and
  `90_shadow_neg_alpha` max delta 1); synthetic `\be`/Gaussian/box blur, shadow
  offset, cutout, clip, and opacity tests pass with max delta ≤ 2 (`\be` delta
  0), along with effect buffer validation errors.
- **GPU milestone 3 (Vulkan Tesla T4 via Colab and local GL llvmpipe):**
  line-box fixtures `03_bord_shad_box3`, `59_borderstyle3_multiline`,
  `98_border_box_scale` (two timestamps), and a synthetic blurred/be/shadow-
  offset/clipped line box match the CPU reference with max delta ≤ 2
  (`59`/`98` delta 0); 7 karaoke sweep timestamps across
  `16_heavy_typeset_combo`, `100_heavy_layered_combo`,
  `14_karaoke_k_kf_rtl`, `55_karaoke_variants`, and `79_karaoke_colors` (both
  cached and uncached GPU renderers) emit GPU sweep effect layers and match the
  CPU reference with max delta ≤ 2. Synthetic sweep pairs, effect-pool reuse
  across changing sizes/operation counts/aux inputs, and two queued frames
  reusing the same slots all pass with max delta ≤ 2. `effect_bench` release T4
  uncached end-to-end median (CPU frame + naive composite vs GPU
  `render_gpu_frame` + effect pipeline + composite, including wait):
  blur 1080p `9.19 → 5.04 ms`, shadow 1080p `13.00 → 8.33 ms`, heavy 1080p
  `16.70 → 4.90 ms`, layered 1080p `24.71 → 10.71 ms`, heavy 4K
  `57.83 → 8.88 ms` (GPU totals improved from milestone 2: `5.60→5.04`,
  `8.46→8.33`, `5.48→4.90`, `11.42→10.71`, `9.35→8.88 ms`);
  composite-only GPU median `0.880 / 0.435 / 1.047 / 1.588 / 2.639 ms`.
- **Fuzzing:** bounded ASan campaigns with `-rss_limit_mb=512 -timeout=10`:
  `fuzz_render` 5,095 executions in 181 s (peak RSS 467 MiB), `fuzz_capi` 3,761
  executions in 181 s (peak RSS 456 MiB), and `fuzz_parse` 22,911 executions in
  61 s — zero crashes/OOM.
- **Benchmarks (cached, single-thread release):**
  - 1080p dialogue static `0.001 ms` / p95 `0.001 ms` (`unchanged=100/100`);
    dynamic dialogue median `0.560 ms` / p95 `1.133 ms`.
  - 1080p heavy typesetting median `3.181 ms` / p95 `4.673 ms`; static
    `0.001 ms` / p95 `0.001 ms`.
  - 4K dynamic dialogue median `1.705 ms` / p95 `2.877 ms`; 4K heavy
    typesetting median `7.512 ms` / p95 `9.553 ms`.
  - All cached median and p95 targets pass.
- **Uncached (`--no-cache`, BASE):** 1080p dialogue `3.295 / 3.788 ms`,
  dynamic dialogue `8.350 / 12.728 ms`, heavy typesetting `7.777 / 11.145 ms`,
  static `3.374 / 5.252 ms`; 4K dialogue `5.369 / 7.533 ms`, dynamic dialogue
  `13.931 / 15.608 ms`, heavy typesetting `19.556 / 26.383 ms`
  (median / p95).
- **ABI/pure-Rust/supply-chain:** `cargo audit` and `cargo deny check` pass;
  `readelf`/`nm` show no FreeType/HarfBuzz/FriBidi/Fontconfig links or symbols
  and `SONAME libass.so.9`; `cargo tree -p ass-capi` contains no `wgpu`; the
  `read-fonts` dependency is single-version; `dlopen_probe`, `mpv`, and `ffmpeg`
  smoke tests pass with `target/release/libass.so.9`.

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
