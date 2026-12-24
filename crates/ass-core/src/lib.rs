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

pub use fonts::{FontId, Library};
pub use parser::{EventData, ParsedTrack, ScriptInfo, StyleData, TrackPriv};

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
    pub outline_cache_bytes: usize,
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
            outline_cache_bytes: 16 * 1024 * 1024,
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
    pub alpha: Vec<u8>,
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
        let caches = cache::RenderCaches::new(cfg.outline_cache_bytes, cfg.glyph_cache_bytes);
        Self {
            cfg,
            last_images: Vec::new(),
            caches,
        }
    }

    pub fn set_config(&mut self, cfg: RenderConfig) {
        self.caches
            .set_limits(cfg.outline_cache_bytes, cfg.glyph_cache_bytes);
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
            Some(d)
        } else {
            None
        };

        let layout_frame = layout::layout_frame(lib, track, &self.cfg, now_ms);
        if self.cfg.cache_enabled {
            let mut images = Vec::new();
            for ev in &layout_frame.events {
                if ev.opacity <= 0.0 {
                    continue;
                }
                let ev_key = hash_positioned_event(lib.font_generation, &self.cfg, ev);
                if let Some(cached) = self.caches.bitmaps.get(&ev_key) {
                    images.extend(cached.iter().cloned());
                } else {
                    let mut single = Vec::new();
                    raster::rasterize_single_event(
                        lib,
                        ev,
                        &track.fonts,
                        &self.cfg,
                        Some(&mut self.caches.outlines),
                        &mut single,
                    );
                    let bytes: usize = single.iter().map(|i| i.alpha.len() + 64).sum();
                    images.extend(single.iter().cloned());
                    self.caches.bitmaps.insert(ev_key, single, bytes);
                }
            }
            self.last_images = images;
            self.caches.last_digest = digest;
        } else {
            self.last_images =
                raster::rasterize_frame(lib, &layout_frame, &track.fonts, &self.cfg);
            self.caches.last_digest = None;
        }
        (&self.last_images, ChangeKind::Content)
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
    ev.glyphs.len().hash(&mut h);
    for g in &ev.glyphs {
        g.font_id.hash(&mut h);
        g.glyph_id.hash(&mut h);
        g.x_px.to_bits().hash(&mut h);
        g.y_px.to_bits().hash(&mut h);
        g.size_px.to_bits().hash(&mut h);
        g.fill_color.hash(&mut h);
        g.secondary_color.hash(&mut h);
        g.outline_color.hash(&mut h);
        g.shadow_color.hash(&mut h);
        g.bord_x_px.to_bits().hash(&mut h);
        g.bord_y_px.to_bits().hash(&mut h);
        g.blur_x_px.to_bits().hash(&mut h);
        g.karaoke_prog.to_bits().hash(&mut h);
        g.frx.to_bits().hash(&mut h);
        g.fry.to_bits().hash(&mut h);
        g.frz.to_bits().hash(&mut h);
        g.fax.to_bits().hash(&mut h);
    }
    ev.drawings.len().hash(&mut h);
    for d in &ev.drawings {
        d.commands.hash(&mut h);
        d.x_px.to_bits().hash(&mut h);
        d.y_px.to_bits().hash(&mut h);
        d.scale_x.to_bits().hash(&mut h);
        d.scale_y.to_bits().hash(&mut h);
        d.fill_color.hash(&mut h);
        d.outline_color.hash(&mut h);
        d.blur_x_px.to_bits().hash(&mut h);
    }
    ev.line_boxes.len().hash(&mut h);
    for lb in &ev.line_boxes {
        lb.x.to_bits().hash(&mut h);
        lb.y_top.to_bits().hash(&mut h);
        lb.width.to_bits().hash(&mut h);
        lb.height.to_bits().hash(&mut h);
        lb.box_color.hash(&mut h);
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
                ..
            } => {
                2u8.hash(&mut h);
                inverse.hash(&mut h);
                scale.hash(&mut h);
                commands.hash(&mut h);
            }
        }
    }
    h.finish()
}
