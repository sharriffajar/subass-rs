# subass-rs

Pure-Rust ASS (*Advanced SubStation Alpha*) subtitle renderer targeting drop-in `libass.so.9` ABI compatibility for `mpv` and FFmpeg.

*   **Design Doc:** [docs/designs/ass_pure_rust_renderer.md](docs/designs/ass_pure_rust_renderer.md)
*   **Status:** `v0.1.0` released (workspace version remains `0.1.0`) — Fase 0–3 plus post-release roadmap #4–#9: 100 fixtures / 139 parity rows, legacy `[V4 Styles]`, `\p2..\p4`, `\ko`/`\kt`, completed C ABI behaviors, explicit codepage decoding, font fallback/alias improvements, `fuzz_render`/`fuzz_capi` targets, and profiling/benchmark verification. Visual parity verification requires dev-only `libass`.
*   **Changelog:** [CHANGELOG.md](CHANGELOG.md)
*   **License:** Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).

## Post-`v0.1.0` Roadmap (#5–#9)

| Item | Status |
| --- | --- |
| #5 C ABI completion | Style overrides + `ass_process_force_style`, selective style overrides (`ass_set_selective_style_override[_enabled]`), `ass_read_styles`, `ass_step_sub`, `ass_track_set_feature`, embedded font extraction, default font/family handling; 6 C ABI tests pass. |
| #6 Encoding + fonts | `encoding_rs` codepage decoding (`parse_script_with_codepage` / `parse_styles_with_codepage`, fixtures 23–24) and expanded font fallback/alias resolution. |
| #7 Corpus expansion | 100 fixtures / 139 parity rows generated deterministically via `scripts/gen_corpus.py`; 139/139 rows pass (dialogue min SSIM `0.9738`, bbox ≤ 1 px; typesetting min SSIM `0.9573`, bbox ≤ 2 px). |
| #8 Fuzzing | `fuzz_render` (bounded layout/raster) and `fuzz_capi` (C ABI lifecycle/config/streaming/track mutation) added alongside `fuzz_parse`; bounded 180 s render/C ABI campaigns and a 60 s parser regression campaign completed with zero crashes/OOM. |
| #9 Profiling/optimization | `perf` profiling identified raster blur and tiny-skia path fill/scan as dominant (layout < 2% cached); fused u8→f32 box-blur first pass is bit-identical. Cached benchmarks pass median + p95 targets at 1080p/4K; `--no-cache` BASE measured. |

## Workspace Crates

| Crate | Purpose |
| --- | --- |
| `crates/ass-core` | Pure-Rust engine (`#![forbid(unsafe_code)]`): `parser`, `fonts`, `layout`, `raster`. |
| `crates/ass-capi` | `cdylib` + `rlib` exporting the `libass.so.9` C ABI subset (`unsafe` isolated here). |
| `crates/ass-diff-test` | Dev-only CLI comparing `ass-core` output against system `libass` C (`SSIM_RGB`, `bbox_delta_px`, ABI layout checks, `dlopen` probe, benchmarks). |

## Quick Start

```bash
cargo build --workspace --exclude ass-diff-test --release
bash scripts/stage_libass.sh
cargo test --workspace --exclude ass-diff-test
cargo run -p ass-diff-test --release -- --fixtures fixtures/ --out target/diff/
cargo run -p ass-diff-test --release -- --bench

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
