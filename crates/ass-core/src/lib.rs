#![forbid(unsafe_code)]

//! Pure-Rust ASS subtitle engine (`parser`, `fonts`, `layout`, `raster`).
//!
//! No `unsafe` code and no links to C text/shaping libraries (`FreeType`,
//! `HarfBuzz`, `FriBidi`, `Fontconfig`).

pub mod fonts;
pub mod layout;
pub mod parser;
pub mod raster;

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

/// Stateful CPU subtitle renderer.
pub struct Renderer {
    cfg: RenderConfig,
    last_images: Vec<RenderedImage>,
}

impl Renderer {
    pub fn new(cfg: RenderConfig) -> Self {
        Self {
            cfg,
            last_images: Vec::new(),
        }
    }

    pub fn set_config(&mut self, cfg: RenderConfig) {
        self.cfg = cfg;
    }

    pub fn config(&self) -> &RenderConfig {
        &self.cfg
    }

    pub fn render_frame(
        &mut self,
        lib: &Library,
        track: &ParsedTrack,
        now_ms: i64,
    ) -> (&[RenderedImage], ChangeKind) {
        let layout_frame = layout::layout_frame(lib, track, &self.cfg, now_ms);
        self.last_images = raster::rasterize_frame(lib, &layout_frame, &track.fonts, &self.cfg);
        (&self.last_images, ChangeKind::Content)
    }
}
