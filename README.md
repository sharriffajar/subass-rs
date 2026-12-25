# subrs

Pure-Rust ASS (*Advanced SubStation Alpha*) subtitle renderer targeting drop-in `libass.so.9` ABI compatibility for `mpv` and FFmpeg — with zero C font/shaping dependencies (`FreeType`, `HarfBuzz`, `FriBidi`, `Fontconfig`) and an optional `wgpu` GPU backend (`subrs-gpu`).

*   **Release:** [`v0.2.0`](https://github.com/sharriffajar/subrs/releases/tag/v0.2.0) (prebuilt Linux `x86_64` `libass.so.9` + `SHA256SUMS.txt` attached; future `v*` tags auto-build Linux/macOS/Windows via [release.yml](.github/workflows/release.yml)).
*   **Design Doc:** [docs/designs/ass_pure_rust_renderer.md](docs/designs/ass_pure_rust_renderer.md)
*   **Roadmap:** [docs/ROADMAP.md](docs/ROADMAP.md)
*   **Changelog:** [CHANGELOG.md](CHANGELOG.md)
*   **License:** Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).

## Highlights (`v0.2.0`)

*   **Parity vs system `libass.so.9`:** **139/139** across 100 fixtures (`dialogue` 44/44 min `SSIM_RGB 0.9746`, `bbox_delta <= 1`; `typesetting` 95/95 min `SSIM_RGB 0.9574`, `bbox_delta <= 2`).
*   **Drop-in `libass.so.9`:** verified in `mpv` and `ffmpeg` via `LD_PRELOAD` (47 exported `ass_*` symbols, `SONAME libass.so.9`, clean `DT_NEEDED`, no `wgpu` in `subrs-capi`).
*   **Custom pure-Rust analytic CPU scanline rasterizer:** `ftgrays`-style prefix-sum trapezoid coverage (`#![forbid(unsafe_code)]`), fused zero-on-read + dirty `[row_min, row_max]` span, cutting CPU time by **-28% to -41%** vs `tiny-skia`.
*   **4-tier LRU caching:** `OutlineCache`, `GlyphBitmapCache`, `LayoutCache`/`BitmapCache`, and multi-frame `CompositeCache` for scrubbing/looping.
*   **Non-UTF-8 auto-detection:** BOM-less `SHIFT_JIS`, `EUC_KR`, `GBK`, `BIG5`, and `WINDOWS_1252` via `encoding_rs`, with strict UTF-8 zero-copy fast path.
*   **Interactive HTML heatmap:** `subrs-diff-test` writes a self-contained `target/diff/report.html` alongside `report.json` (KPI cards, filters, sorting, SSIM heatmap grid, modal diff PNG viewer).
*   **Optional GPU pipeline (`subrs-gpu`, `wgpu` 31, zero `unsafe`):** compositing + texture export, deferred blur/shadow/line-box/karaoke sweep, `16x8` tile-binned vector fill (`base_winding` O(1) prefix-sum), `16x16` anisotropic stroke bitmask, GPU cutout, and analytic/vector `\clip`/`\iclip`.

## Benchmarks

### GPU `vector_bench` (Real Vulkan Tesla T4, driver `580.82.7.0`, median)

| Mode & Case | CPU | GPU M4 (prep) | GPU `vec` (prep) | vs M4 | vs CPU |
|---|---:|---:|---:|---:|---:|
| Uncached `blur_1080p` | 9.11 ms | 5.10 (4.28) ms | **3.36 (1.46) ms** | **-34%** | **2.7×** |
| Uncached `shadow_1080p` | 14.99 ms | 8.52 (7.89) ms | **6.56 (4.52) ms** | **-23%** | **2.3×** |
| Uncached `heavy_1080p` | 17.77 ms | 5.33 (4.26) ms | **3.36 (1.20) ms** | **-37%** | **5.3×** |
| Uncached `layered_1080p` | 26.17 ms | 10.75 (9.38) ms | **6.62 (2.22) ms** | **-38%** | **4.0×** |
| Uncached `heavy_4k` | 59.23 ms | 8.62 (6.25) ms | **6.51 (1.63) ms** | **-24%** | **9.1×** |
| Cached `blur_1080p` | 7.13 ms | 6.96 (5.95) ms | **3.79 (1.68) ms** | **-46%** | **1.9×** |
| Cached `shadow_1080p` | 11.29 ms | 0.91 (0.27) ms | **0.89 (0.26) ms** | **-2%** | **12.7×** |
| Cached `heavy_1080p` | 17.16 ms | 3.63 (2.56) ms | **2.07 (0.51) ms** | **-43%** | **8.3×** |
| Cached `layered_1080p` | 22.07 ms | 11.58 (10.21) ms | **5.73 (2.34) ms** | **-51%** | **3.9×** |
| Cached `heavy_4k` | 63.26 ms | 7.45 (4.61) ms | **5.84 (0.95) ms** | **-22%** | **10.8×** |

### CPU `subrs-diff-test --bench` (single-thread release, cached)

| Case | Median | Target |
|---|---:|---:|
| `dialogue` / `static` / `dialogue_4k` | `0.000 ms` | `<= 2.00 / 0.10 / 4.00 ms` |
| `dialogue_dynamic` 1080p | `0.232 ms` | `<= 2.00 ms` |
| `dialogue_dynamic_4k` | `0.560 ms` | `<= 4.00 ms` |
| `typesetting` 1080p | `2.030 ms` | `<= 10.00 ms` |
| `typeset_4k` | `5.735 ms` | `<= 40.00 ms` |

## Workspace Crates

| Crate | Purpose |
| --- | --- |
| `crates/subrs-core` | Pure-Rust engine (`#![forbid(unsafe_code)]`): `parser`, `fonts`, `layout`, `raster` (analytic scanline, blur, clip, 3D transform). |
| `crates/subrs-capi` | `cdylib` + `rlib` exporting the `libass.so.9` C ABI subset (`unsafe` isolated here). |
| `crates/subrs-gpu` | Optional `wgpu` compositor, texture export, deferred effect pipeline, and tile-binned vector fill/stroke rasterizer; never linked into `libass.so.9`. |
| `crates/subrs-diff-test` | Dev-only CLI comparing `subrs-core` against system `libass` C (`report.json`, interactive `report.html` heatmap, `abi_layout`, benchmarks). |

## Quick Start

```bash
# Build & stage drop-in libass.so.9
cargo build --release -p subrs-capi
bash scripts/stage_libass.sh

# Run tests
cargo test --workspace --exclude subrs-diff-test

# Parity check + interactive HTML heatmap (build first, then run binary directly)
cargo build --release -p subrs-diff-test
./target/release/subrs-diff-test --fixtures fixtures/ --out target/diff/
./target/release/subrs-diff-test --bench
./target/release/subrs-diff-test --bench --no-cache

# Optional GPU tests & benchmarks (requires a wgpu adapter)
cargo test -p subrs-gpu
cargo run -p subrs-gpu --release --example composite_bench
cargo run -p subrs-gpu --release --example effect_bench
cargo run -p subrs-gpu --release --example vector_bench -- --cached

# Bounded fuzzing (nightly + cargo-fuzz)
cargo +nightly fuzz run --fuzz-dir crates/subrs-core/fuzz fuzz_render -- -max_total_time=180 -rss_limit_mb=512
cargo +nightly fuzz run --fuzz-dir crates/subrs-core/fuzz fuzz_capi -- -max_total_time=180 -rss_limit_mb=512
```

## Usage with mpv / FFmpeg

```bash
# Play a video using the pure-Rust renderer instead of system libass
LD_PRELOAD=./target/release/libass.so.9 mpv video.mkv --sub-file=subtitle.ass

# Or hardsub through FFmpeg
LD_PRELOAD=./target/release/libass.so.9 ffmpeg -i video.mp4 -vf "ass=subtitle.ass" out.mp4
```
