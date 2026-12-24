# subass-rs

Pure-Rust ASS (*Advanced SubStation Alpha*) subtitle renderer targeting drop-in `libass.so.9` ABI compatibility for `mpv` and FFmpeg.

*   **Design Doc:** [docs/designs/ass_pure_rust_renderer.md](docs/designs/ass_pure_rust_renderer.md)
*   **Status:** `v0.1.0` released — Fase 0–3 implemented (22 fixtures / 25 parity rows; v1.1–v1.2 compatibility including legacy `[V4 Styles]`, `\p2..\p4`, `\ko`/`\kt`; visual parity verification requires dev-only `libass`).
*   **Changelog:** [CHANGELOG.md](CHANGELOG.md)
*   **License:** Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).

## Workspace Crates

| Crate | Purpose |
| --- | --- |
| `crates/ass-core` | Pure-Rust engine (`#![forbid(unsafe_code)]`): `parser`, `fonts`, `layout`, `raster`. |
| `crates/ass-capi` | `cdylib` + `rlib` exporting the `libass.so.9` C ABI subset (`unsafe` isolated here). |
| `crates/ass-diff-test` | Dev-only CLI comparing `ass-core` output against system `libass` C (`SSIM_RGB`, `bbox_delta_px`, ABI layout checks, `dlopen` probe). |

## Quick Start

```bash
cargo build --workspace --exclude ass-diff-test --release
bash scripts/stage_libass.sh
cargo test --workspace --exclude ass-diff-test
cargo run -p ass-diff-test --release -- --fixtures fixtures/ --out target/diff/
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
