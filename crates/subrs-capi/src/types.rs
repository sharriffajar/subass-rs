//! Exact `#[repr(C)]` ABI definitions matching `libass 0.17.x` (`ass.h` and `ass_types.h`).

#![allow(non_camel_case_types, non_snake_case)]

use std::ffi::{c_char, c_double, c_int, c_longlong, c_uchar, c_void};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};

use subrs_core::{Library, RenderConfig, Renderer};

pub const LIBASS_VERSION: c_int = 0x0170_1000;

pub const IMAGE_TYPE_CHARACTER: c_int = 0;
pub const IMAGE_TYPE_OUTLINE: c_int = 1;
pub const IMAGE_TYPE_SHADOW: c_int = 2;

pub const TRACK_TYPE_UNKNOWN: c_int = 0;
pub const TRACK_TYPE_ASS: c_int = 1;
pub const TRACK_TYPE_SSA: c_int = 2;

/// Opaque library handle (`Send + Sync` interior state behind `Arc<RwLock<Library>>`).
pub struct ASS_Library {
    pub inner: Arc<RwLock<Library>>,
    pub style_overrides: RwLock<Vec<String>>,
    pub extract_fonts: AtomicBool,
}

/// Opaque renderer handle (`!Sync`, one thread per renderer).
pub struct ASS_Renderer {
    pub lib: Arc<RwLock<Library>>,
    pub cfg: RenderConfig,
    pub renderer: Renderer,
    pub images: Vec<ASS_Image>,
}

/// Public C ABI `ASS_Image` node (1 byte per pixel alpha coverage, `color = 0xRRGGBBAA` inverted alpha).
#[repr(C)]
pub struct ASS_Image {
    pub w: c_int,
    pub h: c_int,
    pub stride: c_int,
    pub bitmap: *mut c_uchar,
    pub color: u32,
    pub dst_x: c_int,
    pub dst_y: c_int,
    pub next: *mut ASS_Image,
    pub type_: c_int,
}

/// Public C ABI `ASS_Style`.
#[repr(C)]
pub struct ASS_Style {
    pub Name: *mut c_char,
    pub FontName: *mut c_char,
    pub FontSize: c_double,
    pub PrimaryColour: u32,
    pub SecondaryColour: u32,
    pub OutlineColour: u32,
    pub BackColour: u32,
    pub Bold: c_int,
    pub Italic: c_int,
    pub Underline: c_int,
    pub StrikeOut: c_int,
    pub ScaleX: c_double,
    pub ScaleY: c_double,
    pub Spacing: c_double,
    pub Angle: c_double,
    pub BorderStyle: c_int,
    pub Outline: c_double,
    pub Shadow: c_double,
    pub Alignment: c_int,
    pub MarginL: c_int,
    pub MarginR: c_int,
    pub MarginV: c_int,
    pub Encoding: c_int,
    pub treat_fontname_as_pattern: c_int,
    pub Blur: c_double,
    pub Justify: c_int,
}

/// Public C ABI `ASS_Event`.
#[repr(C)]
pub struct ASS_Event {
    pub Start: c_longlong,
    pub Duration: c_longlong,
    pub ReadOrder: c_int,
    pub Layer: c_int,
    pub Style: c_int,
    pub Name: *mut c_char,
    pub MarginL: c_int,
    pub MarginR: c_int,
    pub MarginV: c_int,
    pub Effect: *mut c_char,
    pub Text: *mut c_char,
    pub render_priv: *mut c_void,
}

/// Public C ABI `ASS_Track` (single source of truth for styles/events/header fields).
#[repr(C)]
pub struct ASS_Track {
    pub n_styles: c_int,
    pub max_styles: c_int,
    pub n_events: c_int,
    pub max_events: c_int,
    pub styles: *mut ASS_Style,
    pub events: *mut ASS_Event,
    pub style_format: *mut c_char,
    pub event_format: *mut c_char,
    pub track_type: c_int,
    pub PlayResX: c_int,
    pub PlayResY: c_int,
    pub Timer: c_double,
    pub WrapStyle: c_int,
    pub ScaledBorderAndShadow: c_int,
    pub Kerning: c_int,
    pub Language: *mut c_char,
    pub YCbCrMatrix: c_int,
    pub default_style: c_int,
    pub name: *mut c_char,
    pub library: *mut ASS_Library,
    pub parser_priv: *mut c_void,
    pub LayoutResX: c_int,
    pub LayoutResY: c_int,
}
