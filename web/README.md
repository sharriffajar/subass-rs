# `subrs` Web Studio (WASM + WebGPU)

Interactive browser demo powered by `subrs-core` (`#![forbid(unsafe_code)]`, zero C dependencies) and `subrs-gpu` (`wgpu` WebGPU backend), with live backend switching (`WebGPU` ↔ `CPU WASM`), 6 built-in showcase presets, frame-time telemetry sparkline, and local `<video>` + `.ass` + `.ttf` drag-and-drop overlay.

Live demo: **https://sharriffajar.github.io/subrs/**

## Build & Run Locally

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-pack
wasm-pack build crates/subrs-web --target web --out-dir ../../web/pkg --release
mkdir -p web/fonts
cp fixtures/fonts/LiberationSans-*.ttf fixtures/fonts/DejaVuSans.ttf web/fonts/
python3 -m http.server -d web 8080
```

Open <http://localhost:8080>.
