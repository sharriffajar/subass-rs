# subass-rs

Pure-Rust ASS (*Advanced SubStation Alpha*) subtitle renderer targeting drop-in `libass.so.9` ABI compatibility for `mpv` and FFmpeg.

*   **Design Doc:** [docs/designs/ass_pure_rust_renderer.md](docs/designs/ass_pure_rust_renderer.md)
*   **Status:** Fase 0–3 implemented (v1.1–v1.2 compatibility, 19 fixtures; visual parity verification requires dev-only `libass`).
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
