# `subrs` Web Demo (WASM + WebGPU)

Interactive browser demo powered by `subrs-core` (`#![forbid(unsafe_code)]`, zero C dependencies) and `subrs-gpu` (`wgpu` WebGPU backend), with an automatic Canvas2D CPU fallback.

## Build & Run Locally

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-pack
wasm-pack build crates/subrs-web --target web --out-dir ../../web/pkg --release
python3 -m http.server -d web 8080
```

Open <http://localhost:8080>, click **Load Font (.ttf/.otf)** to supply any font file (browser sandboxes have no OS font scanning), and tweak the ASS script live.

## Deploy to GitHub Pages

Build `web/pkg/` and publish the `web/` directory (e.g. via GitHub Actions `actions/upload-pages-artifact` with `path: web`).
