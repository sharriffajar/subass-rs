//! GPU-ready rasterization: CPU fill/stroke masks with blur and shadow deferred to `ass-gpu`.
//!
//! `ass-core` remains the source of truth for geometry, border, fill subtraction, clip,
//! opacity, and line boxes. For events with `\be`/`\blur`/`\shad`, this module emits raw
//! pre-blur masks and effect parameters so the optional `ass-gpu` crate can run the
//! separable blurs and shadow shift on the GPU before premultiplied compositing.

use std::collections::BTreeMap;
use std::sync::Arc;

use tiny_skia::{FillRule, Transform};

use kurbo::{BezPath, PathEl};

use crate::cache::{GlyphBitmapCache, OutlineCache};
use crate::fonts::Library;
use crate::layout::{PositionedDrawing, PositionedEvent, PositionedGlyph};
use crate::parser::EmbeddedFont;
use crate::{ImageKind, RenderConfig, RenderedImage};

use super::{
    EventGeometry, GlyphCacheBuild, GlyphCacheLayout, OutlineKey, alloc_mask, alloc_zero_vec,
    build_glyph_cache_layout, can_use_glyph_cache, collect_event_geometry, finalize_and_emit,
    kurbo_to_tiny_skia, stroke_path_anisotropic,
};

/// Karaoke sweep split applied after blur and before clip/opacity on the GPU.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuSweep {
    /// Frame-space x coordinate of the sweep boundary.
    pub split_x: f32,
    /// Right-to-left sweep (`true`) or left-to-right (`false`).
    pub rtl: bool,
    /// Emit the lit primary side (`true`) or the unlit secondary remainder (`false`).
    pub primary: bool,
}

/// Analytic rectangular `\clip` / `\iclip` evaluated in `finalize.wgsl` without
/// allocating or uploading a per-pixel clip mask texture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuRectClip {
    /// Left bound in layer-local pixel coordinates.
    pub left: f32,
    /// Top bound in layer-local pixel coordinates.
    pub top: f32,
    /// Right bound in layer-local pixel coordinates.
    pub right: f32,
    /// Bottom bound in layer-local pixel coordinates.
    pub bottom: f32,
    /// Invert the clip (`\iclip`).
    pub inverse: bool,
}

/// Raw CPU-rasterized alpha layer with blur/shadow/clip/opacity deferred to the GPU.
///
/// `alpha` covers `[x, x + w) x [y, y + h)` at one byte per pixel with `stride` bytes per
/// row. `cutout` (outline fill subtraction) and `clip` (event `\clip`/`\iclip` coverage)
/// use the same canvas dimensions and stride. Blur is applied before optional sweep split,
/// shadow translation, and cutout/clip/opacity, matching the CPU rasterizer's order.
#[derive(Debug, Clone)]
pub struct GpuEffectLayer {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub stride: usize,
    /// Shared raw coverage mask (`Arc` avoids copying when reused across shadow/outline/sweep).
    pub alpha: Arc<Vec<u8>>,
    /// Shared optional outline fill-subtraction mask.
    pub cutout: Option<Arc<Vec<u8>>>,
    /// Shared optional event `\clip`/`\iclip` mask.
    pub clip: Option<Arc<Vec<u8>>>,
    /// Optional flattened closed path segments `[x0, y0, x1, y1]` in layer-local coordinates.
    ///
    /// When `Some`, `ass-gpu` rasterizes `slot.source` directly on the GPU via
    /// `VectorFillRasterizer` instead of uploading `alpha` from CPU.
    pub source_segments: Option<Arc<Vec<[f32; 4]>>>,
    /// Optional anisotropic stroke radii `[rx, ry]` for `source_segments`.
    ///
    /// When `None`, `source_segments` is rasterized as a non-zero winding fill.
    /// When `Some([rx, ry])`, `source_segments` is rasterized as a round-cap,
    /// round-join anisotropic stroke matching `stroke_path_anisotropic`.
    pub source_stroke: Option<[f32; 2]>,
    /// Optional flattened closed path segments for GPU outline cutout subtraction.
    ///
    /// When `Some`, `ass-gpu` rasterizes the cutout mask directly on the GPU instead
    /// of uploading `cutout` from CPU.
    pub cutout_segments: Option<Arc<Vec<[f32; 4]>>>,
    /// Optional analytic rectangular `\clip`/`\iclip` in layer-local coordinates.
    pub clip_rect: Option<GpuRectClip>,
    /// Optional flattened closed path segments for GPU vector `\clip`/`\iclip`.
    pub clip_segments: Option<Arc<Vec<[f32; 4]>>>,
    /// Invert [`Self::clip_segments`] (`\iclip`).
    pub clip_inverse: bool,
    pub color: u32,
    pub kind: ImageKind,
    /// `\be` binomial passes (`0..=16`).
    pub blur_be: i32,
    /// Effective `\blur` sigma (`max(blur_x_px, blur_y_px)`), clamped by the GPU.
    pub blur_sigma: f32,
    /// Integer shadow offset applied after blur (positive moves right/down).
    pub offset_x: i32,
    pub offset_y: i32,
    pub opacity: f32,
    /// Optional karaoke sweep split (`\kf`/`\K`) applied after blur.
    pub sweep: Option<GpuSweep>,
}

/// Flattened closed line segments `[x0, y0, x1, y1]` in layer-local pixel coordinates
/// for GPU non-zero winding fill rasterization.
#[derive(Debug, Clone)]
pub struct GpuVectorFill {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    /// Flattened directed segments `[x0, y0, x1, y1]` relative to `(x, y)`.
    pub segments: Vec<[f32; 4]>,
    pub color: u32,
    pub kind: ImageKind,
}

/// Flatten a `kurbo::BezPath` into closed non-horizontal line segments `[x0, y0, x1, y1]`
/// shifted by `(tx_x, tx_y)` for GPU non-zero winding fill rasterization.
pub fn flatten_bezpath_to_segments(
    path: &BezPath,
    tx_x: f32,
    tx_y: f32,
    tolerance: f64,
) -> Vec<[f32; 4]> {
    let mut segs = Vec::new();
    let mut start: Option<(f32, f32)> = None;
    let mut cur: Option<(f32, f32)> = None;
    let push_seg = |segs: &mut Vec<[f32; 4]>, a: (f32, f32), b: (f32, f32)| {
        if (b.1 - a.1).abs() >= 1e-6 && a.0.is_finite() && a.1.is_finite() && b.0.is_finite() && b.1.is_finite() {
            segs.push([a.0, a.1, b.0, b.1]);
        }
    };
    let tol = tolerance.max(0.05);
    kurbo::flatten(path.iter(), tol, |el| match el {
        PathEl::MoveTo(p) => {
            if let (Some(c), Some(s)) = (cur, start) {
                push_seg(&mut segs, c, s);
            }
            let pt = (p.x as f32 + tx_x, p.y as f32 + tx_y);
            start = Some(pt);
            cur = Some(pt);
        }
        PathEl::LineTo(p) => {
            let pt = (p.x as f32 + tx_x, p.y as f32 + tx_y);
            if let Some(c) = cur {
                push_seg(&mut segs, c, pt);
            }
            cur = Some(pt);
        }
        PathEl::ClosePath => {
            if let (Some(c), Some(s)) = (cur, start) {
                push_seg(&mut segs, c, s);
            }
            cur = start;
        }
        _ => {}
    });
    if let (Some(c), Some(s)) = (cur, start) {
        push_seg(&mut segs, c, s);
    }
    segs
}

/// Flatten a `kurbo::BezPath` into line segments `[x0, y0, x1, y1]` shifted by
/// `(tx_x, tx_y)` for GPU anisotropic stroke rasterization.
///
/// Unlike [`flatten_bezpath_to_segments`], this retains horizontal segments because
/// their stroke extends vertically by `±ry`.
pub fn flatten_bezpath_to_stroke_segments(
    path: &BezPath,
    tx_x: f32,
    tx_y: f32,
    tolerance: f64,
) -> Vec<[f32; 4]> {
    let mut segs = Vec::new();
    let mut start: Option<(f32, f32)> = None;
    let mut cur: Option<(f32, f32)> = None;
    let push_seg = |segs: &mut Vec<[f32; 4]>, a: (f32, f32), b: (f32, f32)| {
        if a.0.is_finite()
            && a.1.is_finite()
            && b.0.is_finite()
            && b.1.is_finite()
            && ((b.0 - a.0).abs() >= 1e-6 || (b.1 - a.1).abs() >= 1e-6)
        {
            segs.push([a.0, a.1, b.0, b.1]);
        }
    };
    let tol = tolerance.max(0.05);
    kurbo::flatten(path.iter(), tol, |el| match el {
        PathEl::MoveTo(p) => {
            let pt = (p.x as f32 + tx_x, p.y as f32 + tx_y);
            start = Some(pt);
            cur = Some(pt);
        }
        PathEl::LineTo(p) => {
            let pt = (p.x as f32 + tx_x, p.y as f32 + tx_y);
            if let Some(c) = cur {
                push_seg(&mut segs, c, pt);
            }
            cur = Some(pt);
        }
        PathEl::ClosePath => {
            if let (Some(c), Some(s)) = (cur, start) {
                push_seg(&mut segs, c, s);
            }
            cur = start;
        }
        _ => {}
    });
    segs
}

/// One layer in a GPU-rendered frame, preserving CPU emission order.
#[derive(Debug, Clone)]
pub enum GpuLayer {
    /// Already finalized 8-bit layer (no blur or shadow to defer).
    Image(RenderedImage),
    /// Raw mask plus GPU blur/shadow/clip/opacity effect parameters.
    Effect(GpuEffectLayer),
}

fn glyph_has_effects(g: &PositionedGlyph) -> bool {
    if g.be > 0
        || (g.blur_x_px.is_finite() && g.blur_x_px > 0.0)
        || (g.blur_y_px.is_finite() && g.blur_y_px > 0.0)
    {
        return true;
    }
    g.border_style == 1
        && (g.shad_x_px != 0.0 || g.shad_y_px != 0.0)
        && (g.shadow_color & 0xFF) < 0xFF
}

fn drawing_has_effects(d: &PositionedDrawing) -> bool {
    if d.be > 0
        || (d.blur_x_px.is_finite() && d.blur_x_px > 0.0)
        || (d.blur_y_px.is_finite() && d.blur_y_px > 0.0)
    {
        return true;
    }
    d.border_style == 1
        && (d.shad_x_px != 0.0 || d.shad_y_px != 0.0)
        && (d.shadow_color & 0xFF) < 0xFF
}

/// Returns whether an event has GPU effect work worth deferring to `ass-gpu`.
///
/// This includes glyph/drawing blur or shadows as well as `BorderStyle = 3` line boxes,
/// whose opaque box and shadow masks are emitted as deferred effect layers.
pub fn event_has_gpu_effects(ev: &PositionedEvent) -> bool {
    !ev.line_boxes.is_empty()
        || ev.glyphs.iter().any(glyph_has_effects)
        || ev.drawings.iter().any(drawing_has_effects)
}

fn rasterize_cached_glyph_event_gpu(
    layout: &GlyphCacheLayout,
    ev: &PositionedEvent,
    cfg: &RenderConfig,
    out: &mut Vec<GpuLayer>,
) {
    let x0 = layout.x0;
    let y0 = layout.y0;
    let w = layout.w;
    let h = layout.h;
    let clip_buf: Option<Arc<Vec<u8>>> = ev.clip.as_ref().map(|clip| {
        let mut mask = vec![255u8; layout.len()];
        super::clip::apply_clip(clip, x0, y0, w, h, &mut mask);
        Arc::new(mask)
    });

    let mut rendered_outlines: BTreeMap<OutlineKey, Arc<Vec<u8>>> = BTreeMap::new();
    for (okey, idxs) in &layout.outline_groups {
        let Some(buf) = layout.compose(idxs, true) else {
            return;
        };
        rendered_outlines.insert(*okey, Arc::new(buf));
    }

    // 1. Shadow layers (2): defer the shift, clip, and opacity to the GPU.
    for ((color, sx_q, sy_q, bx_q, by_q, _be, _blur_q), (idxs, has_bord)) in &layout.shadow_groups {
        if (*color & 0xFF) >= 0xFF || ev.opacity <= 0.0 {
            continue;
        }
        let sx = (*sx_q as f32 / 64.0).round() as i32;
        let sy = (*sy_q as f32 / 64.0).round() as i32;
        let reused = if *has_bord {
            rendered_outlines
                .iter()
                .find(|(k, _)| k.1 == *bx_q && k.2 == *by_q && k.3 == 0 && k.4 == 0)
                .map(|(_, b)| b)
        } else {
            None
        };
        let src_buf: Arc<Vec<u8>> = if let Some(b) = reused
            && layout.outline_groups.len() == 1
        {
            Arc::clone(b)
        } else {
            let Some(b) = layout.compose(idxs, *has_bord) else {
                return;
            };
            Arc::new(b)
        };
        if !src_buf.iter().any(|&a| a > 0) {
            continue;
        }
        out.push(GpuLayer::Effect(GpuEffectLayer {
            x: x0,
            y: y0,
            w,
            h,
            stride: w as usize,
            alpha: src_buf,
            cutout: None,
            clip: clip_buf.clone(),
            source_segments: None,
            source_stroke: None,
            cutout_segments: None,
            clip_rect: None,
            clip_segments: None,
            clip_inverse: false,
            color: *color,
            kind: ImageKind::Shadow,
            blur_be: 0,
            blur_sigma: 0.0,
            offset_x: sx,
            offset_y: sy,
            opacity: ev.opacity,
            sweep: None,
        }));
    }

    // 2. Outline layers (1): defer cutout subtraction, clip, and opacity to the GPU.
    let mut fill_all_buf: Option<Arc<Vec<u8>>> = if layout.outline_groups.is_empty() {
        None
    } else {
        let Some(buf) = layout.compose(&layout.fill_all_indices, false) else {
            return;
        };
        Some(Arc::new(buf))
    };
    let needs_gpu_finalize = ev.clip.is_some() || ev.opacity < 0.9999;
    for (okey, buf) in rendered_outlines {
        let color = okey.0;
        if (color & 0xFF) >= 0xFF || ev.opacity <= 0.0 {
            continue;
        }
        if !buf.iter().any(|&a| a > 0) {
            continue;
        }
        out.push(GpuLayer::Effect(GpuEffectLayer {
            x: x0,
            y: y0,
            w,
            h,
            stride: w as usize,
            alpha: buf,
            cutout: fill_all_buf.clone(),
            clip: clip_buf.clone(),
            source_segments: None,
            source_stroke: None,
            cutout_segments: None,
            clip_rect: None,
            clip_segments: None,
            clip_inverse: false,
            color,
            kind: ImageKind::Outline,
            blur_be: 0,
            blur_sigma: 0.0,
            offset_x: 0,
            offset_y: 0,
            opacity: ev.opacity,
            sweep: None,
        }));
    }

    // 3. Character fill layers (0): defer clip and opacity to the GPU when active.
    let reuse_fill_all =
        fill_all_buf.is_some() && layout.fill_groups.len() == 1 && layout.sweep_groups.is_empty();
    let emit_fill = |out: &mut Vec<GpuLayer>, buf: Arc<Vec<u8>>, color: u32| {
        if (color & 0xFF) >= 0xFF || ev.opacity <= 0.0 || !buf.iter().any(|&a| a > 0) {
            return;
        }
        if needs_gpu_finalize {
            out.push(GpuLayer::Effect(GpuEffectLayer {
                x: x0,
                y: y0,
                w,
                h,
                stride: w as usize,
                alpha: buf,
                cutout: None,
                clip: clip_buf.clone(),
                source_segments: None,
                source_stroke: None,
                cutout_segments: None,
                clip_rect: None,
                clip_segments: None,
                clip_inverse: false,
                color,
                kind: ImageKind::Character,
                blur_be: 0,
                blur_sigma: 0.0,
                offset_x: 0,
                offset_y: 0,
                opacity: ev.opacity,
                sweep: None,
            }));
        } else {
            let owned = Arc::try_unwrap(buf).unwrap_or_else(|shared| (*shared).clone());
            let mut images = Vec::new();
            finalize_and_emit(
                &mut images,
                x0,
                y0,
                w,
                h,
                owned,
                color,
                ImageKind::Character,
                ev,
                cfg,
            );
            out.extend(images.into_iter().map(GpuLayer::Image));
        }
    };
    if reuse_fill_all {
        let ((color, _, _), _idxs) = layout.fill_groups.iter().next().expect("one fill group");
        let buf = fill_all_buf.take().expect("fill_all mask");
        emit_fill(out, buf, *color);
    } else {
        for ((color, _, _), idxs) in &layout.fill_groups {
            if (color & 0xFF) >= 0xFF {
                continue;
            }
            let Some(buf) = layout.compose(idxs, false) else {
                return;
            };
            emit_fill(out, Arc::new(buf), *color);
        }
    }

    // 4. Partially swept karaoke (\kf/\K) dual-color fills split on the GPU.
    for item in &layout.sweep_groups {
        let Some(base) = layout.compose(&item.glyphs, false) else {
            return;
        };
        emit_sweep_pair_gpu(
            out,
            x0,
            y0,
            w,
            h,
            Arc::new(base),
            clip_buf.as_ref(),
            item.secondary,
            item.primary,
            0,
            0.0,
            item.split_x,
            item.rtl,
            ev.opacity,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_sweep_pair_gpu(
    out: &mut Vec<GpuLayer>,
    x0: i32,
    y0: i32,
    w: u32,
    h: u32,
    base_alpha: Arc<Vec<u8>>,
    clip: Option<&Arc<Vec<u8>>>,
    secondary: u32,
    primary: u32,
    blur_be: i32,
    blur_sigma: f32,
    split_x: f32,
    rtl: bool,
    opacity: f32,
) {
    if w == 0 || h == 0 || opacity <= 0.0 || !base_alpha.iter().any(|&a| a > 0) {
        return;
    }
    let clip_buf = clip.cloned();
    let be = blur_be.clamp(0, 16);
    let mut push = |color: u32, primary_side: bool| {
        if (color & 0xFF) >= 0xFF {
            return;
        }
        out.push(GpuLayer::Effect(GpuEffectLayer {
            x: x0,
            y: y0,
            w,
            h,
            stride: w as usize,
            alpha: Arc::clone(&base_alpha),
            cutout: None,
            clip: clip_buf.clone(),
            source_segments: None,
            source_stroke: None,
            cutout_segments: None,
            clip_rect: None,
            clip_segments: None,
            clip_inverse: false,
            color,
            kind: ImageKind::Character,
            blur_be: be,
            blur_sigma,
            offset_x: 0,
            offset_y: 0,
            opacity,
            sweep: Some(GpuSweep {
                split_x,
                rtl,
                primary: primary_side,
            }),
        }));
    };
    push(secondary, false);
    push(primary, true);
}

fn rasterize_line_boxes_gpu(
    boxes: &[super::VisualLineBox],
    ev: &PositionedEvent,
    cfg: &RenderConfig,
    out: &mut Vec<GpuLayer>,
) {
    for b in boxes {
        let be = b.be.clamp(0, 16);
        let sigma = b.blur_x_px.max(b.blur_y_px);
        let bpad = (3.0 * sigma).ceil() as i32 + b.be.max(0) * 2;
        let bx0 = (b.x - b.pad_x).floor() as i32;
        let by0 = (b.y_top - b.pad_y).floor() as i32;
        let bx1 = (b.x + b.width + b.pad_x).ceil() as i32;
        let by1 = (b.y_top + b.height + b.pad_y).ceil() as i32;

        let emit_box =
            |offset_x: i32, offset_y: i32, color: u32, kind: ImageKind, out: &mut Vec<GpuLayer>| {
                if (color & 0xFF) >= 0xFF || ev.opacity <= 0.0 {
                    return;
                }
                let bpad64 = bpad as i64;
                let ox64 = offset_x as i64;
                let oy64 = offset_y as i64;
                let x0 = (bx0 as i64)
                    .min(bx0 as i64 + ox64)
                    .saturating_sub(bpad64)
                    .max(-bpad64 - ox64.abs()) as i32;
                let y0 = (by0 as i64)
                    .min(by0 as i64 + oy64)
                    .saturating_sub(bpad64)
                    .max(-bpad64 - oy64.abs()) as i32;
                let x1 = (bx1 as i64)
                    .max(bx1 as i64 + ox64)
                    .saturating_add(bpad64)
                    .min(cfg.frame_w as i64 + bpad64 + ox64.abs()) as i32;
                let y1 = (by1 as i64)
                    .max(by1 as i64 + oy64)
                    .saturating_add(bpad64)
                    .min(cfg.frame_h as i64 + bpad64 + oy64.abs()) as i32;
                if x1 <= x0 || y1 <= y0 {
                    return;
                }
                let w = (x1 - x0) as u32;
                let h = (y1 - y0) as u32;
                let Some(mut alpha) = alloc_zero_vec(w as usize * h as usize) else {
                    return;
                };
                let fx0 = (bx0 as i64 - x0 as i64).max(0).min(w as i64) as usize;
                let fx1 = (bx1 as i64 - x0 as i64).max(0).min(w as i64) as usize;
                let fy0 = (by0 as i64 - y0 as i64).max(0).min(h as i64) as usize;
                let fy1 = (by1 as i64 - y0 as i64).max(0).min(h as i64) as usize;
                if fx1 <= fx0 || fy1 <= fy0 {
                    return;
                }
                for row in fy0..fy1 {
                    alpha[row * w as usize + fx0..row * w as usize + fx1].fill(255);
                }
                let clip_buf = ev.clip.as_ref().map(|clip| {
                    let mut mask = vec![255u8; w as usize * h as usize];
                    super::clip::apply_clip(clip, x0, y0, w, h, &mut mask);
                    Arc::new(mask)
                });
                out.push(GpuLayer::Effect(GpuEffectLayer {
                    x: x0,
                    y: y0,
                    w,
                    h,
                    stride: w as usize,
                    alpha: Arc::new(alpha),
                    cutout: None,
                    clip: clip_buf,
                    source_segments: None,
                    source_stroke: None,
                    cutout_segments: None,
                    clip_rect: None,
                    clip_segments: None,
                    clip_inverse: false,
                    color,
                    kind,
                    blur_be: be,
                    blur_sigma: sigma,
                    offset_x,
                    offset_y,
                    opacity: ev.opacity,
                    sweep: None,
                }));
            };

        if b.shad_x_px != 0.0 || b.shad_y_px != 0.0 {
            let sx = b.shad_x_px.round() as i32;
            let sy = b.shad_y_px.round() as i32;
            emit_box(sx, sy, b.shadow_color, ImageKind::Shadow, out);
        }
        emit_box(0, 0, b.box_color, ImageKind::Outline, out);
    }
}

/// Rasterize one event into GPU-ready layers.
pub fn rasterize_event_gpu(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
    outline_cache: Option<&mut OutlineCache>,
    glyph_cache: Option<&mut GlyphBitmapCache>,
    out: &mut Vec<GpuLayer>,
) {
    rasterize_event_gpu_inner(lib, ev, embedded, cfg, outline_cache, glyph_cache, false, out);
}

/// Rasterize one event into GPU-ready layers, emitting flattened `source_segments` for
/// uncached character fills and karaoke sweeps so `ass-gpu` rasterizes them directly on GPU.
pub fn rasterize_event_gpu_vector(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
    outline_cache: Option<&mut OutlineCache>,
    glyph_cache: Option<&mut GlyphBitmapCache>,
    out: &mut Vec<GpuLayer>,
) {
    rasterize_event_gpu_inner(lib, ev, embedded, cfg, outline_cache, glyph_cache, true, out);
}

#[allow(clippy::too_many_arguments)]
fn rasterize_event_gpu_inner(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
    mut outline_cache: Option<&mut OutlineCache>,
    glyph_cache: Option<&mut GlyphBitmapCache>,
    use_vector_fills: bool,
    out: &mut Vec<GpuLayer>,
) {
    if !ev.line_boxes.is_empty() {
        rasterize_line_boxes_gpu(&ev.line_boxes, ev, cfg, out);
    }
    if ev.glyphs.is_empty() && ev.drawings.is_empty() {
        return;
    }
    if can_use_glyph_cache(ev)
        && let Some(gcache) = glyph_cache
    {
        match build_glyph_cache_layout(lib, ev, embedded, cfg, outline_cache.as_deref_mut(), gcache)
        {
            GlyphCacheBuild::Ready(layout) => {
                rasterize_cached_glyph_event_gpu(&layout, ev, cfg, out);
                return;
            }
            GlyphCacheBuild::Empty => return,
            GlyphCacheBuild::Failed => {}
        }
    }

    let EventGeometry {
        fill_all,
        fill_groups,
        outline_groups,
        shadow_groups,
        sweep_items,
        max_bord_x,
        max_bord_y,
        max_shad_x,
        max_shad_y,
        max_blur,
        max_be,
    } = collect_event_geometry(lib, ev, embedded, outline_cache);

    let Some(fill_all_path) = kurbo_to_tiny_skia(&fill_all) else {
        return;
    };
    let bounds = fill_all_path.bounds();
    let blur_pad = (3.0 * max_blur).ceil() + (max_be.max(0) as f32) * 2.0 + 2.0;
    let pad_x = max_bord_x.ceil() + max_shad_x.ceil() + blur_pad;
    let pad_y = max_bord_y.ceil() + max_shad_y.ceil() + blur_pad;

    let x0 = (bounds.left() - pad_x).floor().max(-blur_pad) as i32;
    let y0 = (bounds.top() - pad_y).floor().max(-blur_pad) as i32;
    let x1 = (bounds.right() + pad_x)
        .ceil()
        .min(cfg.frame_w as f32 + blur_pad) as i32;
    let y1 = (bounds.bottom() + pad_y)
        .ceil()
        .min(cfg.frame_h as f32 + blur_pad) as i32;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let w = (x1 - x0) as u32;
    let h = (y1 - y0) as u32;
    let pixel_count = w as usize * h as usize;
    let tx = Transform::from_translate(-(x0 as f32), -(y0 as f32));

    let (fill_all_buf, fill_all_segs) = if outline_groups.is_empty() {
            (None, None)
        } else if use_vector_fills {
            let segs = flatten_bezpath_to_segments(&fill_all, -(x0 as f32), -(y0 as f32), 0.15);
            (
                None,
                if segs.is_empty() {
                    None
                } else {
                    Some(Arc::new(segs))
                },
            )
        } else {
            let Some(mut fill_all_mask) = alloc_mask(w, h) else {
                return;
            };
            fill_all_mask.fill_path(&fill_all_path, FillRule::Winding, true, tx);
            (Some(Arc::new(fill_all_mask.take())), None)
        };

    let (clip_rect_opt, clip_segs_opt, clip_inverse, clip_buf) = match ev.clip.as_ref() {
        Some(super::clip::EventClip::Rect {
            inverse,
            x1,
            y1,
            x2,
            y2,
        }) if use_vector_fills => {
            let (left, right) = if x1 <= x2 { (*x1, *x2) } else { (*x2, *x1) };
            let (top, bottom) = if y1 <= y2 { (*y1, *y2) } else { (*y2, *y1) };
            (
                Some(GpuRectClip {
                    left: (left - x0 as f64) as f32,
                    top: (top - y0 as f64) as f32,
                    right: (right - x0 as f64) as f32,
                    bottom: (bottom - y0 as f64) as f32,
                    inverse: *inverse,
                }),
                None,
                false,
                None,
            )
        }
        Some(super::clip::EventClip::Vector {
            inverse,
            scale,
            commands,
            scale_x,
            scale_y,
        }) if use_vector_fills => {
            let shift = ((*scale).clamp(1, 16) - 1) as u32;
            let div = (1u32 << shift) as f64;
            let bez =
                super::drawing::parse_drawing_commands(commands, *scale_x / div, *scale_y / div, 0.0, 0.0);
            if bez.elements().is_empty() {
                if !*inverse {
                    return;
                }
                (None, None, false, None)
            } else {
                let segs = flatten_bezpath_to_segments(&bez, -(x0 as f32), -(y0 as f32), 0.15);
                if segs.is_empty() {
                    if !*inverse {
                        return;
                    }
                    (None, None, false, None)
                } else {
                    (None, Some(Arc::new(segs)), *inverse, None)
                }
            }
        }
        Some(clip) => {
            let mut mask = vec![255u8; pixel_count];
            super::clip::apply_clip(clip, x0, y0, w, h, &mut mask);
            (None, None, false, Some(Arc::new(mask)))
        }
        None => (None, None, false, None),
    };

    let emit_effect = |out: &mut Vec<GpuLayer>,
                       alpha: Arc<Vec<u8>>,
                       cutout: Option<Arc<Vec<u8>>>,
                       color: u32,
                       kind: ImageKind,
                       blur_be: i32,
                       blur_sigma: f32,
                       offset_x: i32,
                       offset_y: i32| {
        if (color & 0xFF) >= 0xFF || ev.opacity <= 0.0 {
            return;
        }
        if !alpha.iter().any(|&a| a > 0) {
            return;
        }
        out.push(GpuLayer::Effect(GpuEffectLayer {
            x: x0,
            y: y0,
            w,
            h,
            stride: w as usize,
            alpha,
            cutout,
            clip: clip_buf.clone(),
            source_segments: None,
            source_stroke: None,
            cutout_segments: None,
            clip_rect: clip_rect_opt,
            clip_segments: clip_segs_opt.clone(),
            clip_inverse,
            color,
            kind,
            blur_be,
            blur_sigma,
            offset_x,
            offset_y,
            opacity: ev.opacity,
            sweep: None,
        }));
    };

    let emit_cpu = |out: &mut Vec<GpuLayer>, alpha: Vec<u8>, color: u32, kind: ImageKind| {
        let mut images = Vec::new();
        finalize_and_emit(&mut images, x0, y0, w, h, alpha, color, kind, ev, cfg);
        out.extend(images.into_iter().map(GpuLayer::Image));
    };

    // Raw (unblurred) outline masks or vector stroke segments per unique outline group.
    let stroke_radii = |bx: f32, by: f32| -> Option<[f32; 2]> {
        if bx <= 0.0 && by <= 0.0 {
            return None;
        }
        if (bx - by).abs() < 0.01 {
            Some([bx, bx])
        } else {
            Some([bx.max(0.05), by.max(0.05)])
        }
    };
    type StrokeSegments = (Arc<Vec<[f32; 4]>>, [f32; 2]);
    let mut rendered_outlines: BTreeMap<OutlineKey, Arc<Vec<u8>>> = BTreeMap::new();
    let mut rendered_outline_segs: BTreeMap<OutlineKey, StrokeSegments> = BTreeMap::new();
    for (okey, bez) in &outline_groups {
        let (_, bx_q, by_q, _be, _blur_q) = *okey;
        let bx = bx_q as f32 / 64.0;
        let by = by_q as f32 / 64.0;
        if use_vector_fills {
            let Some(radii) = stroke_radii(bx, by) else {
                continue;
            };
            let segs = flatten_bezpath_to_stroke_segments(bez, -(x0 as f32), -(y0 as f32), 0.15);
            if segs.is_empty() {
                continue;
            }
            rendered_outline_segs.insert(*okey, (Arc::new(segs), radii));
            continue;
        }
        let Some(path) = kurbo_to_tiny_skia(bez) else {
            continue;
        };
        let Some(stroked) = stroke_path_anisotropic(&path, bx, by) else {
            continue;
        };
        let Some(mut m) = alloc_mask(w, h) else {
            continue;
        };
        m.fill_path(&stroked, FillRule::Winding, true, tx);
        rendered_outlines.insert(*okey, Arc::new(m.take()));
    }

    // 1. Shadow layers (2): blur then integer shift, matching the CPU path.
    for ((color, sx_q, sy_q, bx_q, by_q, be, blur_q), (bez, has_bord)) in shadow_groups {
        let sx = (sx_q as f32 / 64.0).round() as i32;
        let sy = (sy_q as f32 / 64.0).round() as i32;
        let sigma = (blur_q as f64 / 64.0) as f32;
        let needs_shadow_gpu =
            be > 0 || sigma > 0.0 || sx != 0 || sy != 0 || ev.clip.is_some() || ev.opacity < 0.9999;
        if use_vector_fills && needs_shadow_gpu {
            if (color & 0xFF) >= 0xFF || ev.opacity <= 0.0 {
                continue;
            }
            let (segs_arc, stroke_opt) = if has_bord {
                let reused = rendered_outline_segs
                    .iter()
                    .find(|(k, _)| k.1 == bx_q && k.2 == by_q && k.3 == be && k.4 == blur_q)
                    .map(|(_, v)| v);
                if let Some((s, r)) = reused
                    && outline_groups.len() == 1
                {
                    (Arc::clone(s), Some(*r))
                } else {
                    let bx = bx_q as f32 / 64.0;
                    let by = by_q as f32 / 64.0;
                    let Some(radii) = stroke_radii(bx, by) else {
                        continue;
                    };
                    let segs = flatten_bezpath_to_stroke_segments(
                        &bez,
                        -(x0 as f32),
                        -(y0 as f32),
                        0.15,
                    );
                    if segs.is_empty() {
                        continue;
                    }
                    (Arc::new(segs), Some(radii))
                }
            } else {
                let segs = flatten_bezpath_to_segments(&bez, -(x0 as f32), -(y0 as f32), 0.15);
                if segs.is_empty() {
                    continue;
                }
                (Arc::new(segs), None)
            };
            out.push(GpuLayer::Effect(GpuEffectLayer {
                x: x0,
                y: y0,
                w,
                h,
                stride: w as usize,
                alpha: Arc::new(Vec::new()),
                cutout: None,
                clip: clip_buf.clone(),
                source_segments: Some(segs_arc),
                source_stroke: stroke_opt,
                cutout_segments: None,
                clip_rect: clip_rect_opt,
                clip_segments: clip_segs_opt.clone(),
                clip_inverse,
                color,
                kind: ImageKind::Shadow,
                blur_be: be,
                blur_sigma: sigma,
                offset_x: sx,
                offset_y: sy,
                opacity: ev.opacity,
                sweep: None,
            }));
            continue;
        }
        let reused = if has_bord {
            rendered_outlines
                .iter()
                .find(|(k, _)| k.1 == bx_q && k.2 == by_q && k.3 == be && k.4 == blur_q)
                .map(|(_, b)| b)
        } else {
            None
        };
        let src_arc: Arc<Vec<u8>> = if let Some(b) = reused
            && outline_groups.len() == 1
        {
            Arc::clone(b)
        } else {
            let Some(path) = kurbo_to_tiny_skia(&bez) else {
                continue;
            };
            let Some(mut m) = alloc_mask(w, h) else {
                continue;
            };
            if has_bord {
                let bx = bx_q as f32 / 64.0;
                let by = by_q as f32 / 64.0;
                if let Some(stroked) = stroke_path_anisotropic(&path, bx, by) {
                    m.fill_path(&stroked, FillRule::Winding, true, tx);
                }
            } else {
                m.fill_path(&path, FillRule::Winding, true, tx);
            }
            Arc::new(m.take())
        };
        if needs_shadow_gpu {
            emit_effect(
                out,
                src_arc,
                None,
                color,
                ImageKind::Shadow,
                be,
                sigma,
                sx,
                sy,
            );
        } else {
            let owned = Arc::try_unwrap(src_arc).unwrap_or_else(|shared| (*shared).clone());
            emit_cpu(out, owned, color, ImageKind::Shadow);
        }
    }

    // 2. Outline layers (1): blur, then subtract raw fill coverage, clip and opacity on GPU.
    let needs_gpu_finalize = ev.clip.is_some() || ev.opacity < 0.9999;
    for (okey, (segs, radii)) in rendered_outline_segs {
        let color = okey.0;
        let (_, _, _, be, blur_q) = okey;
        if (color & 0xFF) >= 0xFF || ev.opacity <= 0.0 {
            continue;
        }
        let sigma = (blur_q as f64 / 64.0) as f32;
        out.push(GpuLayer::Effect(GpuEffectLayer {
            x: x0,
            y: y0,
            w,
            h,
            stride: w as usize,
            alpha: Arc::new(Vec::new()),
            cutout: fill_all_buf.clone(),
            clip: clip_buf.clone(),
            source_segments: Some(segs),
            source_stroke: Some(radii),
            cutout_segments: fill_all_segs.clone(),
            clip_rect: clip_rect_opt,
            clip_segments: clip_segs_opt.clone(),
            clip_inverse,
            color,
            kind: ImageKind::Outline,
            blur_be: be,
            blur_sigma: sigma,
            offset_x: 0,
            offset_y: 0,
            opacity: ev.opacity,
            sweep: None,
        }));
    }
    for (okey, buf) in rendered_outlines {
        let color = okey.0;
        let (_, _, _, be, blur_q) = okey;
        if (color & 0xFF) >= 0xFF {
            continue;
        }
        let sigma = (blur_q as f64 / 64.0) as f32;
        if be > 0 || sigma > 0.0 || fill_all_buf.is_some() || needs_gpu_finalize {
            emit_effect(
                out,
                buf,
                fill_all_buf.clone(),
                color,
                ImageKind::Outline,
                be,
                sigma,
                0,
                0,
            );
        } else if buf.iter().any(|&a| a > 0) {
            let owned = Arc::try_unwrap(buf).unwrap_or_else(|shared| (*shared).clone());
            emit_cpu(out, owned, color, ImageKind::Outline);
        }
    }

    // 3. Character fill layers (0). With a border, fill is unblurred even when the border blurs.
    for ((color, be, blur_q), bez) in fill_groups {
        if (color & 0xFF) >= 0xFF || ev.opacity <= 0.0 {
            continue;
        }
        let sigma = (blur_q as f64 / 64.0) as f32;
        if use_vector_fills && (be > 0 || sigma > 0.0 || needs_gpu_finalize) {
            let segs = flatten_bezpath_to_segments(&bez, -(x0 as f32), -(y0 as f32), 0.15);
            if segs.is_empty() {
                continue;
            }
            out.push(GpuLayer::Effect(GpuEffectLayer {
                x: x0,
                y: y0,
                w,
                h,
                stride: w as usize,
                alpha: Arc::new(Vec::new()),
                cutout: None,
                clip: clip_buf.clone(),
                source_segments: Some(Arc::new(segs)),
                source_stroke: None,
                cutout_segments: None,
                clip_rect: clip_rect_opt,
                clip_segments: clip_segs_opt.clone(),
                clip_inverse,
                color,
                kind: ImageKind::Character,
                blur_be: be,
                blur_sigma: sigma,
                offset_x: 0,
                offset_y: 0,
                opacity: ev.opacity,
                sweep: None,
            }));
            continue;
        }
        let Some(path) = kurbo_to_tiny_skia(&bez) else {
            continue;
        };
        let Some(mut m) = alloc_mask(w, h) else {
            continue;
        };
        m.fill_path(&path, FillRule::Winding, true, tx);
        let buf = m.take();
        if be > 0 || sigma > 0.0 || needs_gpu_finalize {
            emit_effect(
                out,
                Arc::new(buf),
                None,
                color,
                ImageKind::Character,
                be,
                sigma,
                0,
                0,
            );
        } else {
            emit_cpu(out, buf, color, ImageKind::Character);
        }
    }

    // 4. Partially swept karaoke (\kf/\K): blur and split on the GPU in CPU order
    // (unlit secondary first, then lit primary).
    for item in sweep_items {
        if use_vector_fills {
            let segs = flatten_bezpath_to_segments(&item.path, -(x0 as f32), -(y0 as f32), 0.15);
            if segs.is_empty() || w == 0 || h == 0 || ev.opacity <= 0.0 {
                continue;
            }
            let segs_arc = Arc::new(segs);
            let be = item.be.clamp(0, 16);
            let sigma = (item.blur_q as f64 / 64.0) as f32;
            for (color, primary_side) in [(item.secondary, false), (item.primary, true)] {
                if (color & 0xFF) >= 0xFF {
                    continue;
                }
                out.push(GpuLayer::Effect(GpuEffectLayer {
                    x: x0,
                    y: y0,
                    w,
                    h,
                    stride: w as usize,
                    alpha: Arc::new(Vec::new()),
                    cutout: None,
                    clip: clip_buf.clone(),
                    source_segments: Some(Arc::clone(&segs_arc)),
                    source_stroke: None,
                    cutout_segments: None,
                    clip_rect: clip_rect_opt,
                    clip_segments: clip_segs_opt.clone(),
                    clip_inverse,
                    color,
                    kind: ImageKind::Character,
                    blur_be: be,
                    blur_sigma: sigma,
                    offset_x: 0,
                    offset_y: 0,
                    opacity: ev.opacity,
                    sweep: Some(GpuSweep {
                        split_x: item.split_x,
                        rtl: item.rtl,
                        primary: primary_side,
                    }),
                }));
            }
            continue;
        }
        let Some(path) = kurbo_to_tiny_skia(&item.path) else {
            continue;
        };
        let Some(mut m) = alloc_mask(w, h) else {
            continue;
        };
        m.fill_path(&path, FillRule::Winding, true, tx);
        let base = m.take();
        emit_sweep_pair_gpu(
            out,
            x0,
            y0,
            w,
            h,
            Arc::new(base),
            clip_buf.as_ref(),
            item.secondary,
            item.primary,
            item.be,
            (item.blur_q as f64 / 64.0) as f32,
            item.split_x,
            item.rtl,
            ev.opacity,
        );
    }
}

/// Rasterize all events of a laid-out frame into GPU-ready layers without caches.
pub fn rasterize_frame_gpu(
    lib: &Library,
    frame: &crate::layout::LayoutFrame,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
) -> Vec<GpuLayer> {
    let mut layers = Vec::new();
    for ev in &frame.events {
        if ev.opacity <= 0.0 {
            continue;
        }
        if event_has_gpu_effects(ev) {
            rasterize_event_gpu(lib, ev, embedded, cfg, None, None, &mut layers);
        } else {
            let mut images = Vec::new();
            super::rasterize_single_event(lib, ev, embedded, cfg, None, None, &mut images);
            layers.extend(images.into_iter().map(GpuLayer::Image));
        }
    }
    layers
}
