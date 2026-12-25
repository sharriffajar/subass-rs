#![forbid(unsafe_code)]

//! Pure-Rust ASS subtitle engine (`parser`, `fonts`, `layout`, `raster`).
//!
//! No `unsafe` code and no links to C text/shaping libraries (`FreeType`,
//! `HarfBuzz`, `FriBidi`, `Fontconfig`).

pub mod cache;
pub mod fonts;
pub mod layout;
pub mod parser;
pub mod raster;

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

pub use fonts::{FontId, Library};
pub use parser::{EventData, ParsedTrack, ScriptInfo, StyleData, TrackPriv};
pub use raster::gpu::{
    GpuEffectLayer, GpuLayer, GpuRectClip, GpuSweep, GpuVectorFill, flatten_bezpath_to_segments,
    flatten_bezpath_to_stroke_segments,
};

/// Configuration for creating a [`Library`] font store.
#[derive(Debug, Clone)]
pub struct LibraryConfig {
    pub scan_system_fonts: bool,
    pub extra_font_dirs: Vec<PathBuf>,
    pub max_os_font_bytes: usize,
    pub max_mem_font_bytes: usize,
}

impl Default for LibraryConfig {
    fn default() -> Self {
        Self {
            scan_system_fonts: true,
            extra_font_dirs: Vec::new(),
            max_os_font_bytes: 64 * 1024 * 1024,
            max_mem_font_bytes: 256 * 1024 * 1024,
        }
    }
}

/// Active aspect-ratio source configured on the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AspectMode {
    #[default]
    Default,
    PixelAspect,
    Ratio,
}

/// Screen margins in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Margins {
    pub top: i32,
    pub bottom: i32,
    pub left: i32,
    pub right: i32,
}

/// Renderer configuration mirroring `libass` setter calls.
#[derive(Debug, Clone)]
pub struct RenderConfig {
    pub frame_w: u32,
    pub frame_h: u32,
    pub storage_w: u32,
    pub storage_h: u32,
    pub par: f32,
    pub dar: f32,
    pub sar: f32,
    pub aspect_mode: AspectMode,
    pub font_scale: f32,
    pub line_spacing: f32,
    pub line_position: f64,
    pub margins: Margins,
    pub use_margins: bool,
    pub cache_enabled: bool,
    pub glyph_cache_bytes: usize,
    pub glyph_cache_max_entries: usize,
    pub outline_cache_bytes: usize,
    /// Default fallback font family configured via `ass_set_fonts`.
    pub default_family: Option<String>,
    /// Default fallback font file configured via `ass_set_fonts`.
    pub default_font: Option<String>,
    /// User style for libass selective style overrides.
    pub selective_style_override: Option<StyleData>,
    /// `ASS_OverrideBits` bitmask enabling selective style overrides.
    pub selective_override_bits: i32,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            frame_w: 0,
            frame_h: 0,
            storage_w: 0,
            storage_h: 0,
            par: 1.0,
            dar: 0.0,
            sar: 0.0,
            aspect_mode: AspectMode::Default,
            font_scale: 1.0,
            line_spacing: 0.0,
            line_position: 0.0,
            margins: Margins::default(),
            use_margins: false,
            cache_enabled: true,
            glyph_cache_bytes: 32 * 1024 * 1024,
            glyph_cache_max_entries: 0,
            outline_cache_bytes: 16 * 1024 * 1024,
            default_family: None,
            default_font: None,
            selective_style_override: None,
            selective_override_bits: 0,
        }
    }
}

/// Layer type matching upstream `libass` `IMAGE_TYPE_*` constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ImageKind {
    Character = 0,
    Outline = 1,
    Shadow = 2,
}

/// Output alpha-mask layer matching the `ASS_Image` contract.
///
/// `alpha` stores 1 byte per pixel (8-bit coverage `0..=255`).
/// `color` is packed `0xRRGGBBAA` with inverted alpha (`0x00` = opaque, `0xFF` = transparent).
#[derive(Debug, Clone)]
pub struct RenderedImage {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub stride: usize,
    /// Shared coverage buffer so cached layers can be cloned without copying pixels.
    pub alpha: Arc<Vec<u8>>,
    pub color: u32,
    pub kind: ImageKind,
}

/// `detect_change` values returned by [`Renderer::render_frame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ChangeKind {
    Unchanged = 0,
    Content = 2,
}

/// Stateful CPU subtitle renderer with pre-layout change detection and bounded LRU caches.
pub struct Renderer {
    cfg: RenderConfig,
    last_images: Vec<RenderedImage>,
    caches: cache::RenderCaches,
}

impl Renderer {
    pub fn new(cfg: RenderConfig) -> Self {
        let caches = cache::RenderCaches::new(
            cfg.outline_cache_bytes,
            cfg.glyph_cache_bytes,
            cfg.glyph_cache_max_entries,
        );
        Self {
            cfg,
            last_images: Vec::new(),
            caches,
        }
    }

    pub fn set_config(&mut self, cfg: RenderConfig) {
        self.caches.set_limits(
            cfg.outline_cache_bytes,
            cfg.glyph_cache_bytes,
            cfg.glyph_cache_max_entries,
        );
        if !cfg.cache_enabled {
            self.caches.clear();
        } else {
            self.caches.last_digest = None;
        }
        self.cfg = cfg;
    }

    pub fn config(&self) -> &RenderConfig {
        &self.cfg
    }

    pub fn clear_caches(&mut self) {
        self.caches.clear();
    }

    pub fn render_frame(
        &mut self,
        lib: &Library,
        track: &ParsedTrack,
        now_ms: i64,
    ) -> (&[RenderedImage], ChangeKind) {
        self.caches.sync_generation(lib.font_generation);
        let digest = if self.cfg.cache_enabled {
            let d = cache::compute_frame_digest(lib.font_generation, &self.cfg, track, now_ms);
            if self.caches.last_digest == Some(d) {
                return (&self.last_images, ChangeKind::Unchanged);
            }
            if let Some(cached) = self.caches.composites.get(&d) {
                self.last_images = cached.clone();
                self.caches.last_digest = Some(d);
                return (&self.last_images, ChangeKind::Content);
            }
            Some(d)
        } else {
            None
        };

        let layout_frame = if self.cfg.cache_enabled {
            layout::layout_frame_cached(lib, track, &self.cfg, now_ms, &mut self.caches.layouts)
        } else {
            layout::layout_frame(lib, track, &self.cfg, now_ms)
        };
        if self.cfg.cache_enabled {
            let mut images = Vec::new();
            for ev in &layout_frame.events {
                if ev.opacity <= 0.0 {
                    continue;
                }
                if ev.time_varying {
                    let caches = &mut self.caches;
                    raster::rasterize_single_event(
                        lib,
                        ev,
                        &track.fonts,
                        &self.cfg,
                        Some(&mut caches.outlines),
                        Some(&mut caches.glyphs),
                        &mut images,
                    );
                    continue;
                }
                let ev_key = hash_positioned_event(lib.font_generation, &self.cfg, ev);
                if let Some(cached) = self.caches.bitmaps.get(&ev_key) {
                    images.extend(cached.iter().cloned());
                } else {
                    let mut single = Vec::new();
                    let caches = &mut self.caches;
                    raster::rasterize_single_event(
                        lib,
                        ev,
                        &track.fonts,
                        &self.cfg,
                        Some(&mut caches.outlines),
                        Some(&mut caches.glyphs),
                        &mut single,
                    );
                    let bytes: usize = single.iter().map(|i| i.alpha.len() + 64).sum();
                    images.extend(single.iter().cloned());
                    self.caches.bitmaps.insert(ev_key, single, bytes);
                }
            }
            if let Some(d) = digest {
                let bytes: usize = images.iter().map(|i| i.alpha.len() + 64).sum();
                if bytes > 0 {
                    self.caches.composites.insert(d, images.clone(), bytes);
                }
            }
            self.last_images = images;
            self.caches.last_digest = digest;
        } else {
            self.last_images = raster::rasterize_frame(lib, &layout_frame, &track.fonts, &self.cfg);
            self.caches.last_digest = None;
        }
        (&self.last_images, ChangeKind::Content)
    }

    /// Lay out and rasterize the current frame into GPU-ready layers.
    ///
    /// Events without blur/shadow reuse the regular glyph/event caches and yield
    /// [`GpuLayer::Image`] layers. Events with `\be`, `\blur`, or `\shad` yield
    /// [`GpuLayer::Effect`] layers whose blur/shadow/clip/opacity are applied by
    /// `subrs-gpu`. `BorderStyle = 3` line-box masks and partially swept karaoke
    /// (`\kf`/`\K`) are also emitted as effect layers; blur and sweep splitting run on
    /// the GPU.
    pub fn render_gpu_frame(
        &mut self,
        lib: &Library,
        track: &ParsedTrack,
        now_ms: i64,
    ) -> Vec<GpuLayer> {
        self.render_gpu_frame_inner(lib, track, now_ms, false)
    }

    /// Lay out and rasterize the current frame into GPU-ready layers, emitting flattened
    /// `source_segments` for uncached character fills and karaoke sweeps so `subrs-gpu`
    /// rasterizes them directly on the GPU via `VectorFillRasterizer`.
    pub fn render_gpu_frame_vector(
        &mut self,
        lib: &Library,
        track: &ParsedTrack,
        now_ms: i64,
    ) -> Vec<GpuLayer> {
        self.render_gpu_frame_inner(lib, track, now_ms, true)
    }

    fn render_gpu_frame_inner(
        &mut self,
        lib: &Library,
        track: &ParsedTrack,
        now_ms: i64,
        use_vector_fills: bool,
    ) -> Vec<GpuLayer> {
        self.caches.sync_generation(lib.font_generation);
        let layout_frame = if self.cfg.cache_enabled {
            layout::layout_frame_cached(lib, track, &self.cfg, now_ms, &mut self.caches.layouts)
        } else {
            layout::layout_frame(lib, track, &self.cfg, now_ms)
        };
        let mut layers = Vec::new();
        for ev in &layout_frame.events {
            if ev.opacity <= 0.0 {
                continue;
            }
            if raster::gpu::event_has_gpu_effects(ev) {
                let cache_enabled = self.cfg.cache_enabled;
                let raster_fn = if use_vector_fills {
                    raster::gpu::rasterize_event_gpu_vector
                } else {
                    raster::gpu::rasterize_event_gpu
                };
                raster_fn(
                    lib,
                    ev,
                    &track.fonts,
                    &self.cfg,
                    if cache_enabled {
                        Some(&mut self.caches.outlines)
                    } else {
                        None
                    },
                    if cache_enabled {
                        Some(&mut self.caches.glyphs)
                    } else {
                        None
                    },
                    &mut layers,
                );
            } else if self.cfg.cache_enabled && !ev.time_varying {
                let ev_key = hash_positioned_event(lib.font_generation, &self.cfg, ev);
                if let Some(cached) = self.caches.bitmaps.get(&ev_key) {
                    layers.extend(cached.iter().cloned().map(GpuLayer::Image));
                } else {
                    let mut single = Vec::new();
                    let caches = &mut self.caches;
                    raster::rasterize_single_event(
                        lib,
                        ev,
                        &track.fonts,
                        &self.cfg,
                        Some(&mut caches.outlines),
                        Some(&mut caches.glyphs),
                        &mut single,
                    );
                    let bytes: usize = single.iter().map(|i| i.alpha.len() + 64).sum();
                    layers.extend(single.iter().cloned().map(GpuLayer::Image));
                    self.caches.bitmaps.insert(ev_key, single, bytes);
                }
            } else {
                let mut single = Vec::new();
                let cache_enabled = self.cfg.cache_enabled;
                let caches = &mut self.caches;
                raster::rasterize_single_event(
                    lib,
                    ev,
                    &track.fonts,
                    &self.cfg,
                    if cache_enabled {
                        Some(&mut caches.outlines)
                    } else {
                        None
                    },
                    if cache_enabled {
                        Some(&mut caches.glyphs)
                    } else {
                        None
                    },
                    &mut single,
                );
                layers.extend(single.into_iter().map(GpuLayer::Image));
            }
        }
        layers
    }
}

fn hash_positioned_event(
    font_generation: u64,
    cfg: &RenderConfig,
    ev: &layout::PositionedEvent,
) -> u64 {
    let mut h = cache::FxHasher64::default();
    font_generation.hash(&mut h);
    cfg.frame_w.hash(&mut h);
    cfg.frame_h.hash(&mut h);
    ev.opacity.to_bits().hash(&mut h);
    ev.org_x.to_bits().hash(&mut h);
    ev.org_y.to_bits().hash(&mut h);
    ev.z_cam.to_bits().hash(&mut h);
    ev.near_plane.to_bits().hash(&mut h);
    ev.est_scale.to_bits().hash(&mut h);
    ev.glyphs.len().hash(&mut h);
    for g in &ev.glyphs {
        g.font_id.hash(&mut h);
        g.glyph_id.hash(&mut h);
        g.x_px.to_bits().hash(&mut h);
        g.y_px.to_bits().hash(&mut h);
        g.size_px.to_bits().hash(&mut h);
        g.scale_x.to_bits().hash(&mut h);
        g.scale_y.to_bits().hash(&mut h);
        g.faux_bold.hash(&mut h);
        g.faux_italic.hash(&mut h);
        g.fill_color.hash(&mut h);
        g.secondary_color.hash(&mut h);
        g.outline_color.hash(&mut h);
        g.shadow_color.hash(&mut h);
        g.bord_x_px.to_bits().hash(&mut h);
        g.bord_y_px.to_bits().hash(&mut h);
        g.shad_x_px.to_bits().hash(&mut h);
        g.shad_y_px.to_bits().hash(&mut h);
        g.be.hash(&mut h);
        g.blur_x_px.to_bits().hash(&mut h);
        g.blur_y_px.to_bits().hash(&mut h);
        g.frx.to_bits().hash(&mut h);
        g.fry.to_bits().hash(&mut h);
        g.frz.to_bits().hash(&mut h);
        g.fax.to_bits().hash(&mut h);
        g.fay.to_bits().hash(&mut h);
        g.border_style.hash(&mut h);
        g.underline.hash(&mut h);
        g.strike_out.hash(&mut h);
        g.adv_px.to_bits().hash(&mut h);
        g.glyph_adv_px.to_bits().hash(&mut h);
        g.asc_px.to_bits().hash(&mut h);
        g.desc_px.to_bits().hash(&mut h);
        g.karaoke_prog.to_bits().hash(&mut h);
        g.karaoke_rtl.hash(&mut h);
        g.karaoke_x0.to_bits().hash(&mut h);
        g.karaoke_x1.to_bits().hash(&mut h);
    }
    ev.drawings.len().hash(&mut h);
    for d in &ev.drawings {
        d.commands.hash(&mut h);
        d.x_px.to_bits().hash(&mut h);
        d.y_px.to_bits().hash(&mut h);
        d.scale_x.to_bits().hash(&mut h);
        d.scale_y.to_bits().hash(&mut h);
        d.y_offset_px.to_bits().hash(&mut h);
        d.asc_px.to_bits().hash(&mut h);
        d.fill_color.hash(&mut h);
        d.outline_color.hash(&mut h);
        d.shadow_color.hash(&mut h);
        d.bord_x_px.to_bits().hash(&mut h);
        d.bord_y_px.to_bits().hash(&mut h);
        d.shad_x_px.to_bits().hash(&mut h);
        d.shad_y_px.to_bits().hash(&mut h);
        d.be.hash(&mut h);
        d.blur_x_px.to_bits().hash(&mut h);
        d.blur_y_px.to_bits().hash(&mut h);
        d.frx.to_bits().hash(&mut h);
        d.fry.to_bits().hash(&mut h);
        d.frz.to_bits().hash(&mut h);
        d.fax.to_bits().hash(&mut h);
        d.fay.to_bits().hash(&mut h);
        d.border_style.hash(&mut h);
    }
    ev.line_boxes.len().hash(&mut h);
    for lb in &ev.line_boxes {
        lb.x.to_bits().hash(&mut h);
        lb.y_top.to_bits().hash(&mut h);
        lb.width.to_bits().hash(&mut h);
        lb.height.to_bits().hash(&mut h);
        lb.pad_x.to_bits().hash(&mut h);
        lb.pad_y.to_bits().hash(&mut h);
        lb.box_color.hash(&mut h);
        lb.shadow_color.hash(&mut h);
        lb.shad_x_px.to_bits().hash(&mut h);
        lb.shad_y_px.to_bits().hash(&mut h);
        lb.be.hash(&mut h);
        lb.blur_x_px.to_bits().hash(&mut h);
        lb.blur_y_px.to_bits().hash(&mut h);
    }
    if let Some(clip) = &ev.clip {
        match clip {
            raster::clip::EventClip::Rect {
                inverse,
                x1,
                y1,
                x2,
                y2,
            } => {
                1u8.hash(&mut h);
                inverse.hash(&mut h);
                x1.to_bits().hash(&mut h);
                y1.to_bits().hash(&mut h);
                x2.to_bits().hash(&mut h);
                y2.to_bits().hash(&mut h);
            }
            raster::clip::EventClip::Vector {
                inverse,
                scale,
                commands,
                scale_x,
                scale_y,
            } => {
                2u8.hash(&mut h);
                inverse.hash(&mut h);
                scale.hash(&mut h);
                commands.hash(&mut h);
                scale_x.to_bits().hash(&mut h);
                scale_y.to_bits().hash(&mut h);
            }
        }
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_script;

    type ImageSnapshot = (i32, i32, u32, u32, usize, u32, i32, Vec<u8>);

    fn snapshot(
        renderer: &mut Renderer,
        lib: &Library,
        track: &ParsedTrack,
        t: i64,
    ) -> Vec<ImageSnapshot> {
        let (imgs, _) = renderer.render_frame(lib, track, t);
        imgs.iter()
            .map(|i| {
                (
                    i.x,
                    i.y,
                    i.w,
                    i.h,
                    i.stride,
                    i.color,
                    i.kind as i32,
                    i.alpha.to_vec(),
                )
            })
            .collect()
    }

    fn composite_layers(w: u32, h: u32, layers: &[RenderedImage]) -> Vec<u8> {
        let mut out = vec![0u8; (w * h * 4) as usize];
        for layer in layers {
            let sr = ((layer.color >> 24) & 0xFF) as f32;
            let sg = ((layer.color >> 16) & 0xFF) as f32;
            let sb = ((layer.color >> 8) & 0xFF) as f32;
            let sa_base = (255 - (layer.color & 0xFF)) as f32 / 255.0;
            if sa_base <= 0.0 {
                continue;
            }
            for row in 0..layer.h {
                let dy = layer.y + row as i32;
                if dy < 0 || dy >= h as i32 {
                    continue;
                }
                for col in 0..layer.w {
                    let dx = layer.x + col as i32;
                    if dx < 0 || dx >= w as i32 {
                        continue;
                    }
                    let mask =
                        layer.alpha[row as usize * layer.stride + col as usize] as f32 / 255.0;
                    let sa = mask * sa_base;
                    if sa <= 0.0 {
                        continue;
                    }
                    let idx = (dy as u32 * w + dx as u32) as usize * 4;
                    let da = out[idx + 3] as f32 / 255.0;
                    let out_a = sa + da * (1.0 - sa);
                    if out_a > 0.0 {
                        for (c, sc) in [sr, sg, sb].into_iter().enumerate() {
                            let dc = out[idx + c] as f32;
                            out[idx + c] = ((sc * sa + dc * da * (1.0 - sa)) / out_a)
                                .round()
                                .clamp(0.0, 255.0) as u8;
                        }
                        out[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        out
    }

    fn assert_composites_close(cached: &[u8], uncached: &[u8]) {
        assert_eq!(cached.len(), uncached.len());
        let mut max_diff = 0i32;
        let mut sum_diff = 0u64;
        let mut differing = 0u64;
        for (&c, &u) in cached.iter().zip(uncached) {
            let d = (c as i32 - u as i32).abs();
            max_diff = max_diff.max(d);
            sum_diff += d as u64;
            if d > 0 {
                differing += 1;
            }
        }
        let mean_diff = sum_diff as f64 / cached.len() as f64;
        assert!(
            mean_diff < 0.05 && max_diff <= 128 && differing * 1000 <= cached.len() as u64,
            "cached/uncached composites diverged: mean={mean_diff:.5} max={max_diff} differing={differing}/{}",
            cached.len()
        );
    }

    #[test]
    fn animated_event_cache_matches_uncached_output() {
        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fonts"),
            ],
            ..Default::default()
        });
        let script = "[Script Info]\nPlayResX: 640\nPlayResY: 480\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(120,200)\\be0\\t(0,1000,\\be8)}I\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(240,200)\\fscy100\\t(0,1000,\\fscy300)}I\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(360,200)\\shad0\\bord2\\t(0,1000,\\shad20)}I\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(480,320)\\shad0\\bord2\\t(0,1000,\\shad20\\fay0.6)}I\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an7\\pos(40,300)\\shad0\\bord2\\p1}m 0 0 l 60 0 60 60 0 60{\\p0}\n";
        let track = parse_script(script.as_bytes());

        let run = |cache: bool| {
            let cfg = RenderConfig {
                frame_w: 640,
                frame_h: 480,
                cache_enabled: cache,
                ..Default::default()
            };
            let mut renderer = Renderer::new(cfg);
            (
                snapshot(&mut renderer, &lib, &track, 10),
                snapshot(&mut renderer, &lib, &track, 900),
            )
        };

        let (uncached_early, uncached_late) = run(false);
        let (cached_early, cached_late) = run(true);
        assert!(
            !uncached_early.is_empty(),
            "fixture must render at least one layer"
        );
        assert_ne!(
            uncached_early, uncached_late,
            "animation must change the frame"
        );
        type LayerSnap = (i32, i32, u32, u32, usize, u32, i32, Vec<u8>);
        let assert_snapshots_close = |cached: &[LayerSnap], uncached: &[LayerSnap], label: &str| {
            assert_eq!(cached.len(), uncached.len(), "{label}: layer count mismatch");
            for (i, (c, u)) in cached.iter().zip(uncached).enumerate() {
                assert_eq!(
                    (c.0, c.1, c.2, c.3, c.4, c.5, c.6),
                    (u.0, u.1, u.2, u.3, u.4, u.5, u.6),
                    "{label}: layer {i} metadata mismatch"
                );
                assert_eq!(c.7.len(), u.7.len(), "{label}: layer {i} alpha len mismatch");
                let max_d = c.7.iter().zip(&u.7).map(|(&a, &b)| a.abs_diff(b)).max().unwrap_or(0);
                assert!(
                    max_d <= 1,
                    "{label}: layer {i} max pixel diff {max_d} > 1"
                );
            }
        };
        assert_snapshots_close(&cached_early, &uncached_early, "early");
        assert_snapshots_close(&cached_late, &uncached_late, "late");
    }

    #[test]
    fn glyph_cache_animated_dialogue_matches_uncached_pixels() {
        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fonts"),
            ],
            ..Default::default()
        });
        let script = "[Script Info]\nPlayResX: 640\nPlayResY: 480\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(120,200)\\fad(500,500)\\t(0,2000,\\c&H00A0FF&)}Hello\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(300,300)\\kf100}Hi {\\kf100}there\n";
        let track = parse_script(script.as_bytes());
        let run = |cache: bool| -> (Vec<Vec<RenderedImage>>, usize, usize) {
            let mut renderer = Renderer::new(RenderConfig {
                frame_w: 640,
                frame_h: 480,
                cache_enabled: cache,
                ..Default::default()
            });
            let frames = [100i64, 700, 1400]
                .into_iter()
                .map(|t| {
                    let (imgs, _) = renderer.render_frame(&lib, &track, t);
                    imgs.to_vec()
                })
                .collect();
            (
                frames,
                renderer.caches.glyphs.used_bytes(),
                renderer.caches.layouts.used_bytes(),
            )
        };
        let (uncached, uncached_glyph_bytes, uncached_layout_bytes) = run(false);
        let (cached, cached_glyph_bytes, cached_layout_bytes) = run(true);
        assert_eq!(
            uncached_glyph_bytes, 0,
            "--no-cache must not populate caches"
        );
        assert_eq!(
            uncached_layout_bytes, 0,
            "--no-cache must not populate layout cache"
        );
        assert!(cached_glyph_bytes > 0, "glyph cache must be populated");
        assert!(cached_layout_bytes > 0, "layout cache must be populated");
        assert!(!uncached[0].is_empty());
        let uncached_px: Vec<Vec<u8>> = uncached
            .iter()
            .map(|f| composite_layers(640, 480, f))
            .collect();
        let cached_px: Vec<Vec<u8>> = cached
            .iter()
            .map(|f| composite_layers(640, 480, f))
            .collect();
        assert_ne!(uncached_px[0], uncached_px[1]);
        assert_ne!(uncached_px[1], uncached_px[2]);
        for (c, u) in cached_px.iter().zip(&uncached_px) {
            assert_composites_close(c, u);
        }
    }

    #[test]
    fn composite_cache_reuses_alternating_frames_and_respects_change_kind() {
        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fonts"),
            ],
            ..Default::default()
        });
        let script = "[Script Info]\nPlayResX: 640\nPlayResY: 480\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\fad(500,500)}Scrub\n";
        let track = parse_script(script.as_bytes());
        let mut renderer = Renderer::new(RenderConfig {
            frame_w: 640,
            frame_h: 480,
            cache_enabled: true,
            ..Default::default()
        });

        let (a1, ch_a1) = renderer.render_frame(&lib, &track, 100);
        let a1_px = composite_layers(640, 480, a1);
        assert_eq!(ch_a1, ChangeKind::Content);
        assert_eq!(renderer.caches.composites.len(), 1);

        let (_, ch_a_same) = renderer.render_frame(&lib, &track, 100);
        assert_eq!(ch_a_same, ChangeKind::Unchanged);

        let (b1, ch_b1) = renderer.render_frame(&lib, &track, 400);
        let b1_px = composite_layers(640, 480, b1);
        assert_eq!(ch_b1, ChangeKind::Content);
        assert_ne!(a1_px, b1_px);
        assert_eq!(renderer.caches.composites.len(), 2);

        // Switching back to frame A hits Tier 4 composite cache and reports Content change.
        let (a2, ch_a2) = renderer.render_frame(&lib, &track, 100);
        assert_eq!(ch_a2, ChangeKind::Content);
        assert_eq!(composite_layers(640, 480, a2), a1_px);
        assert_eq!(renderer.caches.composites.len(), 2);

        // Repeating frame A immediately uses the 1-frame digest fast path.
        let (_, ch_a3) = renderer.render_frame(&lib, &track, 100);
        assert_eq!(ch_a3, ChangeKind::Unchanged);

        renderer.clear_caches();
        assert_eq!(renderer.caches.composites.len(), 0);
    }
}
