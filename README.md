# subass-rs

Pure-Rust ASS (*Advanced SubStation Alpha*) subtitle renderer targeting drop-in `libass.so.9` ABI compatibility for `mpv` and FFmpeg.

*   **Design Doc:** [docs/designs/ass_pure_rust_renderer.md](docs/designs/ass_pure_rust_renderer.md)
*   **Roadmap:** [docs/ROADMAP.md](docs/ROADMAP.md) — checklist selesai vs belum.
*   **Status:** `v0.1.0` released (workspace version remains `0.1.0`) — Fase 0–3 plus post-release roadmap #4–#9: 100 fixtures / 139 parity rows, legacy `[V4 Styles]`, `\p2..\p4`, `\ko`/`\kt`, completed C ABI behaviors, explicit codepage decoding, font fallback/alias improvements, `fuzz_render`/`fuzz_capi` targets, profiling/benchmark verification, and optional `ass-gpu` wgpu compositing/texture export plus GPU `\be`/`\blur`/shadow, `BorderStyle = 3` line-box, and karaoke sweep effect pipeline with pooled resources. Visual parity verification requires dev-only `libass`.
*   **Changelog:** [CHANGELOG.md](CHANGELOG.md)
*   **License:** Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).

## Roadmap

Lihat [docs/ROADMAP.md](docs/ROADMAP.md) untuk checklist point-form status selesai vs belum.

- **Selesai:** rilis `v0.1.0` (Fase 0–3), seluruh item pasca-rilis #4–#9, serta GPU compositing + ekspor `wgpu::Texture` dan pipeline efek GPU (`\be`/`\blur`/shadow/cutout/clip/opacity, line box `BorderStyle = 3`, karaoke sweep, resource pooling) di `ass-gpu`; verifikasi parity 139/139, tests/clippy, benchmark cached, fuzzing berbatas, pure-Rust link/symbol check, smoke test `mpv`/`ffmpeg`, serta parity/benchmark GPU di Vulkan Tesla T4 (Colab) dan GL llvmpipe.
- **Belum / ditunda (v1.1+):** GPU vector rasterizer penuh/fill/stroke di GPU (`vello`/compute), custom scanline rasterizer, SIMD manual/`rayon`, composite-frame cache multi-frame, boolean-union stroker, konversi warna YCbCr, paritas piksel faux bold/italic, auto-deteksi encoding non-UTF-8, Graphite/WASM/font warna, Arabic fallback synthesis, validasi fisik macOS/Windows, publikasi crates.io, HTML heatmap, dan fuzzing jangka panjang.

## Workspace Crates

| Crate | Purpose |
| --- | --- |
| `crates/ass-core` | Pure-Rust engine (`#![forbid(unsafe_code)]`): `parser`, `fonts`, `layout`, `raster`. |
| `crates/ass-capi` | `cdylib` + `rlib` exporting the `libass.so.9` C ABI subset (`unsafe` isolated here). |
| `crates/ass-gpu` | Optional `wgpu` compositor, texture-export, and deferred blur/shadow/line-box/karaoke effect crate for native Rust players; not a dependency of `ass-capi`/`libass.so.9`. |
| `crates/ass-diff-test` | Dev-only CLI comparing `ass-core` output against system `libass` C (`SSIM_RGB`, `bbox_delta_px`, ABI layout checks, `dlopen` probe, benchmarks). |

## Quick Start

```bash
cargo build --workspace --exclude ass-diff-test --release
bash scripts/stage_libass.sh
cargo test --workspace --exclude ass-diff-test
cargo run -p ass-diff-test --release -- --fixtures fixtures/ --out target/diff/
cargo run -p ass-diff-test --release -- --bench

# Optional GPU compositing/effect tests and benchmarks (requires a wgpu adapter; tests skip without one)
cargo test -p ass-gpu
cargo run -p ass-gpu --release --example composite_bench
cargo run -p ass-gpu --release --example effect_bench

# Bounded fuzzing (nightly + cargo-fuzz)
cargo +nightly fuzz run --fuzz-dir crates/ass-core/fuzz fuzz_render -- -max_total_time=180 -rss_limit_mb=512
cargo +nightly fuzz run --fuzz-dir crates/ass-core/fuzz fuzz_capi -- -max_total_time=180 -rss_limit_mb=512
```

## Usage with mpv / FFmpeg

```bash
# Stage the built cdylib as libass.so.9
bash scripts/stage_libass.sh

# Play a video with the pure-Rust renderer instead of system libass
LD_PRELOAD=./target/release/libass.so.9 mpv video.mkv

# Or hardsub through FFmpeg
LD_PRELOAD=./target/release/libass.so.9 ffmpeg -i video.mp4 -vf ass=sub.ass out.mp4
```
