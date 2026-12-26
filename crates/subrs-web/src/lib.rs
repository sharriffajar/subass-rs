#![forbid(unsafe_code)]

//! Experimental WASM + WebGPU bindings for `subrs` (`subrs-core` + `subrs-gpu`).
//!
//! Build with:
//! ```sh
//! wasm-pack build crates/subrs-web --target web --out-dir ../../web/pkg --release
//! ```

use subrs_core::parser::parse_script;
use subrs_core::{Library, LibraryConfig, ParsedTrack, RenderConfig, Renderer};
use subrs_gpu::GpuCompositor;
use wasm_bindgen::prelude::*;
use web_sys::HtmlCanvasElement;

struct WebGpuState {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    compositor: GpuCompositor,
    adapter_name: String,
}

#[wasm_bindgen]
pub struct SubrsPlayer {
    lib: Library,
    track: ParsedTrack,
    renderer: Renderer,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    last_layers: usize,
    gpu: Option<WebGpuState>,
}

#[wasm_bindgen]
impl SubrsPlayer {
    /// Create a pure-Rust `subrs` player with no OS font scanning (load fonts via `add_font`).
    #[wasm_bindgen(constructor)]
    pub fn new(width: u32, height: u32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            ..Default::default()
        });
        let renderer = Renderer::new(RenderConfig {
            frame_w: width,
            frame_h: height,
            ..Default::default()
        });
        let track = parse_script(b"");
        let rgba = vec![0u8; width as usize * height as usize * 4];
        Self {
            lib,
            track,
            renderer,
            width,
            height,
            rgba,
            last_layers: 0,
            gpu: None,
        }
    }

    /// Resize the logical frame dimensions.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width.max(1);
        self.height = height.max(1);
        let mut cfg = self.renderer.config().clone();
        cfg.frame_w = self.width;
        cfg.frame_h = self.height;
        self.renderer.set_config(cfg);
        self.rgba
            .resize(self.width as usize * self.height as usize * 4, 0);
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.config.width = self.width;
            gpu.config.height = self.height;
            gpu.surface.configure(&gpu.device, &gpu.config);
        }
    }

    /// Enable or disable the 4-tier LRU render cache.
    pub fn set_cache_enabled(&mut self, enabled: bool) {
        let mut cfg = self.renderer.config().clone();
        cfg.cache_enabled = enabled;
        self.renderer.set_config(cfg);
        if !enabled {
            self.renderer.clear_caches();
        }
    }

    /// Register an in-memory `.ttf`/`.otf`/`.ttc` font face.
    pub fn add_font(&mut self, name: &str, bytes: &[u8]) -> bool {
        self.lib.add_memory_font(name, bytes.to_vec())
    }

    /// Number of loaded memory font faces.
    pub fn font_count(&self) -> usize {
        self.lib.memory_font_count()
    }

    /// Parse and replace the active ASS/SSA script.
    pub fn set_script(&mut self, script_bytes: &[u8]) {
        self.track = parse_script(script_bytes);
        self.renderer.clear_caches();
    }

    /// Number of dialogue events in the active script.
    pub fn event_count(&self) -> usize {
        self.track.events.len()
    }

    /// Maximum event end timestamp in milliseconds (or `6000.0` if empty).
    pub fn script_duration_ms(&self) -> f64 {
        let max_end = self
            .track
            .events
            .iter()
            .map(|ev| ev.start_ms.saturating_add(ev.duration_ms.max(0)))
            .max()
            .unwrap_or(0);
        if max_end > 0 {
            max_end as f64
        } else {
            6000.0
        }
    }

    /// Number of composited layers produced by the most recent render call.
    pub fn last_layer_count(&self) -> usize {
        self.last_layers
    }

    /// Name of the active WebGPU adapter (or empty string if WebGPU is not initialized).
    pub fn adapter_name(&self) -> String {
        self.gpu
            .as_ref()
            .map(|g| g.adapter_name.clone())
            .unwrap_or_default()
    }

    /// Initialize the `wgpu` WebGPU backend on the provided `<canvas>`.
    pub async fn init_webgpu(&mut self, canvas: HtmlCanvasElement) -> Result<(), JsValue> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(|e| JsValue::from_str(&format!("create_surface failed: {e}")))?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|e| JsValue::from_str(&format!("request_adapter failed: {e}")))?;
        let info = adapter.get_info();
        let adapter_name = if info.name.is_empty() {
            format!("{:?}", info.backend)
        } else {
            info.name
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .map_err(|e| JsValue::from_str(&format!("request_device failed: {e}")))?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Bgra8Unorm
                )
            })
            .unwrap_or(wgpu::TextureFormat::Rgba8Unorm);

        // Prefer premultiplied alpha so transparent subtitles composite cleanly over
        // HTML5 <video> or styled backdrops without blacking out the canvas.
        let alpha_mode = [
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
            wgpu::CompositeAlphaMode::Auto,
        ]
        .into_iter()
        .find(|m| caps.alpha_modes.contains(m))
        .or_else(|| caps.alpha_modes.first().copied())
        .unwrap_or(wgpu::CompositeAlphaMode::Auto);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: self.width.max(1),
            height: self.height.max(1),
            present_mode: caps
                .present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo),
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&device, &config);
        let compositor = GpuCompositor::new(&device, format)
            .map_err(|e| JsValue::from_str(&format!("GpuCompositor::new failed: {e}")))?;

        self.gpu = Some(WebGpuState {
            surface,
            device,
            queue,
            config,
            compositor,
            adapter_name,
        });
        Ok(())
    }

    /// Returns `true` when the WebGPU backend is initialized and active.
    pub fn has_webgpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// Render a single frame via WebGPU (`render_gpu_frame_vector` + `GpuCompositor`).
    pub fn render_webgpu(&mut self, now_ms: f64) -> Result<(), JsValue> {
        let gpu = self
            .gpu
            .as_mut()
            .ok_or_else(|| JsValue::from_str("WebGPU not initialized"))?;
        let layers = self
            .renderer
            .render_gpu_frame_vector(&self.lib, &self.track, now_ms as i64);
        self.last_layers = layers.len();
        let frame = match gpu.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            other => {
                return Err(JsValue::from_str(&format!(
                    "get_current_texture failed: {other:?}"
                )));
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        gpu.compositor
            .composite_frame_to_view(
                &gpu.device,
                &gpu.queue,
                &view,
                gpu.config.width,
                gpu.config.height,
                &layers,
                wgpu::Color::TRANSPARENT,
            )
            .map_err(|e| JsValue::from_str(&format!("composite_frame_to_view failed: {e}")))?;
        gpu.queue.present(frame);
        Ok(())
    }

    /// CPU fallback: render a frame into an RGBA byte buffer (straight alpha) for Canvas2D.
    pub fn render_to_rgba(&mut self, now_ms: f64) -> Vec<u8> {
        self.rgba.fill(0);
        let (images, _) = self
            .renderer
            .render_frame(&self.lib, &self.track, now_ms as i64);
        self.last_layers = images.len();
        let fw = self.width as i32;
        let fh = self.height as i32;
        let frame_w = self.width as usize;

        for img in images {
            let sr = ((img.color >> 24) & 0xFF) as u32;
            let sg = ((img.color >> 16) & 0xFF) as u32;
            let sb = ((img.color >> 8) & 0xFF) as u32;
            let color_a = 255u32.saturating_sub(img.color & 0xFF);
            if color_a == 0 || img.w == 0 || img.h == 0 {
                continue;
            }
            let x0 = (-img.x).max(0) as usize;
            let y0 = (-img.y).max(0) as usize;
            let x1 = (fw - img.x).min(img.w as i32).max(0) as usize;
            let y1 = (fh - img.y).min(img.h as i32).max(0) as usize;
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            for row in y0..y1 {
                let src_row = row * img.stride;
                let dst_row = (img.y + row as i32) as usize * frame_w;
                for col in x0..x1 {
                    let mask = img.alpha[src_row + col] as u32;
                    if mask == 0 {
                        continue;
                    }
                    let sa = (mask * color_a + 127) / 255;
                    if sa == 0 {
                        continue;
                    }
                    let off = (dst_row + (img.x + col as i32) as usize) * 4;
                    let da = self.rgba[off + 3] as u32;
                    if da == 0 || sa == 255 {
                        self.rgba[off] = sr as u8;
                        self.rgba[off + 1] = sg as u8;
                        self.rgba[off + 2] = sb as u8;
                        self.rgba[off + 3] = sa as u8;
                    } else {
                        let inv_sa = 255 - sa;
                        let da_scaled = (da * inv_sa + 127) / 255;
                        let out_a = (sa + da_scaled).min(255);
                        if out_a > 0 {
                            let half = out_a / 2;
                            self.rgba[off] =
                                ((sr * sa + self.rgba[off] as u32 * da_scaled + half) / out_a)
                                    .min(255) as u8;
                            self.rgba[off + 1] =
                                ((sg * sa + self.rgba[off + 1] as u32 * da_scaled + half) / out_a)
                                    .min(255) as u8;
                            self.rgba[off + 2] =
                                ((sb * sa + self.rgba[off + 2] as u32 * da_scaled + half) / out_a)
                                    .min(255) as u8;
                            self.rgba[off + 3] = out_a as u8;
                        }
                    }
                }
            }
        }
        self.rgba.clone()
    }
}
