//! Layout engine: override resolution, `\t`/`\move`/`\fad`/`\fade`,
//! PlayRes/LayoutRes/PAR scaling, OS/2 WinAscent/WinDescent metrics, UAX #9 levels ->
//! `harfrust` shaping -> logical `WrapStyle 0..3` wrap -> per-visual-line BiDi reorder,
//! `\p1` drawings, karaoke `\k`/`\kf`/`\K`, and `Collisions: Normal`.

pub mod anim;
pub mod bidi_wrap;
pub mod collision;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use kurbo::{BezPath, PathEl};
use read_fonts::TableProvider;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use unicode_bidi::BidiInfo;

use crate::cache::{FxHasher64, LayoutCache};
use crate::fonts::{FontId, Library};
use crate::parser::{
    ClipShape, KaraokeKind, OverrideTag, ParsedTrack, ScriptInfo, StyleData, TextSegment,
    ass_colour_to_rgba_u32, parse_text_runs,
};
use crate::raster::clip::EventClip;
use crate::raster::drawing::{DrawingOutline, parse_drawing_outline};
use crate::{AspectMode, RenderConfig};

use anim::{
    eval_fade_opacity, eval_karaoke_progress, eval_move, lerp_alpha_byte, lerp_ass_bgr, lerp_f64,
    transform_progress,
};
use bidi_wrap::{
    LogicalGlyph, annotate_break_opportunities_ext, reorder_visual_line, trim_ascii_spaces,
    trimmed_width_px, wrap_logical_lines,
};
use collision::{CollisionBox, resolve_collisions};

/// 26.6 fixed-point pixel coordinate (`1/64 px` per unit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Fixed26_6(pub i32);

impl Fixed26_6 {
    pub fn from_f64(px: f64) -> Self {
        let scaled = (px * 64.0).round();
        let clamped = scaled.clamp(i32::MIN as f64, i32::MAX as f64);
        Self(clamped as i32)
    }

    pub fn to_f32(self) -> f32 {
        self.0 as f32 / 64.0
    }
}

/// Active coordinate scaling factors, mirroring libass `init_font_scale` and
/// `ass_start_frame` PAR/LayoutRes handling.
#[derive(Debug, Clone, Copy)]
pub struct FrameScale {
    /// Screen scale from PlayRes to frame pixels (`x`: frame content width / PlayResX).
    pub scale_x: f64,
    /// Screen scale from PlayRes to frame pixels (`y`: frame content height / PlayResY).
    pub scale_y: f64,
    /// Computed pixel aspect ratio applied to glyph geometry (`par_scale_x`).
    pub par: f64,
    /// Effective layout resolution used for blur scaling.
    pub layout_res_x: f64,
    pub layout_res_y: f64,
    /// Border/shadow scale (`screen_scale` or `blur_scale` depending on ScaledBorderAndShadow).
    pub border_scale_x: f64,
    pub border_scale_y: f64,
    /// Blur scale based on LayoutRes (or storage size / PlayRes fallback).
    pub blur_scale_x: f64,
    pub blur_scale_y: f64,
}

pub fn compute_frame_scale(info: &ScriptInfo, cfg: &RenderConfig) -> Option<FrameScale> {
    if cfg.frame_w == 0 || cfg.frame_h == 0 {
        return None;
    }
    let (play_x, play_y) = match (info.play_res_x > 0, info.play_res_y > 0) {
        (true, true) => (info.play_res_x as f64, info.play_res_y as f64),
        (true, false) => (info.play_res_x as f64, info.play_res_x as f64 * 3.0 / 4.0),
        (false, true) => (info.play_res_y as f64 * 4.0 / 3.0, info.play_res_y as f64),
        (false, false) => (384.0, 288.0),
    };
    // libass `ass_reconfigure`: frame_content is frame minus configured margins.
    let content_w = cfg.frame_w as f64 - cfg.margins.left as f64 - cfg.margins.right as f64;
    let content_h = cfg.frame_h as f64 - cfg.margins.top as f64 - cfg.margins.bottom as f64;
    if content_w <= 0.0 || content_h <= 0.0 {
        return None;
    }

    // Raw `ASS_Settings.par`; `AspectMode::Default` means "not set" (0).
    let raw_par = match cfg.aspect_mode {
        AspectMode::PixelAspect if cfg.par > 0.0 => cfg.par as f64,
        AspectMode::Ratio if cfg.dar > 0.0 && cfg.sar > 0.0 => cfg.dar as f64 / cfg.sar as f64,
        _ => 0.0,
    };
    let lr_track = info.layout_res_x > 0 && info.layout_res_y > 0;
    let has_storage = cfg.storage_w > 0 && cfg.storage_h > 0;
    let (layout_res_x, layout_res_y) = if lr_track {
        (info.layout_res_x as f64, info.layout_res_y as f64)
    } else if has_storage {
        (cfg.storage_w as f64, cfg.storage_h as f64)
    } else if raw_par <= 0.0 || (raw_par - 1.0).abs() < 1e-12 {
        (play_x, play_y)
    } else if raw_par > 1.0 {
        (
            (play_y * content_w / content_h / raw_par).round().max(1.0),
            play_y,
        )
    } else {
        (
            play_x,
            (play_x * content_h / content_w * raw_par).round().max(1.0),
        )
    };

    let mut par = raw_par;
    if raw_par == 0.0 || lr_track {
        if lr_track || has_storage {
            let dar = content_w / content_h;
            let sar = layout_res_x / layout_res_y;
            par = dar / sar;
        } else {
            par = 1.0;
        }
    }
    if !par.is_finite() || par <= 0.0 {
        par = 1.0;
    }

    // libass `init_font_scale`
    let font_scr_w = content_w;
    let font_scr_h = content_h;
    let screen_x = font_scr_w / play_x;
    let screen_y = font_scr_h / play_y;
    let blur_x = font_scr_w / layout_res_x;
    let blur_y = font_scr_h / layout_res_y;
    let (border_x, border_y) = if info.scaled_border_and_shadow {
        (screen_x, screen_y)
    } else {
        (blur_x, blur_y)
    };
    Some(FrameScale {
        scale_x: screen_x,
        scale_y: screen_y,
        par,
        layout_res_x,
        layout_res_y,
        border_scale_x: border_x,
        border_scale_y: border_y,
        blur_scale_x: blur_x,
        blur_scale_y: blur_y,
    })
}

/// Active inline style values resolved sequentially along an event.
#[derive(Debug, Clone)]
pub struct ResolvedStyle {
    pub font_name: String,
    pub font_size: f64,
    pub primary_colour: u32,   // ASS 0xAABBGGRR
    pub secondary_colour: u32, // ASS 0xAABBGGRR
    pub outline_colour: u32,   // ASS 0xAABBGGRR
    pub back_colour: u32,      // ASS 0xAABBGGRR
    pub bold: i32,
    pub italic: bool,
    pub underline: bool,
    pub strike_out: bool,
    pub scale_x: f64,
    pub scale_y: f64,
    pub spacing: f64,
    pub border_style: i32,
    pub bord_x: f64,
    pub bord_y: f64,
    pub shad_x: f64,
    pub shad_y: f64,
    pub frx: f64,
    pub fry: f64,
    pub frz: f64,
    pub fax: f64,
    pub fay: f64,
    pub be: i32,
    pub blur: f64,
    pub pbo: f64,
    pub drawing_mode: i32,
    pub justify: i32,
}

impl From<&StyleData> for ResolvedStyle {
    fn from(s: &StyleData) -> Self {
        Self {
            font_name: s.font_name.clone(),
            font_size: s.font_size,
            primary_colour: s.primary_colour,
            secondary_colour: s.secondary_colour,
            outline_colour: s.outline_colour,
            back_colour: s.back_colour,
            bold: s.bold,
            italic: s.italic,
            underline: s.underline,
            strike_out: s.strike_out,
            scale_x: s.scale_x,
            scale_y: s.scale_y,
            spacing: s.spacing,
            border_style: s.border_style,
            bord_x: s.outline,
            bord_y: s.outline,
            shad_x: s.shadow,
            shad_y: s.shadow,
            frx: 0.0,
            fry: 0.0,
            frz: s.angle,
            fax: 0.0,
            fay: 0.0,
            be: 0,
            blur: s.blur,
            pbo: 0.0,
            drawing_mode: 0,
            justify: s.justify,
        }
    }
}

/// Apply libass `handle_selective_style_overrides` rules to one style.
fn apply_selective_style_override(
    base: &StyleData,
    user: &StyleData,
    bits: i32,
    explicit: bool,
    play_res_y: i32,
) -> StyleData {
    const BIT_STYLE: i32 = 1 << 0;
    const BIT_FONT_SIZE_FIELDS: i32 = 1 << 2;
    const BIT_FONT_NAME: i32 = 1 << 3;
    const BIT_COLORS: i32 = 1 << 4;
    const BIT_ATTRIBUTES: i32 = 1 << 5;
    const BIT_BORDER: i32 = 1 << 6;
    const BIT_ALIGNMENT: i32 = 1 << 7;
    const BIT_MARGINS: i32 = 1 << 8;
    const BIT_FULL_STYLE: i32 = 1 << 9;
    const BIT_JUSTIFY: i32 = 1 << 10;
    const BIT_BLUR: i32 = 1 << 11;

    let mut requested = if explicit { 0 } else { bits };
    if requested & BIT_STYLE != 0 {
        requested |=
            BIT_FONT_NAME | BIT_FONT_SIZE_FIELDS | BIT_COLORS | BIT_BORDER | BIT_ATTRIBUTES;
    }
    let mut new = base.clone();
    if requested & BIT_FULL_STYLE != 0 {
        new = user.clone();
    }
    let scale = if play_res_y > 0 {
        play_res_y as f64 / 288.0
    } else {
        1.0
    };
    if requested & BIT_FONT_SIZE_FIELDS != 0 {
        new.font_size = user.font_size * scale;
        new.spacing = user.spacing * scale;
        new.scale_x = user.scale_x;
        new.scale_y = user.scale_y;
    }
    if requested & BIT_FONT_NAME != 0 {
        new.font_name = user.font_name.clone();
        new.treat_fontname_as_pattern = user.treat_fontname_as_pattern;
    }
    if requested & BIT_COLORS != 0 {
        new.primary_colour = user.primary_colour;
        new.secondary_colour = user.secondary_colour;
        new.outline_colour = user.outline_colour;
        new.back_colour = user.back_colour;
    }
    if requested & BIT_ATTRIBUTES != 0 {
        new.bold = user.bold;
        new.italic = user.italic;
        new.underline = user.underline;
        new.strike_out = user.strike_out;
    }
    if requested & BIT_BORDER != 0 {
        new.border_style = user.border_style;
        new.outline = user.outline * scale;
        new.shadow = user.shadow * scale;
    }
    if requested & BIT_BLUR != 0 {
        new.blur = user.blur * scale;
    }
    if requested & BIT_ALIGNMENT != 0 {
        new.alignment = user.alignment;
    }
    if requested & BIT_JUSTIFY != 0 {
        new.justify = user.justify;
    }
    if requested & BIT_MARGINS != 0 {
        new.margin_l = user.margin_l;
        new.margin_r = user.margin_r;
        new.margin_v = user.margin_v;
    }
    new
}

impl ResolvedStyle {
    fn weight(&self) -> u16 {
        match self.bold {
            -1 | 1 => 700,
            w if w >= 100 => w.clamp(100, 900) as u16,
            _ => 400,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_tag_timed(
        &mut self,
        tag: &OverrideTag,
        styles: &[StyleData],
        default_style: &StyleData,
        rel_ms: i64,
        duration_ms: i64,
        progress: f64,
        active_clip: &mut Option<EventClip>,
        fs_scale: &FrameScale,
    ) {
        let p = progress.clamp(0.0, 1.0);
        match tag {
            OverrideTag::FontName(n) if p >= 0.5 || p == 1.0 => {
                self.font_name = if n.is_empty() {
                    default_style.font_name.clone()
                } else {
                    n.clone()
                };
            }
            OverrideTag::FontSize(v) => {
                let new = lerp_f64(self.font_size, *v, p);
                self.font_size = if new <= 0.0 {
                    default_style.font_size
                } else {
                    new
                };
            }
            OverrideTag::FontSizeRel(v) => {
                let new = self.font_size * (1.0 + p * v / 10.0);
                self.font_size = if new <= 0.0 {
                    default_style.font_size
                } else {
                    new
                };
            }
            OverrideTag::ScaleX(v) => self.scale_x = lerp_f64(self.scale_x, *v, p),
            OverrideTag::ScaleY(v) => self.scale_y = lerp_f64(self.scale_y, *v, p),
            OverrideTag::Spacing(v) => self.spacing = lerp_f64(self.spacing, *v, p),
            OverrideTag::Border(v) => {
                self.bord_x = lerp_f64(self.bord_x, *v, p);
                self.bord_y = lerp_f64(self.bord_y, *v, p);
            }
            OverrideTag::BorderX(v) => self.bord_x = lerp_f64(self.bord_x, *v, p),
            OverrideTag::BorderY(v) => self.bord_y = lerp_f64(self.bord_y, *v, p),
            OverrideTag::Shadow(v) => {
                self.shad_x = lerp_f64(self.shad_x, *v, p);
                self.shad_y = lerp_f64(self.shad_y, *v, p);
            }
            OverrideTag::ShadowX(v) => self.shad_x = lerp_f64(self.shad_x, *v, p),
            OverrideTag::ShadowY(v) => self.shad_y = lerp_f64(self.shad_y, *v, p),
            OverrideTag::RotX(v) => self.frx = lerp_f64(self.frx, *v, p),
            OverrideTag::RotY(v) => self.fry = lerp_f64(self.fry, *v, p),
            OverrideTag::RotZ(v) => self.frz = lerp_f64(self.frz, *v, p),
            OverrideTag::ShearX(v) => self.fax = lerp_f64(self.fax, *v, p),
            OverrideTag::ShearY(v) => self.fay = lerp_f64(self.fay, *v, p),
            OverrideTag::BlurEdges(v) => {
                self.be = lerp_f64(self.be as f64, *v as f64, p).round() as i32;
            }
            OverrideTag::Blur(v) => self.blur = lerp_f64(self.blur, *v, p),
            OverrideTag::BaselineOffset(v) => self.pbo = lerp_f64(self.pbo, *v, p),
            OverrideTag::Colour { index, bgr } => {
                let dst = match index {
                    1 => &mut self.primary_colour,
                    2 => &mut self.secondary_colour,
                    3 => &mut self.outline_colour,
                    4 => &mut self.back_colour,
                    _ => return,
                };
                *dst = lerp_ass_bgr(*dst, *bgr, p);
            }
            OverrideTag::Alpha { index, alpha } => {
                let apply_one = |dst: &mut u32| {
                    let cur_a = ((*dst >> 24) & 0xFF) as u8;
                    let na = lerp_alpha_byte(cur_a, *alpha, p) as u32;
                    *dst = (*dst & 0x00FF_FFFF) | (na << 24);
                };
                match index {
                    0 => {
                        apply_one(&mut self.primary_colour);
                        apply_one(&mut self.secondary_colour);
                        apply_one(&mut self.outline_colour);
                        apply_one(&mut self.back_colour);
                    }
                    1 => apply_one(&mut self.primary_colour),
                    2 => apply_one(&mut self.secondary_colour),
                    3 => apply_one(&mut self.outline_colour),
                    4 => apply_one(&mut self.back_colour),
                    _ => {}
                }
            }
            OverrideTag::Bold(v) if p >= 1.0 => self.bold = *v,
            OverrideTag::Italic(v) if p >= 1.0 => self.italic = *v,
            OverrideTag::Underline(v) if p >= 1.0 => self.underline = *v,
            OverrideTag::StrikeOut(v) if p >= 1.0 => self.strike_out = *v,
            OverrideTag::DrawingMode(v) if p >= 1.0 => self.drawing_mode = *v,
            OverrideTag::Reset(name_opt) if p >= 1.0 => {
                let target = name_opt
                    .as_deref()
                    .and_then(|n| styles.iter().find(|s| s.name.eq_ignore_ascii_case(n)))
                    .unwrap_or(default_style);
                *self = ResolvedStyle::from(target);
            }
            OverrideTag::Clip { inverse, shape } => match shape {
                ClipShape::Rect(x1, y1, x2, y2) => {
                    let sx1 = x1 * fs_scale.scale_x;
                    let sy1 = y1 * fs_scale.scale_y;
                    let sx2 = x2 * fs_scale.scale_x;
                    let sy2 = y2 * fs_scale.scale_y;
                    if p < 1.0
                        && let Some(EventClip::Rect {
                            x1: ox1,
                            y1: oy1,
                            x2: ox2,
                            y2: oy2,
                            ..
                        }) = active_clip
                    {
                        *active_clip = Some(EventClip::Rect {
                            inverse: *inverse,
                            x1: lerp_f64(*ox1, sx1, p),
                            y1: lerp_f64(*oy1, sy1, p),
                            x2: lerp_f64(*ox2, sx2, p),
                            y2: lerp_f64(*oy2, sy2, p),
                        });
                    } else if p > 0.0 || p == 1.0 {
                        *active_clip = Some(EventClip::Rect {
                            inverse: *inverse,
                            x1: sx1,
                            y1: sy1,
                            x2: sx2,
                            y2: sy2,
                        });
                    }
                }
                ClipShape::Vector { scale, commands } => {
                    if p > 0.0 {
                        *active_clip = Some(EventClip::Vector {
                            inverse: *inverse,
                            scale: *scale,
                            commands: commands.clone(),
                            scale_x: fs_scale.scale_x,
                            scale_y: fs_scale.scale_y,
                        });
                    }
                }
            },
            OverrideTag::Transform {
                t1,
                t2,
                accel,
                tags,
            } => {
                let tp = transform_progress(rel_ms, duration_ms, *t1, *t2, *accel);
                if tp > 0.0 {
                    for inner in tags {
                        self.apply_tag_timed(
                            inner,
                            styles,
                            default_style,
                            rel_ms,
                            duration_ms,
                            tp,
                            active_clip,
                            fs_scale,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    #[cfg(test)]
    fn apply_tag(&mut self, tag: &OverrideTag, styles: &[StyleData], default_style: &StyleData) {
        let mut clip = None;
        let fs = FrameScale {
            scale_x: 1.0,
            scale_y: 1.0,
            par: 1.0,
            layout_res_x: 1280.0,
            layout_res_y: 720.0,
            border_scale_x: 1.0,
            border_scale_y: 1.0,
            blur_scale_x: 1.0,
            blur_scale_y: 1.0,
        };
        self.apply_tag_timed(tag, styles, default_style, 0, 1000, 1.0, &mut clip, &fs);
    }
}

/// Shaped glyph positioned relative to screen origin, carrying per-glyph style & effect state.
#[derive(Debug, Clone)]
pub struct PositionedGlyph {
    pub font_id: FontId,
    pub glyph_id: u16,
    pub x_px: f32,
    pub y_px: f32,
    pub size_px: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub faux_bold: bool,
    pub faux_italic: bool,
    pub fill_color: u32,
    pub secondary_color: u32,
    pub outline_color: u32,
    pub shadow_color: u32,
    pub bord_x_px: f32,
    pub bord_y_px: f32,
    pub shad_x_px: f32,
    pub shad_y_px: f32,
    pub be: i32,
    pub blur_x_px: f32,
    pub blur_y_px: f32,
    pub frx: f64,
    pub fry: f64,
    pub frz: f64,
    pub fax: f64,
    pub fay: f64,
    pub border_style: i32,
    pub underline: bool,
    pub strike_out: bool,
    pub adv_px: f32,
    /// Glyph advance excluding letter spacing (used for decoration width).
    pub glyph_adv_px: f32,
    pub asc_px: f32,
    pub desc_px: f32,
    pub karaoke_prog: f32,
    pub karaoke_rtl: bool,
    pub karaoke_x0: f32,
    pub karaoke_x1: f32,
}

/// Positioned `\p1` vector drawing payload.
#[derive(Debug, Clone)]
pub struct PositionedDrawing {
    pub commands: String,
    pub outline: DrawingOutline,
    /// Baseline pen anchor `(x, y)` in frame pixels.
    pub x_px: f32,
    pub y_px: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    /// Vertical offset from baseline to the drawing's local origin, in pixels.
    pub y_offset_px: f32,
    /// libass `info->asc` in frame pixels (rounded 26.6 value / 64) used as the
    /// shear pivot in `calc_transform_matrix`.
    pub asc_px: f32,
    pub fill_color: u32,
    pub outline_color: u32,
    pub shadow_color: u32,
    pub bord_x_px: f32,
    pub bord_y_px: f32,
    pub shad_x_px: f32,
    pub shad_y_px: f32,
    pub be: i32,
    pub blur_x_px: f32,
    pub blur_y_px: f32,
    pub frx: f64,
    pub fry: f64,
    pub frz: f64,
    pub fax: f64,
    pub fay: f64,
    pub border_style: i32,
}

/// Bounding box of one wrapped visual line (for `BorderStyle = 3` opaque boxes).
#[derive(Debug, Clone)]
pub struct VisualLineBox {
    pub x: f32,
    pub y_top: f32,
    pub width: f32,
    pub height: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub box_color: u32,
    pub shadow_color: u32,
    pub shad_x_px: f32,
    pub shad_y_px: f32,
    pub be: i32,
    pub blur_x_px: f32,
    pub blur_y_px: f32,
}

/// Laid-out dialogue/typesetting event ready for rasterization.
#[derive(Debug, Clone)]
pub struct PositionedEvent {
    pub glyphs: Vec<PositionedGlyph>,
    pub line_boxes: Vec<VisualLineBox>,
    pub drawings: Vec<PositionedDrawing>,
    pub opacity: f32,
    pub clip: Option<EventClip>,
    pub org_x: f32,
    pub org_y: f32,
    pub z_cam: f64,
    pub near_plane: f64,
    pub est_scale: f64,
    /// Event text contains time-varying override tags (`\t`, `\k`, `\move`, `\fad`).
    pub time_varying: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LayoutFrame {
    pub events: Vec<PositionedEvent>,
}

struct StyledChar {
    ch: char,
    style_idx: usize,
    karaoke_span_id: u32,
    karaoke_prog: f32,
    karaoke_is_sweep: bool,
    karaoke_is_outline: bool,
}

struct RawDrawing {
    commands: String,
    style_idx: usize,
    drawing_mode: i32,
}

struct EventLevelMeta {
    alignment: Option<i32>,
    pos: Option<(f64, f64)>,
    is_positioned: bool,
    org: Option<(f64, f64)>,
    fade_simple: Option<(i64, i64)>,
    fade_complex: Option<(u8, u8, u8, i64, i64, i64, i64)>,
    wrap_style: Option<i32>,
}

struct BuiltEvent {
    positioned: PositionedEvent,
    bbox: Option<(f32, f32, f32, f32)>,
    collision_rect: Option<(f32, f32, f32, f32)>,
    align_group: u8,
    is_positioned: bool,
    margin_v: f32,
    layer: i32,
    start_ms: i64,
    end_ms: i64,
    is_active_now: bool,
}

/// Lay out all active events at `now_ms`, applying `Collisions: Normal` locked at `start_ms`.
pub fn layout_frame(
    lib: &Library,
    track: &ParsedTrack,
    cfg: &RenderConfig,
    now_ms: i64,
) -> LayoutFrame {
    layout_frame_inner(lib, track, cfg, now_ms, None)
}

/// Lay out all active events, reusing shaped/wrapped geometry from `layout_cache`.
pub fn layout_frame_cached(
    lib: &Library,
    track: &ParsedTrack,
    cfg: &RenderConfig,
    now_ms: i64,
    layout_cache: &mut LayoutCache,
) -> LayoutFrame {
    layout_frame_inner(lib, track, cfg, now_ms, Some(layout_cache))
}

fn layout_frame_inner(
    lib: &Library,
    track: &ParsedTrack,
    cfg: &RenderConfig,
    now_ms: i64,
    mut layout_cache: Option<&mut LayoutCache>,
) -> LayoutFrame {
    let Some(fs_scale) = compute_frame_scale(&track.info, cfg) else {
        return LayoutFrame::default();
    };

    let active_indices: Vec<usize> = track
        .events
        .iter()
        .enumerate()
        .filter_map(|(idx, ev)| {
            let end_ms = ev.start_ms.saturating_add(ev.duration_ms);
            (ev.start_ms <= now_ms && now_ms < end_ms).then_some(idx)
        })
        .collect();
    if active_indices.is_empty() {
        return LayoutFrame::default();
    }

    let min_active_start = active_indices
        .iter()
        .map(|&i| track.events[i].start_ms)
        .min()
        .unwrap_or(now_ms);

    // Include earlier overlapping non-positioned events so collision stacking locks at start_ms.
    let mut candidate_indices: Vec<(i32, i64, usize, bool)> = Vec::new();
    for (idx, ev) in track.events.iter().enumerate() {
        let end_ms = ev.start_ms.saturating_add(ev.duration_ms);
        if ev.duration_ms <= 0 || ev.start_ms > now_ms {
            continue;
        }
        let is_active = ev.start_ms <= now_ms && now_ms < end_ms;
        if is_active || end_ms > min_active_start {
            candidate_indices.push((ev.layer, ev.start_ms, idx, is_active));
        }
    }
    candidate_indices.sort_by_key(|&(layer, start, idx, _)| (layer, start, idx));

    let mut built = Vec::with_capacity(candidate_indices.len());
    for (_, _, idx, is_active_now) in candidate_indices {
        let ev = &track.events[idx];
        // Measure earlier inactive collision candidates at their start_ms.
        let eval_ms = if is_active_now { now_ms } else { ev.start_ms };
        if let Some(be) = build_single_event(
            lib,
            track,
            ev,
            cfg,
            &fs_scale,
            eval_ms,
            is_active_now,
            layout_cache.as_deref_mut(),
        ) {
            built.push(be);
        }
    }

    // Run Collisions: Normal over non-positioned events.
    let mut col_items = Vec::new();
    for (slot, b) in built.iter().enumerate() {
        if !b.is_positioned
            && let Some((x0, y0, x1, y1)) = b.collision_rect.or(b.bbox)
            && x1 > x0
            && y1 > y0
        {
            col_items.push(CollisionBox {
                out_slot: slot,
                layer: b.layer,
                align_group: b.align_group,
                start_ms: b.start_ms,
                end_ms: b.end_ms,
                x0,
                y0,
                x1,
                y1,
                margin_v: b.margin_v,
            });
        }
    }
    // libass 0.17.1 treats `Collisions: Reverse` identically to `Normal` (older event stays anchored);
    // keep `track.info.collisions_reverse` parsed and `resolve_collisions(..., reverse)` available for opt-in.
    let shifts = resolve_collisions(&col_items, built.len(), cfg.frame_h as f32, false);

    let mut out = LayoutFrame::default();
    for (slot, mut b) in built.into_iter().enumerate() {
        if !b.is_active_now || b.positioned.opacity <= 0.0 {
            continue;
        }
        let dy = shifts[slot];
        if dy != 0.0 {
            for g in &mut b.positioned.glyphs {
                g.y_px += dy;
            }
            for lb in &mut b.positioned.line_boxes {
                lb.y_top += dy;
            }
            for d in &mut b.positioned.drawings {
                d.y_px += dy;
            }
            b.positioned.org_y += dy;
        }
        out.events.push(b.positioned);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_single_event(
    lib: &Library,
    track: &ParsedTrack,
    ev: &crate::parser::EventData,
    cfg: &RenderConfig,
    fs_scale: &FrameScale,
    eval_ms: i64,
    is_active_now: bool,
    mut layout_cache: Option<&mut LayoutCache>,
) -> Option<BuiltEvent> {
    let explicit = crate::parser::event_is_explicit(&ev.effect, &ev.text);
    let apply_font_scale = !explicit || (cfg.selective_override_bits & (1 << 1)) == 0;
    let event_font_scale = if apply_font_scale {
        cfg.font_scale as f64
    } else {
        1.0
    };
    let override_active =
        !explicit && cfg.selective_override_bits != 0 && cfg.selective_style_override.is_some();
    let override_styles: Option<Vec<StyleData>> = if override_active {
        cfg.selective_style_override.as_ref().map(|user| {
            track
                .styles
                .iter()
                .map(|s| {
                    apply_selective_style_override(
                        s,
                        user,
                        cfg.selective_override_bits,
                        explicit,
                        track.info.play_res_y,
                    )
                })
                .collect()
        })
    } else {
        None
    };
    let styles_slice: &[StyleData] = override_styles.as_deref().unwrap_or(&track.styles);
    let base_style = styles_slice
        .get(ev.style_idx)
        .or_else(|| styles_slice.first())?;
    let rel_ms = eval_ms.saturating_sub(ev.start_ms);
    let dur_ms = ev.duration_ms.max(0);
    let time_varying = crate::cache::event_has_time_tags(&ev.text);
    let segs = parse_text_runs(&ev.text);

    // First pass: capture first-wins event-level overrides (\an/\a, \pos/\move, \org, \fad/\fade) and \q.
    let mut meta = EventLevelMeta {
        alignment: None,
        pos: None,
        is_positioned: false,
        org: None,
        fade_simple: None,
        fade_complex: None,
        wrap_style: None,
    };
    for seg in &segs {
        if let TextSegment::Tags(tags) = seg {
            for t in tags {
                match t {
                    OverrideTag::Alignment(an) if meta.alignment.is_none() => {
                        meta.alignment = Some(*an);
                    }
                    OverrideTag::Pos(x, y) if !meta.is_positioned => {
                        meta.pos = Some((*x, *y));
                        meta.is_positioned = true;
                    }
                    OverrideTag::Move {
                        x1,
                        y1,
                        x2,
                        y2,
                        t1,
                        t2,
                    } if !meta.is_positioned => {
                        meta.pos = Some(eval_move(*x1, *y1, *x2, *y2, *t1, *t2, rel_ms, dur_ms));
                        meta.is_positioned = true;
                    }
                    OverrideTag::Org(x, y) if meta.org.is_none() => {
                        meta.org = Some((*x, *y));
                    }
                    OverrideTag::FadeSimple(t1, t2)
                        if meta.fade_simple.is_none() && meta.fade_complex.is_none() =>
                    {
                        meta.fade_simple = Some((*t1, *t2));
                    }
                    OverrideTag::FadeComplex {
                        a1,
                        a2,
                        a3,
                        t1,
                        t2,
                        t3,
                        t4,
                    } if meta.fade_simple.is_none() && meta.fade_complex.is_none() => {
                        meta.fade_complex = Some((*a1, *a2, *a3, *t1, *t2, *t3, *t4));
                    }
                    OverrideTag::WrapStyle(q) => {
                        meta.wrap_style = Some(*q);
                    }
                    _ => {}
                }
            }
        }
    }

    let opacity = eval_fade_opacity(meta.fade_simple, meta.fade_complex, rel_ms, dur_ms) as f32;
    let wrap_style = meta.wrap_style.unwrap_or(track.info.wrap_style).clamp(0, 3);
    let alignment = meta.alignment.unwrap_or(base_style.alignment).clamp(1, 9);
    let align_group = ((alignment - 1) / 3) as u8;

    let mut styles_tbl: Vec<ResolvedStyle> = vec![ResolvedStyle::from(base_style)];
    let mut cur_style_idx = 0usize;
    let mut active_clip: Option<EventClip> = None;
    let mut paragraphs: Vec<Vec<StyledChar>> = vec![Vec::new()];
    let mut raw_drawings: Vec<RawDrawing> = Vec::new();
    let mut cur_draw_buf = String::new();
    let mut cur_draw_style = 0usize;
    let mut cur_draw_mode = 0i32;
    let mut k_cursor_ms = 0i64;
    let mut k_span_id = 0u32;
    let mut k_prog = 1.0f32;
    let mut k_is_sweep = false;
    let mut k_is_outline = false;

    for seg in &segs {
        match seg {
            TextSegment::Tags(tags) => {
                let prev_draw_mode = styles_tbl[cur_style_idx].drawing_mode;
                let mut next = styles_tbl[cur_style_idx].clone();
                for t in tags {
                    match t {
                        OverrideTag::Karaoke { kind, duration_cs } => {
                            let d_ms = duration_cs.saturating_mul(10);
                            k_span_id += 1;
                            k_prog = eval_karaoke_progress(*kind, k_cursor_ms, d_ms, rel_ms);
                            k_is_sweep = matches!(kind, KaraokeKind::Sweep);
                            k_is_outline = matches!(kind, KaraokeKind::Outline);
                            k_cursor_ms = k_cursor_ms.saturating_add(d_ms);
                        }
                        OverrideTag::KaraokeStart(cs) => {
                            k_cursor_ms = cs.saturating_mul(10);
                        }
                        _ => {
                            next.apply_tag_timed(
                                t,
                                styles_slice,
                                base_style,
                                rel_ms,
                                dur_ms,
                                1.0,
                                &mut active_clip,
                                fs_scale,
                            );
                        }
                    }
                }
                if prev_draw_mode >= 1
                    && next.drawing_mode != prev_draw_mode
                    && !cur_draw_buf.trim().is_empty()
                {
                    raw_drawings.push(RawDrawing {
                        commands: std::mem::take(&mut cur_draw_buf),
                        style_idx: cur_draw_style,
                        drawing_mode: cur_draw_mode,
                    });
                }
                styles_tbl.push(next);
                cur_style_idx = styles_tbl.len() - 1;
                let new_dm = styles_tbl[cur_style_idx].drawing_mode;
                if new_dm >= 1 && new_dm != prev_draw_mode {
                    cur_draw_style = cur_style_idx;
                    cur_draw_mode = new_dm;
                }
            }
            TextSegment::HardBreak => {
                if styles_tbl[cur_style_idx].drawing_mode == 0 {
                    paragraphs.push(Vec::new());
                }
            }
            TextSegment::SoftBreak => {
                if wrap_style == 2 {
                    if styles_tbl[cur_style_idx].drawing_mode == 0 {
                        paragraphs.push(Vec::new());
                    }
                } else if styles_tbl[cur_style_idx].drawing_mode == 0 {
                    paragraphs.last_mut().unwrap().push(StyledChar {
                        ch: ' ',
                        style_idx: cur_style_idx,
                        karaoke_span_id: k_span_id,
                        karaoke_prog: k_prog,
                        karaoke_is_sweep: k_is_sweep,
                        karaoke_is_outline: k_is_outline,
                    });
                }
            }
            TextSegment::HardSpace => {
                if styles_tbl[cur_style_idx].drawing_mode == 0 {
                    paragraphs.last_mut().unwrap().push(StyledChar {
                        ch: '\u{00A0}',
                        style_idx: cur_style_idx,
                        karaoke_span_id: k_span_id,
                        karaoke_prog: k_prog,
                        karaoke_is_sweep: k_is_sweep,
                        karaoke_is_outline: k_is_outline,
                    });
                }
            }
            TextSegment::Text(s) => {
                let dm = styles_tbl[cur_style_idx].drawing_mode;
                if dm >= 1 {
                    if cur_draw_buf.is_empty() {
                        cur_draw_style = cur_style_idx;
                        cur_draw_mode = dm;
                    }
                    cur_draw_buf.push_str(s);
                    cur_draw_buf.push(' ');
                } else if dm == 0 {
                    let para = paragraphs.last_mut().unwrap();
                    for ch in s.chars() {
                        para.push(StyledChar {
                            ch,
                            style_idx: cur_style_idx,
                            karaoke_span_id: k_span_id,
                            karaoke_prog: k_prog,
                            karaoke_is_sweep: k_is_sweep,
                            karaoke_is_outline: k_is_outline,
                        });
                    }
                }
            }
        }
    }
    if !cur_draw_buf.trim().is_empty() {
        raw_drawings.push(RawDrawing {
            commands: cur_draw_buf,
            style_idx: cur_draw_style,
            drawing_mode: cur_draw_mode.max(1),
        });
    }

    let ml = if ev.margin_l > 0 {
        ev.margin_l
    } else {
        base_style.margin_l
    } as f64
        * fs_scale.scale_x;
    let mr = if ev.margin_r > 0 {
        ev.margin_r
    } else {
        base_style.margin_r
    } as f64
        * fs_scale.scale_x;
    let mv = if ev.margin_v > 0 {
        ev.margin_v
    } else {
        base_style.margin_v
    } as f64
        * fs_scale.scale_y;
    let (eff_ml, eff_mr, eff_mv) = if cfg.use_margins {
        (
            ml + cfg.margins.left as f64,
            mr + cfg.margins.right as f64,
            mv + cfg.margins.top as f64,
        )
    } else {
        (ml, mr, mv)
    };
    let max_w_px = if meta.is_positioned {
        f32::INFINITY
    } else {
        (cfg.frame_w as f64 - eff_ml - eff_mr).max(1.0) as f32
    };

    let bsx = fs_scale.border_scale_x * event_font_scale;
    let bsy = fs_scale.border_scale_y * event_font_scale;
    let blx = fs_scale.blur_scale_x * event_font_scale;
    let bly = fs_scale.blur_scale_y * event_font_scale;

    let shape_key = shape_cache_key(
        lib,
        track,
        event_font_scale,
        fs_scale,
        wrap_style,
        max_w_px,
        raw_drawings.is_empty(),
        &styles_tbl,
        &paragraphs,
        cfg.default_family.as_deref(),
    );
    let visual_lines_arc: Arc<Vec<Vec<LogicalGlyph>>> = match layout_cache
        .as_deref_mut()
        .and_then(|cache| cache.get(&shape_key))
        .cloned()
    {
        Some(cached) => cached,
        None => {
            let mut visual_lines: Vec<Vec<LogicalGlyph>> = Vec::new();
            for (para_idx, para) in paragraphs.iter().enumerate() {
                if para.is_empty() {
                    if !paragraphs.is_empty() && raw_drawings.is_empty() {
                        visual_lines.push(Vec::new());
                    }
                    continue;
                }
                let mut logical = shape_paragraph(
                    lib,
                    para,
                    &styles_tbl,
                    &track.fonts,
                    fs_scale,
                    event_font_scale,
                    track.info.kerning,
                    track.features,
                    cfg.default_family.as_deref(),
                    para_idx as u32,
                );
                let unicode_wrap = (track.features
                    & crate::parser::feature_mask(crate::parser::ASS_FEATURE_WRAP_UNICODE)
                        .unwrap_or(0))
                    != 0;
                annotate_break_opportunities_ext(&mut logical, unicode_wrap);
                let mut wrapped = wrap_logical_lines(&logical, wrap_style, max_w_px);
                for line in &mut wrapped {
                    trim_ascii_spaces(line);
                    reorder_visual_line(line);
                }
                visual_lines.extend(wrapped);
            }
            let arc = Arc::new(visual_lines);
            if let Some(cache) = layout_cache {
                let mut bytes = 64usize.saturating_add(
                    arc.len()
                        .saturating_mul(std::mem::size_of::<Vec<LogicalGlyph>>() + 64),
                );
                for line in arc.iter() {
                    bytes = bytes.saturating_add(
                        line.capacity()
                            .saturating_mul(std::mem::size_of::<LogicalGlyph>()),
                    );
                }
                cache.insert(shape_key, Arc::clone(&arc), bytes);
            }
            arc
        }
    };
    let visual_lines: &[Vec<LogicalGlyph>] = &visual_lines_arc;

    let has_text = visual_lines.iter().any(|l| !l.is_empty());
    if !has_text && raw_drawings.is_empty() {
        return None;
    }

    let col = (alignment - 1) % 3;
    let row = (alignment - 1) / 3;
    let mut est_scale = fs_scale.scale_x.abs().max(fs_scale.scale_y.abs());

    let mut glyphs = Vec::new();
    let mut line_boxes = Vec::new();
    let mut drawings = Vec::new();
    let mut event_bbox: Option<(f32, f32, f32, f32)> = None;
    let mut collision_rect: Option<(f32, f32, f32, f32)> = None;
    let expand_bbox =
        |bb: &mut Option<(f32, f32, f32, f32)>, x0: f32, y0: f32, x1: f32, y1: f32| {
            *bb = Some(match *bb {
                None => (x0, y0, x1, y1),
                Some((ax0, ay0, ax1, ay1)) => (ax0.min(x0), ay0.min(y0), ax1.max(x1), ay1.max(y1)),
            });
        };

    let (default_anchor_x, default_anchor_y) = if let Some((px, py)) = meta.pos {
        (
            (px * fs_scale.scale_x) as f32,
            (py * fs_scale.scale_y) as f32,
        )
    } else {
        let ax = match col {
            0 => eff_ml as f32,
            1 => (eff_ml + (cfg.frame_w as f64 - eff_ml - eff_mr) * 0.5) as f32,
            _ => (cfg.frame_w as f64 - eff_mr) as f32,
        };
        let ay = match row {
            0 => cfg.frame_h as f32 - eff_mv as f32,
            1 => cfg.frame_h as f32 * 0.5,
            _ => eff_mv as f32,
        } + (cfg.line_position * 0.01 * cfg.frame_h as f64) as f32;
        (ax, ay)
    };

    if has_text {
        let default_asc_desc = if visual_lines.iter().any(|line| line.is_empty()) {
            let w = ResolvedStyle::from(base_style).weight();
            lib.resolve_with_embedded_fallback(
                &base_style.font_name,
                w,
                base_style.italic,
                &track.fonts,
                cfg.default_family.as_deref(),
            )
            .and_then(|(id, _, _)| lib.font_bytes_with_embedded(id, &track.fonts))
            .and_then(|(b, i)| {
                let f = FontRef::from_index(&b, i).ok()?;
                let (a, d, u) = win_metrics(&f);
                let target = base_style.font_size * fs_scale.scale_y * event_font_scale;
                let em = target * (u / (a + d).max(1.0));
                Some(((a * em / u) as f32, (d * em / u) as f32))
            })
            .unwrap_or((24.0, 6.0))
        } else {
            (0.0, 0.0)
        };
        let line_metrics: Vec<(f32, f32, f32)> =
            visual_lines
                .iter()
                .map(|line| {
                    let asc = line.iter().map(|g| g.asc_px).fold(0.0f32, f32::max).max(
                        if line.is_empty() {
                            default_asc_desc.0
                        } else {
                            0.0
                        },
                    );
                    let desc = line.iter().map(|g| g.desc_px).fold(0.0f32, f32::max).max(
                        if line.is_empty() {
                            default_asc_desc.1
                        } else {
                            0.0
                        },
                    );
                    let w = trimmed_width_px(line);
                    (asc, desc, w)
                })
                .collect();

        let line_gap = cfg.line_spacing;
        let total_h: f32 = line_metrics.iter().map(|(a, d, _)| a + d).sum::<f32>()
            + line_gap * (line_metrics.len().saturating_sub(1) as f32);

        let block_top = if let Some((_, py)) = meta.pos {
            let ay = (py * fs_scale.scale_y) as f32;
            match row {
                0 => ay - total_h,
                1 => ay - total_h * 0.5,
                _ => ay,
            }
        } else {
            let base_y = match row {
                0 => cfg.frame_h as f32 - eff_mv as f32 - total_h,
                1 => (cfg.frame_h as f32 - total_h) * 0.5,
                _ => eff_mv as f32,
            };
            base_y + (cfg.line_position * 0.01 * cfg.frame_h as f64) as f32
        };

        let max_line_w = line_metrics
            .iter()
            .map(|(_, _, w)| *w)
            .fold(0.0f32, f32::max);
        let justify = base_style.justify;
        let mut cur_y_top = block_top;
        let mut text_x_min = f32::INFINITY;
        let mut text_x_max = f32::NEG_INFINITY;
        let mut border_x_max = 0i32;
        for (line, &(asc_px, desc_px, line_w)) in visual_lines.iter().zip(line_metrics.iter()) {
            let baseline_y = cur_y_top + asc_px;
            let auto_origin_x = if let Some((px, _)) = meta.pos {
                let ax = (px * fs_scale.scale_x) as f32;
                match col {
                    0 => ax,
                    1 => ax - line_w * 0.5,
                    _ => ax - line_w,
                }
            } else {
                let avail_w = cfg.frame_w as f32 - eff_ml as f32 - eff_mr as f32;
                match col {
                    0 => eff_ml as f32,
                    1 => eff_ml as f32 + (avail_w - line_w) * 0.5,
                    _ => cfg.frame_w as f32 - eff_mr as f32 - line_w,
                }
            };
            let origin_x = if justify == 0 {
                auto_origin_x
            } else {
                let block_x = if let Some((px, _)) = meta.pos {
                    let ax = (px * fs_scale.scale_x) as f32;
                    match col {
                        0 => ax,
                        1 => ax - max_line_w * 0.5,
                        _ => ax - max_line_w,
                    }
                } else {
                    let avail_w = cfg.frame_w as f32 - eff_ml as f32 - eff_mr as f32;
                    match col {
                        0 => eff_ml as f32,
                        1 => eff_ml as f32 + (avail_w - max_line_w) * 0.5,
                        _ => cfg.frame_w as f32 - eff_mr as f32 - max_line_w,
                    }
                };
                let intra = match justify {
                    1 => 0.0,
                    2 => (max_line_w - line_w) * 0.5,
                    3 => max_line_w - line_w,
                    _ => 0.0,
                };
                block_x + intra
            };
            text_x_min = text_x_min.min(origin_x);
            text_x_max = text_x_max.max(origin_x + line_w);
            let line_max_bx = line
                .iter()
                .map(|g| styles_tbl[g.style_idx].bord_x * bsx)
                .fold(0.0f64, f64::max);
            border_x_max = border_x_max.max((line_max_bx + 0.5).trunc() as i32);
            let line_bord_y = line
                .iter()
                .map(|g| (styles_tbl[g.style_idx].bord_y * bsy) as f32)
                .fold(0.0f32, f32::max);
            expand_bbox(
                &mut event_bbox,
                origin_x,
                cur_y_top - line_bord_y,
                origin_x + line_w,
                cur_y_top + asc_px + desc_px + line_bord_y,
            );

            if !line.is_empty() {
                let first_st = &styles_tbl[line[0].style_idx];
                if first_st.border_style == 3 {
                    line_boxes.push(VisualLineBox {
                        x: origin_x,
                        y_top: cur_y_top,
                        width: line_w,
                        height: asc_px + desc_px,
                        pad_x: (first_st.bord_x * bsx) as f32,
                        pad_y: (first_st.bord_y * bsy) as f32,
                        box_color: ass_colour_to_rgba_u32(first_st.outline_colour),
                        shadow_color: ass_colour_to_rgba_u32(first_st.back_colour),
                        shad_x_px: (first_st.shad_x * bsx) as f32,
                        shad_y_px: (first_st.shad_y * bsy) as f32,
                        be: first_st.be,
                        blur_x_px: (first_st.blur * blx) as f32,
                        blur_y_px: (first_st.blur * bly) as f32,
                    });
                }
            }

            // Compute visual [x0, x1] per karaoke span ID on this line for smooth \kf LTR/RTL sweep.
            let mut k_bounds: HashMap<u32, (f32, f32)> = HashMap::new();
            let mut pen_measure = Fixed26_6::from_f64(origin_x as f64);
            for g in line {
                let gx0 = pen_measure.0 as f32 / 64.0;
                let gx1 = (pen_measure.0.saturating_add(g.adv_26_6)) as f32 / 64.0;
                let k_span_id = karaoke_meta(&paragraphs, g).0;
                if k_span_id != 0 {
                    k_bounds
                        .entry(k_span_id)
                        .and_modify(|(mn, mx)| {
                            *mn = mn.min(gx0);
                            *mx = mx.max(gx1);
                        })
                        .or_insert((gx0, gx1));
                }
                pen_measure.0 = pen_measure.0.saturating_add(g.adv_26_6);
            }

            let mut pen_x = Fixed26_6::from_f64(origin_x as f64);
            let mut baseline_shear_px = 0.0f64;
            let mut prev_run: Option<(crate::fonts::FontId, bool, bool, usize, u32)> = None;
            for g in line {
                let st = &styles_tbl[g.style_idx];
                let starts_new_run = match prev_run {
                    None => true,
                    Some((pfid, pfb, pfi, pidx, pspan)) => {
                        pfid != g.font_id
                            || pfb != g.faux_bold
                            || pfi != g.faux_italic
                            || pspan != g.karaoke_span_id
                            || style_breaks_baseline_shear(&styles_tbl[pidx], st)
                    }
                };
                if starts_new_run {
                    baseline_shear_px = 0.0;
                }
                let fax_eff = if st.scale_y != 0.0 {
                    st.fax * st.scale_x / st.scale_y
                } else {
                    0.0
                };
                let fay_eff = if st.scale_x != 0.0 {
                    st.fay * st.scale_y / st.scale_x
                } else {
                    0.0
                };
                let x_off_px = Fixed26_6(g.x_off_26_6).to_f32() as f64;
                let shear_y_px = baseline_shear_px + fay_eff * x_off_px;
                est_scale = est_scale
                    .max((fs_scale.scale_x * st.scale_x / 100.0).abs())
                    .max((fs_scale.scale_y * st.scale_y / 100.0).abs());
                let x_px = (pen_x.0 + g.x_off_26_6) as f32 / 64.0;
                let y_px = baseline_y - g.y_off_px + shear_y_px as f32;
                let (k_span_id, k_prog_src, k_is_sweep, k_is_outline) =
                    karaoke_meta(&paragraphs, g);
                let (kx0, kx1) = k_bounds
                    .get(&k_span_id)
                    .copied()
                    .unwrap_or((x_px, x_px + Fixed26_6(g.adv_26_6).to_f32()));
                let is_unlit_ko = k_span_id != 0 && k_is_outline && k_prog_src < 1.0;
                let k_prog = if k_span_id == 0 || k_is_outline {
                    1.0
                } else if k_is_sweep {
                    k_prog_src
                } else if k_prog_src >= 1.0 {
                    1.0
                } else {
                    0.0
                };
                glyphs.push(PositionedGlyph {
                    font_id: g.font_id,
                    glyph_id: g.glyph_id,
                    x_px,
                    y_px,
                    size_px: g.em_size_px,
                    scale_x: g.scale_x,
                    scale_y: g.scale_y,
                    faux_bold: g.faux_bold,
                    faux_italic: g.faux_italic,
                    fill_color: if is_unlit_ko {
                        ass_colour_to_rgba_u32(st.secondary_colour)
                    } else {
                        ass_colour_to_rgba_u32(st.primary_colour)
                    },
                    secondary_color: ass_colour_to_rgba_u32(st.secondary_colour),
                    outline_color: if is_unlit_ko {
                        ass_colour_to_rgba_u32(st.outline_colour) | 0xFF
                    } else {
                        ass_colour_to_rgba_u32(st.outline_colour)
                    },
                    shadow_color: ass_colour_to_rgba_u32(st.back_colour),
                    bord_x_px: (st.bord_x * bsx) as f32,
                    bord_y_px: (st.bord_y * bsy) as f32,
                    shad_x_px: (st.shad_x * bsx) as f32,
                    shad_y_px: (st.shad_y * bsy) as f32,
                    be: st.be,
                    blur_x_px: (st.blur * blx) as f32,
                    blur_y_px: (st.blur * bly) as f32,
                    frx: st.frx,
                    fry: st.fry,
                    frz: st.frz,
                    fax: fax_eff,
                    fay: fay_eff,
                    border_style: st.border_style,
                    underline: st.underline,
                    strike_out: st.strike_out,
                    adv_px: Fixed26_6(g.adv_26_6).to_f32(),
                    glyph_adv_px: Fixed26_6(g.glyph_adv_26_6).to_f32(),
                    asc_px: g.asc_px,
                    desc_px: g.desc_px,
                    karaoke_prog: k_prog,
                    karaoke_rtl: g.bidi_level % 2 == 1,
                    karaoke_x0: kx0,
                    karaoke_x1: kx1,
                });
                baseline_shear_px += fay_eff * (Fixed26_6(g.glyph_adv_26_6).to_f32() as f64);
                prev_run = Some((
                    g.font_id,
                    g.faux_bold,
                    g.faux_italic,
                    g.style_idx,
                    g.karaoke_span_id,
                ));
                pen_x.0 = pen_x.0.saturating_add(g.adv_26_6);
            }
            cur_y_top += asc_px + desc_px + line_gap;
        }

        // libass computes collision rectangles from integer-truncated EventImages fields:
        // top = device_y - lines[0].asc - border_top,
        // height = total_height + border_top + border_bottom,
        // left/width from the post-par/pen bbox plus rounded border_x.
        let line_border_y = |line: &[LogicalGlyph]| -> i32 {
            let max = line
                .iter()
                .map(|g| styles_tbl[g.style_idx].bord_y * bsy)
                .fold(0.0f64, f64::max);
            (max + 0.5).trunc() as i32
        };
        let border_top = visual_lines.first().map(|l| line_border_y(l)).unwrap_or(0);
        let border_bottom = visual_lines.last().map(|l| line_border_y(l)).unwrap_or(0);
        if text_x_max > text_x_min {
            let asc0 = line_metrics.first().map(|m| m.0).unwrap_or(0.0);
            let device_y = block_top + asc0;
            let top = (device_y - asc0 - border_top as f32) as i32;
            let height = (total_h + (border_top + border_bottom) as f32) as i32;
            let left = (text_x_min - border_x_max as f32 + 0.5) as i32;
            let width = (text_x_max - text_x_min + 2.0 * border_x_max as f32 + 0.5) as i32;
            collision_rect = Some((
                left as f32,
                top as f32,
                (left + width) as f32,
                (top + height) as f32,
            ));
        }
    }

    for rd in raw_drawings {
        let st = &styles_tbl[rd.style_idx];
        let div = (1u32 << (rd.drawing_mode.clamp(1, 16) - 1)) as f64;
        let sx = fs_scale.scale_x * event_font_scale * (st.scale_x / 100.0) / div;
        let sy = fs_scale.scale_y * event_font_scale * (st.scale_y / 100.0) / div;
        if sx == 0.0 || sy == 0.0 {
            continue;
        }
        est_scale = est_scale.max(sx.abs()).max(sy.abs());
        let outline = parse_drawing_outline(&rd.commands);
        if outline.is_empty() {
            continue;
        }
        let Some(cbox) = outline.parser_cbox() else {
            continue;
        };
        let cbox_w = (cbox[2] - cbox[0]) as f64;
        let cbox_h = (cbox[3] - cbox[1]) as f64;
        let lrint32 =
            |v: f64| -> i32 { v.round_ties_even().clamp(i32::MIN as f64, i32::MAX as f64) as i32 };
        let adv_26 = lrint32(cbox_w * sx);
        let asc_26 = lrint32((cbox_h - st.pbo * 64.0) * sy);
        let desc_26 = lrint32((st.pbo * 64.0) * sy);
        let advance_px = adv_26 as f64 / 64.0;
        let asc_line_px = asc_26.max(0) as f64 / 64.0;
        let desc_line_px = desc_26.max(0) as f64 / 64.0;
        let total_h = asc_line_px + desc_line_px;
        let y_offset_px = -((cbox_h - st.pbo * 64.0) * sy) / 64.0;
        let asc_spec_px = asc_26 as f64 / 64.0;

        let origin_x = if let Some((px, _)) = meta.pos {
            let ax = px * fs_scale.scale_x;
            match col {
                0 => ax,
                1 => ax - advance_px * 0.5,
                _ => ax - advance_px,
            }
        } else {
            let avail_w = cfg.frame_w as f64 - eff_ml - eff_mr;
            match col {
                0 => eff_ml,
                1 => eff_ml + (avail_w - advance_px) * 0.5,
                _ => cfg.frame_w as f64 - eff_mr - advance_px,
            }
        };
        let block_top = if let Some((_, py)) = meta.pos {
            let ay = py * fs_scale.scale_y;
            match row {
                0 => ay - total_h,
                1 => ay - total_h * 0.5,
                _ => ay,
            }
        } else {
            let base_y = match row {
                0 => cfg.frame_h as f64 - eff_mv - total_h,
                1 => (cfg.frame_h as f64 - total_h) * 0.5,
                _ => eff_mv,
            };
            base_y + cfg.line_position * 0.01 * cfg.frame_h as f64
        };
        let baseline_y = block_top + asc_line_px;

        expand_bbox(
            &mut event_bbox,
            origin_x as f32,
            block_top as f32,
            (origin_x + advance_px) as f32,
            (block_top + total_h) as f32,
        );
        let fax_eff = if st.scale_y != 0.0 {
            st.fax * st.scale_x / st.scale_y
        } else {
            0.0
        };
        let fay_eff = if st.scale_x != 0.0 {
            st.fay * st.scale_y / st.scale_x
        } else {
            0.0
        };
        drawings.push(PositionedDrawing {
            commands: rd.commands,
            outline,
            x_px: origin_x as f32,
            y_px: baseline_y as f32,
            scale_x: sx as f32,
            scale_y: sy as f32,
            y_offset_px: y_offset_px as f32,
            asc_px: asc_spec_px as f32,
            fill_color: ass_colour_to_rgba_u32(st.primary_colour),
            outline_color: ass_colour_to_rgba_u32(st.outline_colour),
            shadow_color: ass_colour_to_rgba_u32(st.back_colour),
            bord_x_px: (st.bord_x * bsx) as f32,
            bord_y_px: (st.bord_y * bsy) as f32,
            shad_x_px: (st.shad_x * bsx) as f32,
            shad_y_px: (st.shad_y * bsy) as f32,
            be: st.be,
            blur_x_px: (st.blur * blx) as f32,
            blur_y_px: (st.blur * bly) as f32,
            frx: st.frx,
            fry: st.fry,
            frz: st.frz,
            fax: fax_eff,
            fay: fay_eff,
            border_style: st.border_style,
        });
    }

    if glyphs.is_empty() && line_boxes.is_empty() && drawings.is_empty() {
        return None;
    }

    let (org_x, org_y) = if let Some((ox, oy)) = meta.org {
        (
            (ox * fs_scale.scale_x) as f32,
            (oy * fs_scale.scale_y) as f32,
        )
    } else if meta.pos.is_some() {
        (default_anchor_x, default_anchor_y)
    } else if let Some((bx0, by0, bx1, by1)) = event_bbox {
        let ox = match col {
            0 => bx0,
            1 => (bx0 + bx1) * 0.5,
            _ => bx1,
        };
        let oy = match row {
            0 => by1,
            1 => (by0 + by1) * 0.5,
            _ => by0,
        };
        (ox, oy)
    } else {
        (default_anchor_x, default_anchor_y)
    };

    // Camera distance calibrated against libass 0.17.1 (312.5 in PlayResY=720 frame coords).
    let z_cam = 312.5 * fs_scale.blur_scale_y * event_font_scale;
    let near_plane = 10.0 * fs_scale.blur_scale_y * event_font_scale;

    Some(BuiltEvent {
        positioned: PositionedEvent {
            glyphs,
            line_boxes,
            drawings,
            opacity,
            clip: active_clip,
            org_x,
            org_y,
            z_cam,
            near_plane,
            est_scale,
            time_varying,
        },
        bbox: event_bbox,
        collision_rect,
        align_group,
        is_positioned: meta.is_positioned,
        margin_v: eff_mv as f32,
        layer: ev.layer,
        start_ms: ev.start_ms,
        end_ms: ev.start_ms.saturating_add(ev.duration_ms),
        is_active_now,
    })
}

/// Structural key for the shaped/wrapped/reordered geometry of one event.
///
/// Excludes time-varying properties that do not affect glyph geometry (colors, alpha,
/// opacity, karaoke progress), so color/fade/sweep animation reuses the cached lines.
#[allow(clippy::too_many_arguments)]
fn shape_cache_key(
    lib: &Library,
    track: &ParsedTrack,
    global_font_scale: f64,
    fs_scale: &FrameScale,
    wrap_style: i32,
    max_w_px: f32,
    has_no_drawings: bool,
    styles: &[ResolvedStyle],
    paragraphs: &[Vec<StyledChar>],
    default_family: Option<&str>,
) -> u64 {
    let mut h = FxHasher64::default();
    default_family.hash(&mut h);
    lib.font_generation.hash(&mut h);
    track.fonts.len().hash(&mut h);
    for f in &track.fonts {
        f.name.hash(&mut h);
        f.data.len().hash(&mut h);
        (f.data.as_ref().as_ptr() as usize).hash(&mut h);
    }
    fs_scale.scale_x.to_bits().hash(&mut h);
    fs_scale.scale_y.to_bits().hash(&mut h);
    fs_scale.par.to_bits().hash(&mut h);
    global_font_scale.to_bits().hash(&mut h);
    track.features.hash(&mut h);
    track.info.kerning.hash(&mut h);
    wrap_style.hash(&mut h);
    max_w_px.to_bits().hash(&mut h);
    has_no_drawings.hash(&mut h);
    styles.len().hash(&mut h);
    for st in styles {
        st.font_name.hash(&mut h);
        st.font_size.to_bits().hash(&mut h);
        st.bold.hash(&mut h);
        st.italic.hash(&mut h);
        st.scale_x.to_bits().hash(&mut h);
        st.scale_y.to_bits().hash(&mut h);
        st.spacing.to_bits().hash(&mut h);
    }
    paragraphs.len().hash(&mut h);
    for para in paragraphs {
        para.len().hash(&mut h);
        for sc in para {
            (sc.ch as u32).hash(&mut h);
            sc.style_idx.hash(&mut h);
        }
    }
    h.finish()
}

fn karaoke_meta(paragraphs: &[Vec<StyledChar>], g: &LogicalGlyph) -> (u32, f32, bool, bool) {
    paragraphs
        .get(g.para_idx as usize)
        .and_then(|p| p.get(g.source_idx as usize))
        .map(|sc| {
            (
                sc.karaoke_span_id,
                sc.karaoke_prog,
                sc.karaoke_is_sweep,
                sc.karaoke_is_outline,
            )
        })
        .unwrap_or((0, 1.0, false, false))
}

struct BoundsPen(BezPath);

impl OutlinePen for BoundsPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((x as f64, y as f64));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((x as f64, y as f64));
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0
            .quad_to((cx0 as f64, cy0 as f64), (x as f64, y as f64));
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.curve_to(
            (cx0 as f64, cy0 as f64),
            (cx1 as f64, cy1 as f64),
            (x as f64, y as f64),
        );
    }
    fn close(&mut self) {
        self.0.close_path();
    }
}

/// Control-point x extents of a shaped glyph after libass's oblique and
/// synthetic-bold outline transforms, in 26.6 layout pixels.
fn glyph_x_extents_26_6(
    lib: &Library,
    embedded: &[crate::parser::EmbeddedFont],
    g: &LogicalGlyph,
) -> Option<(i32, i32)> {
    let (bytes, face_index) = lib.font_bytes_with_embedded(g.font_id, embedded)?;
    let font = FontRef::from_index(&bytes, face_index).ok()?;
    let outlines = font.outline_glyphs();
    let outline = outlines.get(skrifa::GlyphId::new(g.glyph_id as u32))?;
    let mut pen = BoundsPen(BezPath::new());
    let settings = DrawSettings::unhinted(Size::new(g.em_size_px), LocationRef::default());
    outline.draw(settings, &mut pen).ok()?;
    let shear = if g.faux_italic {
        12.0_f64.to_radians().tan()
    } else {
        0.0
    };
    let mut xmin = f64::INFINITY;
    let mut xmax = f64::NEG_INFINITY;
    let mut add = |p: kurbo::Point| {
        let x = p.x + shear * p.y;
        xmin = xmin.min(x);
        xmax = xmax.max(x);
    };
    for el in pen.0.elements() {
        match *el {
            PathEl::MoveTo(p) | PathEl::LineTo(p) => add(p),
            PathEl::QuadTo(p1, p2) => {
                add(p1);
                add(p2);
            }
            PathEl::CurveTo(p1, p2, p3) => {
                add(p1);
                add(p2);
                add(p3);
            }
            PathEl::ClosePath => {}
        }
    }
    if !xmax.is_finite() {
        return Some((0, 0));
    }
    if g.faux_bold {
        let em26 = (g.em_size_px as f64 * 64.0).round() as i64;
        let str_units = em26 / 64;
        let half = (str_units / 2) as f64 / 64.0;
        // Our embolden approximation shifts/expands right by 2*half; the real
        // FreeType transform grows x_max by roughly the same amount.
        xmax += 2.0 * half;
    }
    let sx = g.scale_x as f64;
    Some((
        Fixed26_6::from_f64(xmin * sx).0,
        Fixed26_6::from_f64(xmax * sx).0,
    ))
}

#[allow(clippy::too_many_arguments)]
fn shape_paragraph(
    lib: &Library,
    para: &[StyledChar],
    styles: &[ResolvedStyle],
    embedded: &[crate::parser::EmbeddedFont],
    fs_scale: &FrameScale,
    global_font_scale: f64,
    kerning: bool,
    features: u32,
    default_family: Option<&str>,
    para_idx: u32,
) -> Vec<LogicalGlyph> {
    let text: String = para.iter().map(|sc| sc.ch).collect();
    // libass only performs UAX #9 N0 bracket-pair resolution when
    // ASS_FEATURE_BIDI_BRACKETS is enabled; default FriBidi calls pass null bracket types.
    struct BidiDataSource {
        match_brackets: bool,
    }
    impl unicode_bidi::BidiDataSource for BidiDataSource {
        fn bidi_class(&self, c: char) -> unicode_bidi::BidiClass {
            unicode_bidi::HardcodedBidiData.bidi_class(c)
        }
        fn bidi_matched_opening_bracket(
            &self,
            c: char,
        ) -> Option<unicode_bidi::data_source::BidiMatchedOpeningBracket> {
            if self.match_brackets {
                unicode_bidi::HardcodedBidiData.bidi_matched_opening_bracket(c)
            } else {
                None
            }
        }
    }
    let bidi_data = BidiDataSource {
        match_brackets: (features
            & crate::parser::feature_mask(crate::parser::ASS_FEATURE_BIDI_BRACKETS).unwrap_or(0))
            != 0,
    };
    let bidi = BidiInfo::new_with_data_source(&bidi_data, &text, Some(unicode_bidi::Level::ltr()));
    let mut levels: Vec<u8> = Vec::with_capacity(para.len());
    let mut byte_pos = 0usize;
    for sc in para {
        levels.push(bidi.levels.get(byte_pos).map(|l| l.number()).unwrap_or(0));
        byte_pos += sc.ch.len_utf8();
    }

    struct ResolvedChar<'a> {
        sc: &'a StyledChar,
        source_idx: u32,
        style_idx: usize,
        level: u8,
        font_id: FontId,
        faux_bold: bool,
        faux_italic: bool,
        font_size_bits: u64,
        spacing_bits: u64,
        scale_x_bits: u64,
        scale_y_bits: u64,
    }
    let mut rchars = Vec::with_capacity(para.len());
    for (source_idx, (sc, &lvl)) in para.iter().zip(levels.iter()).enumerate() {
        let st = &styles[sc.style_idx];
        let req_w = st.weight();
        let req_it = st.italic;
        let Some((prim_id, _, _)) = lib.resolve_with_embedded_fallback(
            &st.font_name,
            req_w,
            req_it,
            embedded,
            default_family,
        ) else {
            continue;
        };
        let (fid, actual_w, actual_it) =
            lib.fallback_for_char(prim_id, sc.ch, req_w, req_it, embedded);
        rchars.push(ResolvedChar {
            sc,
            source_idx: source_idx as u32,
            style_idx: sc.style_idx,
            level: lvl,
            font_id: fid,
            faux_bold: req_w >= 600 && actual_w < 600,
            faux_italic: req_it && !actual_it,
            font_size_bits: st.font_size.to_bits(),
            spacing_bits: st.spacing.to_bits(),
            scale_x_bits: st.scale_x.to_bits(),
            scale_y_bits: st.scale_y.to_bits(),
        });
    }

    let mut out = Vec::with_capacity(rchars.len());
    let mut start = 0usize;
    while start < rchars.len() {
        let key = (
            rchars[start].font_id,
            rchars[start].font_size_bits,
            rchars[start].spacing_bits,
            rchars[start].scale_x_bits,
            rchars[start].scale_y_bits,
            rchars[start].level,
            rchars[start].faux_bold,
            rchars[start].faux_italic,
        );
        let mut end = start + 1;
        while end < rchars.len()
            && (
                rchars[end].font_id,
                rchars[end].font_size_bits,
                rchars[end].spacing_bits,
                rchars[end].scale_x_bits,
                rchars[end].scale_y_bits,
                rchars[end].level,
                rchars[end].faux_bold,
                rchars[end].faux_italic,
            ) == key
        {
            end += 1;
        }
        let run = &rchars[start..end];
        let Some((bytes, face_index)) = lib.font_bytes_with_embedded(key.0, embedded) else {
            start = end;
            continue;
        };
        let Ok(sk_font) = FontRef::from_index(&bytes, face_index) else {
            start = end;
            continue;
        };
        let (ascent, descent, upem) = win_metrics(&sk_font);
        let win_sum = (ascent + descent).max(1.0);
        let st0 = &styles[run[0].style_idx];
        let target_px_y = st0.font_size * fs_scale.scale_y * global_font_scale;
        let em_size_px = target_px_y * (upem / win_sum);
        let sx = (st0.scale_x / 100.0) * fs_scale.par;
        let sy = st0.scale_y / 100.0;
        let upem_to_px_y = em_size_px / upem;
        let upem_to_px_x = upem_to_px_y * sx;
        let spacing_px = st0.spacing * fs_scale.scale_x * global_font_scale * (st0.scale_x / 100.0);
        let asc_px = (ascent * em_size_px / upem * sy) as f32;
        let desc_px = (descent * em_size_px / upem * sy) as f32;

        let mut run_str = String::new();
        let mut byte_to_char_idx = Vec::with_capacity(run.len());
        for (i, rc) in run.iter().enumerate() {
            byte_to_char_idx.push((run_str.len(), i));
            run_str.push(rc.sc.ch);
        }
        let rtl = key.5 % 2 == 1;
        if let Some(mut shaped) = shape_run(Arc::clone(&bytes), face_index, &run_str, rtl, kerning)
        {
            if rtl {
                shaped.reverse();
            }
            for g in shaped {
                let ci = byte_to_char_idx
                    .iter()
                    .rev()
                    .find(|(bo, _)| *bo <= g.cluster as usize)
                    .map(|(_, i)| *i)
                    .unwrap_or(0);
                let rc = &run[ci];
                let glyph_adv_26_6 = Fixed26_6::from_f64(g.x_advance as f64 * upem_to_px_x).0;
                out.push(LogicalGlyph {
                    ch: rc.sc.ch,
                    is_ascii_space: rc.sc.ch == ' ',
                    font_id: key.0,
                    glyph_id: g.glyph_id,
                    adv_26_6: glyph_adv_26_6.saturating_add(Fixed26_6::from_f64(spacing_px).0),
                    glyph_adv_26_6,
                    x_off_26_6: Fixed26_6::from_f64(g.x_offset as f64 * upem_to_px_x).0,
                    y_off_px: (g.y_offset as f64 * upem_to_px_y * sy) as f32,
                    em_size_px: em_size_px as f32,
                    asc_px,
                    desc_px,
                    scale_x: sx as f32,
                    scale_y: sy as f32,
                    faux_bold: key.6,
                    faux_italic: key.7,
                    style_idx: rc.style_idx,
                    para_idx,
                    source_idx: rc.source_idx,
                    bidi_level: key.5,
                    break_after: false,
                    karaoke_span_id: rc.sc.karaoke_span_id,
                    karaoke_prog: rc.sc.karaoke_prog,
                    karaoke_is_sweep: rc.sc.karaoke_is_sweep,
                    karaoke_is_outline: rc.sc.karaoke_is_outline,
                });
            }
        }
        start = end;
    }

    // libass retrieve_glyphs(): when an italic run is followed by an upright
    // glyph, extend the last italic glyph's cluster advance if its slanted
    // outline overhangs the advance width.
    for i in 1..out.len() {
        let prev_italic = styles[out[i - 1].style_idx].italic;
        let cur_italic = styles[out[i].style_idx].italic;
        if !prev_italic || cur_italic {
            continue;
        }
        let mut back = i - 1;
        while let Some((xmin, xmax)) = glyph_x_extents_26_6(lib, embedded, &out[back]) {
            if xmax - xmin == 0 && back > 0 && styles[out[back].style_idx].italic {
                back -= 1;
                continue;
            }
            if xmax > out[back].adv_26_6 {
                out[back].adv_26_6 = xmax;
            }
            break;
        }
    }
    out
}

fn style_breaks_baseline_shear(a: &ResolvedStyle, b: &ResolvedStyle) -> bool {
    a.font_name != b.font_name
        || a.font_size != b.font_size
        || a.primary_colour != b.primary_colour
        || a.secondary_colour != b.secondary_colour
        || a.outline_colour != b.outline_colour
        || a.back_colour != b.back_colour
        || a.bold != b.bold
        || a.italic != b.italic
        || a.underline != b.underline
        || a.strike_out != b.strike_out
        || a.scale_x != b.scale_x
        || a.scale_y != b.scale_y
        || a.spacing != b.spacing
        || a.border_style != b.border_style
        || a.bord_x != b.bord_x
        || a.bord_y != b.bord_y
        || a.shad_x != b.shad_x
        || a.shad_y != b.shad_y
        || a.frx != b.frx
        || a.fry != b.fry
        || a.frz != b.frz
        || a.fax != b.fax
        || a.fay != b.fay
        || a.be != b.be
        || a.blur != b.blur
}

fn win_metrics(font: &FontRef<'_>) -> (f64, f64, f64) {
    let upem = font
        .head()
        .map(|h| h.units_per_em() as f64)
        .unwrap_or(1000.0);
    if let Ok(os2) = font.os2() {
        let asc = os2.us_win_ascent() as f64;
        let desc = os2.us_win_descent() as f64;
        if asc + desc > 0.0 {
            return (asc, desc, upem);
        }
    }
    if let Ok(hhea) = font.hhea() {
        let asc = hhea.ascender().to_i16() as f64;
        let desc = (-hhea.descender().to_i16()) as f64;
        if asc + desc > 0.0 {
            return (asc, desc, upem);
        }
    }
    (upem * 0.8, upem * 0.2, upem)
}

struct ShapedGlyph {
    glyph_id: u16,
    cluster: u32,
    x_advance: i32,
    x_offset: i32,
    y_offset: i32,
}

fn shape_run(
    bytes: Arc<[u8]>,
    face_index: u32,
    text: &str,
    rtl: bool,
    kerning: bool,
) -> Option<Vec<ShapedGlyph>> {
    struct ArcBytes(Arc<[u8]>);
    impl AsRef<[u8]> for ArcBytes {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }
    let blob: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(ArcBytes(bytes));
    let hr_font = harfrust::Font::new(blob, face_index)?;
    let shaper_font = harfrust::ShaperFont::new(&hr_font);
    let mut buf = harfrust::Buffer::new();
    buf.push_str(text);
    buf.set_direction(if rtl {
        harfrust::Direction::RightToLeft
    } else {
        harfrust::Direction::LeftToRight
    });
    buf.guess_segment_properties();
    let no_kern = [harfrust::Feature::new(harfrust::Tag::new(b"kern"), 0, ..)];
    let opts = if kerning {
        harfrust::ShapeOptions::default()
    } else {
        harfrust::ShapeOptions::default().features(&no_kern)
    };
    harfrust::shape(&shaper_font, &mut buf, opts).ok()?;
    let infos = buf.glyph_infos();
    let pos = buf.glyph_positions();
    let mut out = Vec::with_capacity(infos.len());
    for (info, p) in infos.iter().zip(pos.iter()) {
        out.push(ShapedGlyph {
            glyph_id: info.glyph_id as u16,
            cluster: info.cluster,
            x_advance: p.x_advance,
            x_offset: p.x_offset,
            y_offset: p.y_offset,
        });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_x_divides_by_par() {
        let info = ScriptInfo {
            play_res_x: 1280,
            play_res_y: 720,
            ..Default::default()
        };
        let cfg = RenderConfig {
            frame_w: 720,
            frame_h: 480,
            dar: 16.0 / 9.0,
            sar: 1.5,
            aspect_mode: AspectMode::Ratio,
            ..Default::default()
        };
        let s = compute_frame_scale(&info, &cfg).unwrap();
        assert!((s.scale_y - (480.0 / 720.0)).abs() < 1e-6);
        assert!((s.scale_x * 1280.0 - 720.0).abs() < 1e-3);
    }

    #[test]
    fn tag_conflicts_and_reset_semantics() {
        let def = StyleData::default();
        let alt = StyleData {
            name: "Alt".into(),
            primary_colour: 0x0000_FF00,
            ..Default::default()
        };
        let mut st = ResolvedStyle::from(&def);
        st.apply_tag(
            &OverrideTag::Colour {
                index: 1,
                bgr: 0x0000FF,
            },
            &[def.clone(), alt.clone()],
            &def,
        );
        st.apply_tag(
            &OverrideTag::Alpha {
                index: 1,
                alpha: 0x40,
            },
            &[def.clone(), alt.clone()],
            &def,
        );
        assert_eq!(st.primary_colour, 0x4000_00FF);
        st.apply_tag(
            &OverrideTag::Reset(Some("Alt".into())),
            &[def.clone(), alt],
            &def,
        );
        assert_eq!(st.primary_colour, 0x0000_FF00);
    }

    #[test]
    fn selective_override_style_level_blur_and_justify() {
        let lib = Library::new(crate::LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fonts"),
            ],
            ..Default::default()
        });
        let script = "[Script Info]\nPlayResX: 640\nPlayResY: 720\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,20,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,0,1,40,40,40,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Normal dialogue\nDialogue: 1,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(320,360)}Positioned\n";
        let track = crate::parser::parse_script(script.as_bytes());
        let user = StyleData {
            font_name: "DejaVu Sans".into(),
            font_size: 40.0,
            primary_colour: 0x0000_00FF, // red
            outline: 3.0,
            shadow: 0.5,
            ..Default::default()
        };
        let cfg = RenderConfig {
            frame_w: 640,
            frame_h: 720,
            selective_style_override: Some(user),
            selective_override_bits: 1 << 0,
            ..Default::default()
        };
        let frame = layout_frame(&lib, &track, &cfg, 1000);
        assert_eq!(frame.events.len(), 2);
        let fills: Vec<u32> = frame
            .events
            .iter()
            .map(|e| e.glyphs[0].fill_color)
            .collect();
        assert!(fills.contains(&0xFF00_0000));
        assert!(fills.contains(&0xFFFF_FF00));
        let sizes: Vec<f32> = frame.events.iter().map(|e| e.glyphs[0].size_px).collect();
        let big = sizes.iter().copied().fold(0.0f32, f32::max);
        let small = sizes.iter().copied().fold(f32::INFINITY, f32::min);
        assert!(big > small * 4.0);
        // Explicitly positioned event ignores selective override; normal event is red.
        for ev in &frame.events {
            let red = ev.glyphs[0].fill_color == 0xFF00_0000;
            let near_center = (ev.glyphs[0].x_px - 320.0).abs() < 160.0;
            assert_eq!(red, !near_center);
        }

        let justify_script = "[Script Info]\nPlayResX: 640\nPlayResY: 480\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,30,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,0,0,1,40,40,40,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Short\\NLonger line\n";
        let base_track = crate::parser::parse_script(justify_script.as_bytes());
        let cfg = RenderConfig {
            frame_w: 640,
            frame_h: 480,
            ..Default::default()
        };
        let auto = layout_frame(&lib, &base_track, &cfg, 1000);
        let mut right_track = base_track.clone();
        right_track.styles[0].justify = 3;
        right_track.styles[0].blur = 2.0;
        let right = layout_frame(&lib, &right_track, &cfg, 1000);
        assert!(right.events[0].glyphs[0].x_px > auto.events[0].glyphs[0].x_px + 5.0);
        assert!(right.events[0].glyphs[0].blur_x_px > 0.0);
    }

    #[test]
    fn layout_cache_reuses_dynamic_geometry_and_invalidates_scale_tween() {
        let lib = Library::new(crate::LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fonts"),
            ],
            ..Default::default()
        });
        let script = "[Script Info]\nPlayResX: 640\nPlayResY: 480\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(160,140)\\fad(1000,1000)\\t(0,1000,\\c&H00A0FF&)}Alpha\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(160,240)\\kf100}Hi {\\kf100}there\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(160,340)\\t(0,1000,\\fscx200)}Scale\n";
        let track = crate::parser::parse_script(script.as_bytes());
        let cfg = RenderConfig {
            frame_w: 640,
            frame_h: 480,
            ..Default::default()
        };
        let mut cache: LayoutCache = crate::cache::ByteLruCache::new(1024 * 1024);

        type GlyphSnap = (u32, u32, u32, u32, u32, u32);
        let snapshot = |frame: &LayoutFrame| -> Vec<Vec<GlyphSnap>> {
            frame
                .events
                .iter()
                .map(|ev| {
                    ev.glyphs
                        .iter()
                        .map(|g| {
                            (
                                g.x_px.to_bits(),
                                g.y_px.to_bits(),
                                g.fill_color,
                                g.karaoke_prog.to_bits(),
                                g.adv_px.to_bits(),
                                g.scale_x.to_bits(),
                            )
                        })
                        .collect()
                })
                .collect()
        };

        let cached_100 = layout_frame_cached(&lib, &track, &cfg, 100, &mut cache);
        assert_eq!(cache.len(), 3);
        assert_eq!(
            snapshot(&cached_100),
            snapshot(&layout_frame(&lib, &track, &cfg, 100))
        );

        let cached_600 = layout_frame_cached(&lib, &track, &cfg, 600, &mut cache);
        assert_eq!(cache.len(), 4, "only the scale-tween event should miss");
        assert_eq!(
            snapshot(&cached_600),
            snapshot(&layout_frame(&lib, &track, &cfg, 600))
        );

        let (e0a, e0b) = (&cached_100.events[0], &cached_600.events[0]);
        assert_eq!(
            e0a.glyphs
                .iter()
                .map(|g| (g.x_px.to_bits(), g.y_px.to_bits()))
                .collect::<Vec<_>>(),
            e0b.glyphs
                .iter()
                .map(|g| (g.x_px.to_bits(), g.y_px.to_bits()))
                .collect::<Vec<_>>()
        );
        assert_ne!(e0a.opacity, e0b.opacity);
        assert_ne!(e0a.glyphs[0].fill_color, e0b.glyphs[0].fill_color);

        let (e1a, e1b) = (&cached_100.events[1], &cached_600.events[1]);
        assert_eq!(
            e1a.glyphs
                .iter()
                .map(|g| (g.x_px.to_bits(), g.y_px.to_bits()))
                .collect::<Vec<_>>(),
            e1b.glyphs
                .iter()
                .map(|g| (g.x_px.to_bits(), g.y_px.to_bits()))
                .collect::<Vec<_>>()
        );
        assert_ne!(e1a.glyphs[0].karaoke_prog, e1b.glyphs[0].karaoke_prog);

        let (e2a, e2b) = (&cached_100.events[2], &cached_600.events[2]);
        assert_ne!(e2a.glyphs[0].scale_x, e2b.glyphs[0].scale_x);
        assert_ne!(
            e2a.glyphs
                .iter()
                .map(|g| g.adv_px.to_bits())
                .collect::<Vec<_>>(),
            e2b.glyphs
                .iter()
                .map(|g| g.adv_px.to_bits())
                .collect::<Vec<_>>()
        );
    }
}
