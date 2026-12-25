//! GPU-ready rasterization: CPU fill/stroke masks with blur and shadow deferred to `ass-gpu`.
//!
//! `ass-core` remains the source of truth for geometry, border, fill subtraction, clip,
//! opacity, and line boxes. For events with `\be`/`\blur`/`\shad`, this module emits raw
//! pre-blur masks and effect parameters so the optional `ass-gpu` crate can run the
//! separable blurs and shadow shift on the GPU before premultiplied compositing.

use std::collections::BTreeMap;

use tiny_skia::{FillRule, Transform};

use crate::cache::{GlyphBitmapCache, OutlineCache};
use crate::fonts::Library;
use crate::layout::{PositionedDrawing, PositionedEvent, PositionedGlyph};
use crate::parser::EmbeddedFont;
use crate::{ImageKind, RenderConfig, RenderedImage};

use super::{
    EventGeometry, GlyphCacheBuild, GlyphCacheLayout, OutlineKey, alloc_mask, alloc_zero_vec,
    apply_blur_pair, build_glyph_cache_layout, can_use_glyph_cache, collect_event_geometry,
    emit_cached_sweeps, finalize_and_emit, kurbo_to_tiny_skia, rasterize_line_boxes,
    stroke_path_anisotropic,
};

/// Raw CPU-rasterized alpha layer with blur/shadow/clip/opacity deferred to the GPU.
///
/// `alpha` covers `[x, x + w) x [y, y + h)` at one byte per pixel with `stride` bytes per
/// row. `cutout` (outline fill subtraction) and `clip` (event `\clip`/`\iclip` coverage)
/// use the same canvas dimensions and stride. Blur is applied before shadow translation and
/// before cutout/clip/opacity, matching the CPU rasterizer's order.
#[derive(Debug, Clone)]
pub struct GpuEffectLayer {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub stride: usize,
    pub alpha: Vec<u8>,
    pub cutout: Option<Vec<u8>>,
    pub clip: Option<Vec<u8>>,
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

/// Returns whether an event has glyph/drawing blur or shadow work worth deferring to the GPU.
///
/// BorderStyle = 3 line boxes are currently finalized on CPU inside the GPU raster path.
pub fn event_has_gpu_effects(ev: &PositionedEvent) -> bool {
    ev.glyphs.iter().any(glyph_has_effects) || ev.drawings.iter().any(drawing_has_effects)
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
    let clip_buf: Option<Vec<u8>> = ev.clip.as_ref().map(|clip| {
        let mut mask = vec![255u8; layout.len()];
        super::clip::apply_clip(clip, x0, y0, w, h, &mut mask);
        mask
    });

    let mut rendered_outlines: BTreeMap<OutlineKey, Vec<u8>> = BTreeMap::new();
    for (okey, idxs) in &layout.outline_groups {
        let Some(buf) = layout.compose(idxs, true) else {
            return;
        };
        rendered_outlines.insert(*okey, buf);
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
        let owned_src: Vec<u8>;
        let src_buf: &[u8] = if let Some(b) = reused
            && layout.outline_groups.len() == 1
        {
            b.as_slice()
        } else {
            let Some(b) = layout.compose(idxs, *has_bord) else {
                return;
            };
            owned_src = b;
            owned_src.as_slice()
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
            alpha: src_buf.to_vec(),
            cutout: None,
            clip: clip_buf.clone(),
            color: *color,
            kind: ImageKind::Shadow,
            blur_be: 0,
            blur_sigma: 0.0,
            offset_x: sx,
            offset_y: sy,
            opacity: ev.opacity,
        }));
    }

    // 2. Outline layers (1) with fill coverage subtraction.
    let mut fill_all_buf: Option<Vec<u8>> = if layout.outline_groups.is_empty() {
        None
    } else {
        let Some(buf) = layout.compose(&layout.fill_all_indices, false) else {
            return;
        };
        Some(buf)
    };
    for (okey, mut buf) in rendered_outlines {
        let color = okey.0;
        if (color & 0xFF) >= 0xFF {
            continue;
        }
        if let Some(fill_all_data) = fill_all_buf.as_deref() {
            for (oa, &fa) in buf.iter_mut().zip(fill_all_data.iter()) {
                *oa = oa.saturating_sub(fa);
            }
        }
        if buf.iter().any(|&a| a > 0) {
            let mut images = Vec::new();
            finalize_and_emit(
                &mut images,
                x0,
                y0,
                w,
                h,
                buf,
                color,
                ImageKind::Outline,
                ev,
                cfg,
            );
            out.extend(images.into_iter().map(GpuLayer::Image));
        }
    }

    // 3. Character fill layers (0).
    let reuse_fill_all =
        fill_all_buf.is_some() && layout.fill_groups.len() == 1 && layout.sweep_groups.is_empty();
    if reuse_fill_all {
        let ((color, _, _), _idxs) = layout.fill_groups.iter().next().expect("one fill group");
        let buf = fill_all_buf.take().expect("fill_all mask");
        let mut images = Vec::new();
        finalize_and_emit(
            &mut images,
            x0,
            y0,
            w,
            h,
            buf,
            *color,
            ImageKind::Character,
            ev,
            cfg,
        );
        out.extend(images.into_iter().map(GpuLayer::Image));
    } else {
        for ((color, _, _), idxs) in &layout.fill_groups {
            if (color & 0xFF) >= 0xFF {
                continue;
            }
            let Some(buf) = layout.compose(idxs, false) else {
                return;
            };
            let mut images = Vec::new();
            finalize_and_emit(
                &mut images,
                x0,
                y0,
                w,
                h,
                buf,
                *color,
                ImageKind::Character,
                ev,
                cfg,
            );
            out.extend(images.into_iter().map(GpuLayer::Image));
        }
    }

    // 4. Partially swept karaoke (\kf/\K) stays CPU-finalized.
    let mut sweep_images = Vec::new();
    if emit_cached_sweeps(layout, ev, cfg, &mut sweep_images) {
        out.extend(sweep_images.into_iter().map(GpuLayer::Image));
    }
}

/// Rasterize one event into GPU-ready layers.
pub fn rasterize_event_gpu(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
    mut outline_cache: Option<&mut OutlineCache>,
    glyph_cache: Option<&mut GlyphBitmapCache>,
    out: &mut Vec<GpuLayer>,
) {
    if !ev.line_boxes.is_empty() {
        let mut box_images = Vec::new();
        rasterize_line_boxes(&ev.line_boxes, ev, cfg, &mut box_images);
        out.extend(box_images.into_iter().map(GpuLayer::Image));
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

    let fill_all_buf: Option<Vec<u8>> = if outline_groups.is_empty() {
        None
    } else {
        let Some(mut fill_all_mask) = alloc_mask(w, h) else {
            return;
        };
        fill_all_mask.fill_path(&fill_all_path, FillRule::Winding, true, tx);
        Some(fill_all_mask.take())
    };

    let clip_buf: Option<Vec<u8>> = ev.clip.as_ref().map(|clip| {
        let mut mask = vec![255u8; pixel_count];
        super::clip::apply_clip(clip, x0, y0, w, h, &mut mask);
        mask
    });

    let emit_effect = |out: &mut Vec<GpuLayer>,
                       alpha: Vec<u8>,
                       cutout: Option<Vec<u8>>,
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
            color,
            kind,
            blur_be,
            blur_sigma,
            offset_x,
            offset_y,
            opacity: ev.opacity,
        }));
    };

    let emit_cpu = |out: &mut Vec<GpuLayer>, alpha: Vec<u8>, color: u32, kind: ImageKind| {
        let mut images = Vec::new();
        finalize_and_emit(&mut images, x0, y0, w, h, alpha, color, kind, ev, cfg);
        out.extend(images.into_iter().map(GpuLayer::Image));
    };

    // Raw (unblurred) outline masks per unique outline group.
    let mut rendered_outlines: BTreeMap<OutlineKey, Vec<u8>> = BTreeMap::new();
    for (okey, bez) in &outline_groups {
        let (_, bx_q, by_q, _be, _blur_q) = *okey;
        let Some(path) = kurbo_to_tiny_skia(bez) else {
            continue;
        };
        let bx = bx_q as f32 / 64.0;
        let by = by_q as f32 / 64.0;
        let Some(stroked) = stroke_path_anisotropic(&path, bx, by) else {
            continue;
        };
        let Some(mut m) = alloc_mask(w, h) else {
            continue;
        };
        m.fill_path(&stroked, FillRule::Winding, true, tx);
        rendered_outlines.insert(*okey, m.take());
    }

    // 1. Shadow layers (2): blur then integer shift, matching the CPU path.
    for ((color, sx_q, sy_q, bx_q, by_q, be, blur_q), (bez, has_bord)) in shadow_groups {
        let sx = (sx_q as f32 / 64.0).round() as i32;
        let sy = (sy_q as f32 / 64.0).round() as i32;
        let reused = if has_bord {
            rendered_outlines
                .iter()
                .find(|(k, _)| k.1 == bx_q && k.2 == by_q && k.3 == be && k.4 == blur_q)
                .map(|(_, b)| b)
        } else {
            None
        };
        let owned_src: Vec<u8>;
        let src_buf: &[u8] = if let Some(b) = reused
            && outline_groups.len() == 1
        {
            b.as_slice()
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
            owned_src = m.take();
            owned_src.as_slice()
        };
        let src_vec = src_buf.to_vec();
        let sigma = (blur_q as f64 / 64.0) as f32;
        if be > 0 || sigma > 0.0 || sx != 0 || sy != 0 {
            emit_effect(
                out,
                src_vec,
                None,
                color,
                ImageKind::Shadow,
                be,
                sigma,
                sx,
                sy,
            );
        } else {
            emit_cpu(out, src_vec, color, ImageKind::Shadow);
        }
    }

    // 2. Outline layers (1): blur, then subtract raw fill coverage, clip and opacity.
    for (okey, mut buf) in rendered_outlines {
        let color = okey.0;
        let (_, _, _, be, blur_q) = okey;
        if (color & 0xFF) >= 0xFF {
            continue;
        }
        let sigma = (blur_q as f64 / 64.0) as f32;
        if be > 0 || sigma > 0.0 {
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
        } else {
            if let Some(fill_all_data) = fill_all_buf.as_deref() {
                for (oa, &fa) in buf.iter_mut().zip(fill_all_data.iter()) {
                    *oa = oa.saturating_sub(fa);
                }
            }
            if buf.iter().any(|&a| a > 0) {
                emit_cpu(out, buf, color, ImageKind::Outline);
            }
        }
    }

    // 3. Character fill layers (0). With a border, fill is unblurred even when the border blurs.
    for ((color, be, blur_q), bez) in fill_groups {
        if (color & 0xFF) >= 0xFF {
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
        let sigma = (blur_q as f64 / 64.0) as f32;
        if be > 0 || sigma > 0.0 {
            emit_effect(out, buf, None, color, ImageKind::Character, be, sigma, 0, 0);
        } else {
            emit_cpu(out, buf, color, ImageKind::Character);
        }
    }

    // 4. Partially swept karaoke (\kf/\K) stays on CPU because the split happens after blur.
    for item in sweep_items {
        let Some(path) = kurbo_to_tiny_skia(&item.path) else {
            continue;
        };
        let Some(mut m) = alloc_mask(w, h) else {
            continue;
        };
        m.fill_path(&path, FillRule::Winding, true, tx);
        let mut base = m.take();
        apply_blur_pair(
            &mut base,
            w as usize,
            h as usize,
            item.be,
            item.blur_q as f64 / 64.0,
        );
        let Some(mut lit) = alloc_zero_vec(base.len()) else {
            continue;
        };
        let Some(mut unlit) = alloc_zero_vec(base.len()) else {
            continue;
        };
        for row in 0..h as usize {
            for col in 0..w as usize {
                let px = (x0 + col as i32) as f32;
                let idx = row * w as usize + col;
                let a = base[idx];
                if a == 0 {
                    continue;
                }
                let f = (item.split_x - px).clamp(0.0, 1.0);
                let lit_frac = if item.rtl { 1.0 - f } else { f };
                lit[idx] = (a as f32 * lit_frac).round() as u8;
                unlit[idx] = a.saturating_sub(lit[idx]);
            }
        }
        emit_cpu(out, unlit, item.secondary, ImageKind::Character);
        emit_cpu(out, lit, item.primary, ImageKind::Character);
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
