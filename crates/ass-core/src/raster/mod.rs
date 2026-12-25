//! Fase 2 CPU rasterizer using `skrifa` outlines + `kurbo` + `tiny-skia::Mask`.
//!
//! Features:
//! - Y-up font outline flip before faux italic (`Affine::skew(-0.21, 0.0)`) and faux bold
//! - `\p1` vector drawings (`m, n, l, b, s, p, c`) and `\pbo`
//! - 2D/3D transforms (`\frx`, `\fry`, `\frz`, `\fax`, `\fay`, `\org`) with near-plane clipping
//! - Per-color-group coverage compositing (`max(dst, src)`) + unconditional fill subtraction
//! - Anisotropic border (`\xbord != \ybord`) and `BorderStyle = 3` boxes
//! - `\be` binomial blur + dynamic `\blur` (Gaussian `<= 2.0`, 3-pass box blur `> 2.0`)
//! - Karaoke `\k`/`\kf`/`\K` dual-layer LTR/RTL split
//! - Rect & vector `\clip` / `\iclip`, `\fad`/`\fade` opacity multiplication, screen cropping

pub mod blur;
pub mod clip;
pub mod drawing;
pub mod gpu;
pub mod transform3d;

use std::collections::BTreeMap;

use kurbo::{BezPath, PathEl};
use read_fonts::TableProvider;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use tiny_skia::{FillRule, LineCap, LineJoin, Mask, PathBuilder, Stroke, Transform};

use crate::cache::{GlyphBitmapCache, GlyphBitmapKey, GlyphMask, OutlineCache};
use crate::fonts::Library;
use crate::layout::{LayoutFrame, PositionedEvent, PositionedGlyph, VisualLineBox};
use crate::parser::EmbeddedFont;
use crate::{ImageKind, RenderConfig, RenderedImage};

use blur::{apply_be, apply_blur};
use clip::apply_clip;

use transform3d::{GlyphTransformSpec, apply_glyph_transform};

const MAX_LAYER_PIXELS: usize = 64 * 1024 * 1024;

struct KurboPen(BezPath);

impl OutlinePen for KurboPen {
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

/// Rasterize all laid-out events into screen-clipped 8-bit alpha layers.
pub fn rasterize_frame(
    lib: &Library,
    frame: &LayoutFrame,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
) -> Vec<RenderedImage> {
    let mut images = Vec::new();
    for ev in &frame.events {
        if ev.opacity > 0.0 {
            rasterize_single_event(lib, ev, embedded, cfg, None, None, &mut images);
        }
    }
    images
}

/// Rasterize one laid-out event, optionally reading/populating `OutlineCache` and `GlyphBitmapCache`.
pub fn rasterize_single_event(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
    outline_cache: Option<&mut OutlineCache>,
    glyph_cache: Option<&mut GlyphBitmapCache>,
    out: &mut Vec<RenderedImage>,
) {
    rasterize_event(lib, ev, embedded, cfg, outline_cache, glyph_cache, out);
}

fn alloc_mask(w: u32, h: u32) -> Option<Mask> {
    let pixels = (w as usize).checked_mul(h as usize)?;
    if pixels == 0 || pixels > MAX_LAYER_PIXELS {
        return None;
    }
    Mask::new(w, h)
}

fn alloc_zero_vec(len: usize) -> Option<Vec<u8>> {
    if len == 0 || len > MAX_LAYER_PIXELS {
        return None;
    }
    let mut v = Vec::new();
    v.try_reserve_exact(len).ok()?;
    v.resize(len, 0);
    Some(v)
}

#[allow(clippy::too_many_arguments)]
fn finalize_and_emit(
    out: &mut Vec<RenderedImage>,
    lx: i32,
    ly: i32,
    w: u32,
    h: u32,
    mut alpha: Vec<u8>,
    color: u32,
    kind: ImageKind,
    ev: &PositionedEvent,
    cfg: &RenderConfig,
) {
    if (color & 0xFF) >= 0xFF || w == 0 || h == 0 || ev.opacity <= 0.0 {
        return;
    }
    if let Some(clip) = &ev.clip {
        apply_clip(clip, lx, ly, w, h, &mut alpha);
    }
    // Crop strictly into [0, frame_w) x [0, frame_h).
    let cx0 = lx.max(0);
    let cy0 = ly.max(0);
    let cx1 = lx.saturating_add(w as i32).min(cfg.frame_w as i32);
    let cy1 = ly.saturating_add(h as i32).min(cfg.frame_h as i32);
    if cx1 <= cx0 || cy1 <= cy0 {
        return;
    }
    let cw = (cx1 - cx0) as u32;
    let ch = (cy1 - cy0) as u32;
    let mut cropped = if cw == w && ch == h {
        alpha
    } else {
        let len = cw as usize * ch as usize;
        let mut buf = Vec::new();
        if buf.try_reserve_exact(len).is_err() {
            return;
        }
        let off_x = (cx0 - lx) as usize;
        let off_y = (cy0 - ly) as usize;
        for row in 0..ch as usize {
            let src = (off_y + row) * w as usize + off_x;
            buf.extend_from_slice(&alpha[src..src + cw as usize]);
        }
        buf
    };
    if ev.opacity < 0.9999 {
        let op = ev.opacity.clamp(0.0, 1.0);
        let mut any = false;
        for a in &mut cropped {
            let v = *a;
            if v != 0 {
                let nv = (v as f32 * op + 0.5) as u8;
                *a = nv;
                any |= nv != 0;
            }
        }
        if !any {
            return;
        }
    } else if !cropped.iter().any(|&a| a > 0) {
        return;
    }
    out.push(RenderedImage {
        x: cx0,
        y: cy0,
        w: cw,
        h: ch,
        stride: cw as usize,
        alpha: std::sync::Arc::new(cropped),
        color,
        kind,
    });
}

/// Emit a copy of `src` shifted by `(sx, sy)` within `[x0, x0 + w) x [y0, y0 + h)` while
/// cropping straight to `[0, frame_w) x [0, frame_h)` and fusing opacity + non-zero checks.
#[allow(clippy::too_many_arguments)]
fn finalize_and_emit_shifted(
    out: &mut Vec<RenderedImage>,
    src: &[u8],
    x0: i32,
    y0: i32,
    w: u32,
    h: u32,
    sx: i32,
    sy: i32,
    color: u32,
    kind: ImageKind,
    ev: &PositionedEvent,
    cfg: &RenderConfig,
) {
    if (color & 0xFF) >= 0xFF || w == 0 || h == 0 || ev.opacity <= 0.0 {
        return;
    }
    let cx0 = x0.max(0);
    let cy0 = y0.max(0);
    let cx1 = x0.saturating_add(w as i32).min(cfg.frame_w as i32);
    let cy1 = y0.saturating_add(h as i32).min(cfg.frame_h as i32);
    if cx1 <= cx0 || cy1 <= cy0 {
        return;
    }
    let cw = (cx1 - cx0) as u32;
    let ch = (cy1 - cy0) as u32;
    let cwu = cw as usize;
    let Some(mut cropped) = alloc_zero_vec(cwu.saturating_mul(ch as usize)) else {
        return;
    };
    let wu = w as usize;
    let hi = h as i32;
    let wi = w as i32;
    let off_x = cx0 - x0;
    let off_y = cy0 - y0;
    for row in 0..ch as i32 {
        let dr = off_y + row;
        let sr = dr - sy;
        if sr < 0 || sr >= hi {
            continue;
        }
        let sc_start = (off_x - sx).max(0);
        let sc_end = (off_x + cwu as i32 - sx).min(wi);
        if sc_end > sc_start {
            let len = (sc_end - sc_start) as usize;
            let dc = (sc_start + sx - off_x) as usize;
            let src_start = sr as usize * wu + sc_start as usize;
            let dst_start = row as usize * cwu + dc;
            cropped[dst_start..dst_start + len].copy_from_slice(&src[src_start..src_start + len]);
        }
    }
    if let Some(clip) = &ev.clip {
        apply_clip(clip, cx0, cy0, cw, ch, &mut cropped);
    }
    if ev.opacity < 0.9999 {
        let op = ev.opacity.clamp(0.0, 1.0);
        let mut any = false;
        for a in &mut cropped {
            let v = *a;
            if v != 0 {
                let nv = (v as f32 * op + 0.5) as u8;
                *a = nv;
                any |= nv != 0;
            }
        }
        if !any {
            return;
        }
    } else if !cropped.iter().any(|&a| a > 0) {
        return;
    }
    out.push(RenderedImage {
        x: cx0,
        y: cy0,
        w: cw,
        h: ch,
        stride: cwu,
        alpha: std::sync::Arc::new(cropped),
        color,
        kind,
    });
}

fn rasterize_line_boxes(
    boxes: &[VisualLineBox],
    ev: &PositionedEvent,
    cfg: &RenderConfig,
    out: &mut Vec<RenderedImage>,
) {
    for b in boxes {
        let bpad = (3.0 * b.blur_x_px.max(b.blur_y_px)).ceil() as i32 + b.be.max(0) * 2;
        let bx0 = (b.x - b.pad_x).floor() as i32;
        let by0 = (b.y_top - b.pad_y).floor() as i32;
        let bx1 = (b.x + b.width + b.pad_x).ceil() as i32;
        let by1 = (b.y_top + b.height + b.pad_y).ceil() as i32;

        let emit_box = |rx0: i32,
                        ry0: i32,
                        rx1: i32,
                        ry1: i32,
                        color: u32,
                        kind: ImageKind,
                        out: &mut Vec<RenderedImage>| {
            if (color & 0xFF) >= 0xFF {
                return;
            }
            let x0 = (rx0 - bpad).max(-bpad);
            let y0 = (ry0 - bpad).max(-bpad);
            let x1 = (rx1 + bpad).min(cfg.frame_w as i32 + bpad);
            let y1 = (ry1 + bpad).min(cfg.frame_h as i32 + bpad);
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            let w = (x1 - x0) as u32;
            let h = (y1 - y0) as u32;
            let Some(mut alpha) = alloc_zero_vec(w as usize * h as usize) else {
                return;
            };
            let fx0 = (rx0 - x0).max(0) as usize;
            let fy0 = (ry0 - y0).max(0) as usize;
            let fx1 = (rx1 - x0).min(w as i32).max(0) as usize;
            let fy1 = (ry1 - y0).min(h as i32).max(0) as usize;
            for row in fy0..fy1 {
                alpha[row * w as usize + fx0..row * w as usize + fx1].fill(255);
            }
            if b.be > 0 {
                apply_be(&mut alpha, w as usize, h as usize, b.be);
            }
            let sigma = b.blur_x_px.max(b.blur_y_px) as f64;
            if sigma > 0.0 {
                apply_blur(&mut alpha, w as usize, h as usize, sigma);
            }
            finalize_and_emit(out, x0, y0, w, h, alpha, color, kind, ev, cfg);
        };

        if b.shad_x_px != 0.0 || b.shad_y_px != 0.0 {
            let sx = b.shad_x_px.round() as i32;
            let sy = b.shad_y_px.round() as i32;
            emit_box(
                bx0 + sx,
                by0 + sy,
                bx1 + sx,
                by1 + sy,
                b.shadow_color,
                ImageKind::Shadow,
                out,
            );
        }
        emit_box(bx0, by0, bx1, by1, b.box_color, ImageKind::Outline, out);
    }
}

fn stroke_path_anisotropic(path: &tiny_skia::Path, bx: f32, by: f32) -> Option<tiny_skia::Path> {
    if bx <= 0.0 && by <= 0.0 {
        return None;
    }
    if (bx - by).abs() < 0.01 {
        let stroke = Stroke {
            width: bx * 2.0,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        return path.stroke(&stroke, 1.0);
    }
    let rx = bx.max(0.05);
    let ry = by.max(0.05);
    let ratio_x = ry / rx;
    let scaled_in = path
        .clone()
        .transform(Transform::from_scale(ratio_x, 1.0))?;
    let stroke = Stroke {
        width: ry * 2.0,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let stroked = scaled_in.stroke(&stroke, 1.0)?;
    stroked.transform(Transform::from_scale(1.0 / ratio_x, 1.0))
}

fn apply_blur_pair(buf: &mut [u8], w: usize, h: usize, be: i32, blur_sigma: f64) {
    if be > 0 {
        apply_be(buf, w, h, be);
    }
    if blur_sigma > 0.0 {
        apply_blur(buf, w, h, blur_sigma);
    }
}

fn load_glyph_outline(
    lib: &Library,
    embedded: &[EmbeddedFont],
    g: &PositionedGlyph,
    mut outline_cache: Option<&mut OutlineCache>,
) -> Option<BezPath> {
    let faux_flags = (u8::from(g.faux_bold)) | (u8::from(g.faux_italic) << 1);
    let deco_flags = u8::from(g.underline) | (u8::from(g.strike_out) << 1);
    let okey = crate::cache::OutlineKey {
        font_generation: lib.font_generation,
        font_id: g.font_id,
        glyph_id: g.glyph_id,
        size_26_6: (g.size_px * 64.0).round() as i32,
        scale_x_q: (g.scale_x * 64.0).round() as i32,
        scale_y_q: (g.scale_y * 64.0).round() as i32,
        faux_flags,
        deco_flags,
    };
    if let Some(cached) = outline_cache.as_deref_mut().and_then(|c| c.get(&okey)) {
        return Some(cached.clone());
    }
    let (bytes, face_index) = lib.font_bytes_with_embedded(g.font_id, embedded)?;
    let font = FontRef::from_index(&bytes, face_index).ok()?;
    let outlines = font.outline_glyphs();
    let mut local = BezPath::new();
    if let Some(outline) = outlines.get(GlyphId::new(g.glyph_id as u32)) {
        let mut pen = KurboPen(BezPath::new());
        let settings = DrawSettings::unhinted(Size::new(g.size_px), LocationRef::default());
        if outline.draw(settings, &mut pen).is_ok() {
            let mut raw = pen.0;
            // libass 0.17.1 applies FreeType oblique before embolden and before
            // the renderer's scale transform. FT_GlyphSlot_Oblique uses 12 deg.
            if g.faux_italic {
                let shear = 12.0_f64.to_radians().tan();
                raw.apply_affine(kurbo::Affine::skew(shear, 0.0));
            }
            // libass uses FreeType's synthetic emboldening with strength
            // `floor(em_size_px) / 64` pixels per half-side: FreeType expands
            // the outline by that amount and translates it right/up by the
            // same amount, so left/bottom bounds stay fixed.
            if g.faux_bold && !raw.elements().is_empty() {
                let em26 = (g.size_px as f64 * 64.0).round() as i64;
                let str_units = em26 / 64;
                let half = (str_units / 2) as f64 / 64.0;
                if half > 0.0
                    && let Some(sk) = kurbo_to_tiny_skia(&raw)
                {
                    let stroke = Stroke {
                        width: (half * 2.0) as f32,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Stroke::default()
                    };
                    if let Some(expanded) = sk.stroke(&stroke, 1.0) {
                        let mut exp = BezPath::new();
                        append_tiny_skia_to_kurbo(&expanded, &mut exp);
                        exp.apply_affine(kurbo::Affine::translate((half, half)));
                        raw.extend(exp);
                    }
                }
            }
            // skrifa emits Y-up; flip Y-down and apply glyph scale.
            let xf =
                kurbo::Affine::new([g.scale_x as f64, 0.0, 0.0, -(g.scale_y as f64), 0.0, 0.0]);
            raw.apply_affine(xf);
            local.extend(raw);
        }
    }
    // Append underline/strikeout rectangles in glyph-local outline coordinates,
    // matching libass `ass_get_glyph_outline` (which uses `post`/OS/2 metrics and
    // transforms the combined outline with the glyph).
    let adv_px = g.glyph_adv_px as f64;
    if (g.underline || g.strike_out) && adv_px != 0.0 && adv_px.is_finite() {
        let upem = font
            .head()
            .map(|h| h.units_per_em() as f64)
            .unwrap_or(1000.0);
        let unit_px = g.size_px as f64 / upem.max(1.0);
        let scale_y = g.scale_y as f64;
        if g.underline
            && let Ok(post) = font.post()
        {
            let pos = post.underline_position().to_i16() as f64;
            let thick = post.underline_thickness().to_i16() as f64;
            if pos <= 0.0 && thick > 0.0 {
                let center = -(pos * unit_px * scale_y);
                let size = thick * unit_px * scale_y;
                append_rect_signed(&mut local, 0.0, center - size * 0.5, adv_px, size);
            }
        }
        if g.strike_out
            && let Ok(os2) = font.os2()
        {
            let pos = os2.y_strikeout_position() as f64;
            let thick = os2.y_strikeout_size() as f64;
            if pos >= 0.0 && thick > 0.0 {
                let center = -(pos * unit_px * scale_y);
                let size = thick * unit_px * scale_y;
                append_rect_signed(&mut local, 0.0, center - size * 0.5, adv_px, size);
            }
        }
    }
    if let Some(cache) = outline_cache {
        let approx_bytes = local.elements().len() * 56 + 64;
        cache.insert(okey, local.clone(), approx_bytes);
    }
    Some(local)
}

fn can_use_glyph_cache(ev: &PositionedEvent) -> bool {
    ev.line_boxes.is_empty()
        && ev.drawings.is_empty()
        && !ev.glyphs.is_empty()
        && ev.glyphs.iter().all(|g| {
            g.frx == 0.0
                && g.fry == 0.0
                && g.frz == 0.0
                && g.fax == 0.0
                && g.fay == 0.0
                && g.border_style == 1
                && !g.underline
                && !g.strike_out
                && g.be == 0
                && g.blur_x_px == 0.0
                && g.blur_y_px == 0.0
        })
}

fn split_subpx(v: f32) -> (i32, u8) {
    let i = v.floor();
    if !i.is_finite() {
        return (0, 0);
    }
    let mut i = i as i32;
    let f = v - i as f32;
    let mut q = (f * 256.0).round() as i32;
    if q >= 256 {
        i += 1;
        q = 0;
    }
    (i, q.clamp(0, 255) as u8)
}

#[allow(clippy::too_many_arguments)]
fn glyph_mask(
    lib: &Library,
    embedded: &[EmbeddedFont],
    g: &PositionedGlyph,
    qx: u8,
    qy: u8,
    is_outline: bool,
    bord_x: f32,
    bord_y: f32,
    outline_cache: &mut Option<&mut OutlineCache>,
    glyph_cache: &mut GlyphBitmapCache,
) -> Option<GlyphMask> {
    let faux_flags = (u8::from(g.faux_bold)) | (u8::from(g.faux_italic) << 1);
    let bx_q = if is_outline {
        (bord_x * 64.0).round() as i32
    } else {
        0
    };
    let by_q = if is_outline {
        (bord_y * 64.0).round() as i32
    } else {
        0
    };
    let key = GlyphBitmapKey {
        font_generation: lib.font_generation,
        font_id: g.font_id,
        glyph_id: g.glyph_id,
        size_26_6: (g.size_px * 64.0).round() as i32,
        scale_x_q: (g.scale_x * 64.0).round() as i32,
        scale_y_q: (g.scale_y * 64.0).round() as i32,
        faux_flags,
        bord_x_q: bx_q,
        bord_y_q: by_q,
        subpx_x_q: qx,
        subpx_y_q: qy,
        is_outline,
    };
    if let Some(cached) = glyph_cache.get(&key) {
        return Some(cached.clone());
    }
    let empty = || GlyphMask {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        alpha: std::sync::Arc::from(Vec::new()),
    };
    let mut path = load_glyph_outline(lib, embedded, g, outline_cache.as_deref_mut())?;
    if path.elements().is_empty() {
        let m = empty();
        glyph_cache.insert(key, m.clone(), 32);
        return Some(m);
    }
    let fx = qx as f64 / 256.0;
    let fy = qy as f64 / 256.0;
    if fx != 0.0 || fy != 0.0 {
        path.apply_affine(kurbo::Affine::translate((fx, fy)));
    }
    let Some(tpath) = kurbo_to_tiny_skia(&path) else {
        let m = empty();
        glyph_cache.insert(key, m.clone(), 32);
        return Some(m);
    };
    let render_path = if is_outline {
        let bx = bx_q as f32 / 64.0;
        let by = by_q as f32 / 64.0;
        match stroke_path_anisotropic(&tpath, bx, by) {
            Some(p) => p,
            None => {
                let m = empty();
                glyph_cache.insert(key, m.clone(), 32);
                return Some(m);
            }
        }
    } else {
        tpath
    };
    let b = render_path.bounds();
    if !(b.left().is_finite()
        && b.top().is_finite()
        && b.right().is_finite()
        && b.bottom().is_finite())
    {
        return None;
    }
    let lx = b.left().floor() as i32;
    let ly = b.top().floor() as i32;
    let rx = b.right().ceil() as i32;
    let ry = b.bottom().ceil() as i32;
    if rx <= lx || ry <= ly {
        let m = empty();
        glyph_cache.insert(key, m.clone(), 32);
        return Some(m);
    }
    let w = (rx - lx) as u32;
    let h = (ry - ly) as u32;
    let mut mask = alloc_mask(w, h)?;
    let tx = Transform::from_translate(-(lx as f32), -(ly as f32));
    mask.fill_path(&render_path, FillRule::Winding, true, tx);
    let gm = GlyphMask {
        x: lx,
        y: ly,
        w,
        h,
        alpha: std::sync::Arc::from(mask.take()),
    };
    let bytes = gm.alpha.len() + 32;
    glyph_cache.insert(key, gm.clone(), bytes);
    Some(gm)
}

#[allow(clippy::too_many_arguments)]
fn composite_glyph_mask_inner(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x0: i32,
    y0: i32,
    mask: &GlyphMask,
    ix: i32,
    iy: i32,
    overwrite: bool,
) -> bool {
    if mask.w == 0 || mask.h == 0 {
        return false;
    }
    let mw = mask.w as i32;
    let mh = mask.h as i32;
    let dx = ix + mask.x;
    let dy = iy + mask.y;
    let cx0 = dx.max(x0);
    let cy0 = dy.max(y0);
    let cx1 = (dx + mw).min(x0 + w as i32);
    let cy1 = (dy + mh).min(y0 + h as i32);
    if cx1 <= cx0 || cy1 <= cy0 {
        return false;
    }
    let len = (cx1 - cx0) as usize;
    let src_x = (cx0 - dx) as usize;
    let dst_x = (cx0 - x0) as usize;
    let mw_u = mask.w as usize;
    if overwrite {
        for row in 0..(cy1 - cy0) as usize {
            let sy = (cy0 - dy) as usize + row;
            let dyi = (cy0 - y0) as usize + row;
            let sstart = sy * mw_u + src_x;
            let srow = &mask.alpha[sstart..sstart + len];
            let dstart = dyi * w + dst_x;
            buf[dstart..dstart + len].copy_from_slice(srow);
        }
    } else {
        for row in 0..(cy1 - cy0) as usize {
            let sy = (cy0 - dy) as usize + row;
            let dyi = (cy0 - y0) as usize + row;
            let sstart = sy * mw_u + src_x;
            let srow = &mask.alpha[sstart..sstart + len];
            let dstart = dyi * w + dst_x;
            let drow = &mut buf[dstart..dstart + len];
            for (d, &s) in drow.iter_mut().zip(srow) {
                *d = (*d).max(s);
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn composite_glyph_mask(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x0: i32,
    y0: i32,
    mask: &GlyphMask,
    ix: i32,
    iy: i32,
) {
    composite_glyph_mask_inner(buf, w, h, x0, y0, mask, ix, iy, false);
}

struct CachedGlyph {
    ix: i32,
    iy: i32,
    fill: GlyphMask,
    outline: Option<GlyphMask>,
    has_bord: bool,
}

struct SweepGroup {
    primary: u32,
    secondary: u32,
    split_x: f32,
    rtl: bool,
    glyphs: Vec<usize>,
}

struct GlyphCacheLayout {
    cached: Vec<CachedGlyph>,
    fill_all_indices: Vec<usize>,
    fill_groups: BTreeMap<FillKey, Vec<usize>>,
    outline_groups: BTreeMap<OutlineKey, Vec<usize>>,
    shadow_groups: BTreeMap<ShadowKey, (Vec<usize>, bool)>,
    sweep_groups: Vec<SweepGroup>,
    x0: i32,
    y0: i32,
    w: u32,
    h: u32,
}

enum GlyphCacheBuild {
    Ready(GlyphCacheLayout),
    Empty,
    Failed,
}

impl GlyphCacheLayout {
    fn len(&self) -> usize {
        self.w as usize * self.h as usize
    }

    fn compose_region(
        &self,
        indices: &[usize],
        use_outline: bool,
        x0: i32,
        y0: i32,
        w: u32,
        h: u32,
    ) -> Option<Vec<u8>> {
        let mut buf = alloc_zero_vec(w as usize * h as usize)?;
        let mut first = true;
        for &i in indices {
            let d = &self.cached[i];
            let mask = if use_outline {
                d.outline.as_ref()
            } else {
                Some(&d.fill)
            };
            if let Some(m) = mask
                && composite_glyph_mask_inner(
                    &mut buf,
                    w as usize,
                    h as usize,
                    x0,
                    y0,
                    m,
                    d.ix,
                    d.iy,
                    first,
                )
            {
                first = false;
            }
        }
        Some(buf)
    }

    fn compose(&self, indices: &[usize], use_outline: bool) -> Option<Vec<u8>> {
        self.compose_region(indices, use_outline, self.x0, self.y0, self.w, self.h)
    }
}

fn build_glyph_cache_layout(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
    mut outline_cache: Option<&mut OutlineCache>,
    glyph_cache: &mut GlyphBitmapCache,
) -> GlyphCacheBuild {
    let mut cached: Vec<CachedGlyph> = Vec::with_capacity(ev.glyphs.len());
    for g in &ev.glyphs {
        let (ix, qx) = split_subpx(g.x_px);
        let (iy, qy) = split_subpx(g.y_px);
        let Some(fill) = glyph_mask(
            lib,
            embedded,
            g,
            qx,
            qy,
            false,
            0.0,
            0.0,
            &mut outline_cache,
            glyph_cache,
        ) else {
            return GlyphCacheBuild::Failed;
        };
        let has_bord = g.border_style == 1 && (g.bord_x_px > 0.0 || g.bord_y_px > 0.0);
        let outline = if has_bord {
            match glyph_mask(
                lib,
                embedded,
                g,
                qx,
                qy,
                true,
                g.bord_x_px,
                g.bord_y_px,
                &mut outline_cache,
                glyph_cache,
            ) {
                Some(m) => Some(m),
                None => return GlyphCacheBuild::Failed,
            }
        } else {
            None
        };
        cached.push(CachedGlyph {
            ix,
            iy,
            fill,
            outline,
            has_bord,
        });
    }

    let mut fill_groups: BTreeMap<FillKey, Vec<usize>> = BTreeMap::new();
    let mut outline_groups: BTreeMap<OutlineKey, Vec<usize>> = BTreeMap::new();
    let mut shadow_groups: BTreeMap<ShadowKey, (Vec<usize>, bool)> = BTreeMap::new();
    let mut sweep_groups: Vec<SweepGroup> = Vec::new();
    let mut fill_all_indices: Vec<usize> = Vec::new();
    let mut max_bord_x = 0.0f32;
    let mut max_bord_y = 0.0f32;
    let mut max_shad_x = 0.0f32;
    let mut max_shad_y = 0.0f32;

    for (idx, g) in ev.glyphs.iter().enumerate() {
        let d = &cached[idx];
        let usable = d.fill.w > 0 || d.outline.as_ref().is_some_and(|m| m.w > 0);
        if !usable {
            continue;
        }
        fill_all_indices.push(idx);
        if g.karaoke_prog <= 0.0 {
            fill_groups
                .entry((g.secondary_color, 0, 0))
                .or_default()
                .push(idx);
        } else if g.karaoke_prog < 1.0 {
            let split_x = if g.karaoke_rtl {
                g.karaoke_x1 - (g.karaoke_x1 - g.karaoke_x0) * g.karaoke_prog
            } else {
                g.karaoke_x0 + (g.karaoke_x1 - g.karaoke_x0) * g.karaoke_prog
            };
            let key_matches = sweep_groups.last().is_some_and(|it| {
                it.primary == g.fill_color
                    && it.secondary == g.secondary_color
                    && it.split_x.to_bits() == split_x.to_bits()
                    && it.rtl == g.karaoke_rtl
            });
            if key_matches {
                if let Some(last) = sweep_groups.last_mut() {
                    last.glyphs.push(idx);
                }
            } else {
                sweep_groups.push(SweepGroup {
                    primary: g.fill_color,
                    secondary: g.secondary_color,
                    split_x,
                    rtl: g.karaoke_rtl,
                    glyphs: vec![idx],
                });
            }
        } else {
            fill_groups
                .entry((g.fill_color, 0, 0))
                .or_default()
                .push(idx);
        }
        if d.has_bord {
            max_bord_x = max_bord_x.max(g.bord_x_px);
            max_bord_y = max_bord_y.max(g.bord_y_px);
            let bx_q = (g.bord_x_px * 64.0).round() as i32;
            let by_q = (g.bord_y_px * 64.0).round() as i32;
            outline_groups
                .entry((g.outline_color, bx_q, by_q, 0, 0))
                .or_default()
                .push(idx);
        }
        if g.border_style == 1
            && (g.shad_x_px != 0.0 || g.shad_y_px != 0.0)
            && (g.shadow_color & 0xFF) < 0xFF
        {
            max_shad_x = max_shad_x.max(g.shad_x_px.abs());
            max_shad_y = max_shad_y.max(g.shad_y_px.abs());
            let key = (
                g.shadow_color,
                (g.shad_x_px * 64.0).round() as i32,
                (g.shad_y_px * 64.0).round() as i32,
                (g.bord_x_px * 64.0).round() as i32,
                (g.bord_y_px * 64.0).round() as i32,
                0,
                0,
            );
            shadow_groups
                .entry(key)
                .or_insert_with(|| (Vec::new(), d.has_bord))
                .0
                .push(idx);
        }
    }
    if fill_all_indices.is_empty() {
        return GlyphCacheBuild::Empty;
    }

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for &i in &fill_all_indices {
        let d = &cached[i];
        if d.fill.w == 0 || d.fill.h == 0 {
            continue;
        }
        let left = d.ix + d.fill.x;
        let top = d.iy + d.fill.y;
        let right = left + d.fill.w as i32;
        let bottom = top + d.fill.h as i32;
        min_x = min_x.min(left);
        min_y = min_y.min(top);
        max_x = max_x.max(right);
        max_y = max_y.max(bottom);
    }
    if min_x == i32::MAX {
        return GlyphCacheBuild::Empty;
    }
    let blur_pad = 2i32;
    let pad_x = max_bord_x.ceil() as i32 + max_shad_x.ceil() as i32 + blur_pad;
    let pad_y = max_bord_y.ceil() as i32 + max_shad_y.ceil() as i32 + blur_pad;
    let x0 = (min_x - pad_x).max(-blur_pad);
    let y0 = (min_y - pad_y).max(-blur_pad);
    let x1 = (max_x + pad_x).min(cfg.frame_w as i32 + blur_pad);
    let y1 = (max_y + pad_y).min(cfg.frame_h as i32 + blur_pad);
    if x1 <= x0 || y1 <= y0 {
        return GlyphCacheBuild::Empty;
    }
    GlyphCacheBuild::Ready(GlyphCacheLayout {
        cached,
        fill_all_indices,
        fill_groups,
        outline_groups,
        shadow_groups,
        sweep_groups,
        x0,
        y0,
        w: (x1 - x0) as u32,
        h: (y1 - y0) as u32,
    })
}

fn split_sweep_masks(
    x0: i32,
    w: u32,
    h: u32,
    base: &[u8],
    split_x: f32,
    rtl: bool,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let wu = w as usize;
    let hu = h as usize;
    let mut lit = alloc_zero_vec(wu.checked_mul(hu)?)?;
    let mut unlit = alloc_zero_vec(wu.checked_mul(hu)?)?;
    let wi = wu as i32;
    let mut cut = ((split_x - x0 as f32 - 1.0).floor() as i32 + 1).clamp(0, wi) as usize;
    let f_at = |col: usize| -> f32 {
        let px = (x0 + col as i32) as f32;
        (split_x - px).clamp(0.0, 1.0)
    };
    while cut < wu && f_at(cut) >= 1.0 {
        cut += 1;
    }
    while cut > 0 && f_at(cut - 1) < 1.0 {
        cut -= 1;
    }
    let boundary = if cut < wu {
        let f = f_at(cut);
        Some((cut, if rtl { 1.0 - f } else { f }))
    } else {
        None
    };
    for row in 0..hu {
        let src = &base[row * wu..(row + 1) * wu];
        let lrow = &mut lit[row * wu..(row + 1) * wu];
        let urow = &mut unlit[row * wu..(row + 1) * wu];
        if rtl {
            urow[..cut].copy_from_slice(&src[..cut]);
            if let Some((col, lit_frac)) = boundary {
                let after = col + 1;
                if after < wu {
                    lrow[after..].copy_from_slice(&src[after..]);
                }
                let a = src[col];
                if a != 0 {
                    let lv = (a as f32 * lit_frac).round() as u8;
                    lrow[col] = lv;
                    urow[col] = a.saturating_sub(lv);
                }
            }
        } else {
            lrow[..cut].copy_from_slice(&src[..cut]);
            if let Some((col, lit_frac)) = boundary {
                let after = col + 1;
                if after < wu {
                    urow[after..].copy_from_slice(&src[after..]);
                }
                let a = src[col];
                if a != 0 {
                    let lv = (a as f32 * lit_frac).round() as u8;
                    lrow[col] = lv;
                    urow[col] = a.saturating_sub(lv);
                }
            }
        }
    }
    Some((lit, unlit))
}

fn emit_cached_sweeps(
    layout: &GlyphCacheLayout,
    ev: &PositionedEvent,
    cfg: &RenderConfig,
    out: &mut Vec<RenderedImage>,
) -> bool {
    let x0 = layout.x0;
    let y0 = layout.y0;
    let w = layout.w;
    let h = layout.h;
    for item in &layout.sweep_groups {
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for &i in &item.glyphs {
            let d = &layout.cached[i];
            if d.fill.w == 0 || d.fill.h == 0 {
                continue;
            }
            let left = d.ix + d.fill.x;
            let top = d.iy + d.fill.y;
            min_x = min_x.min(left);
            min_y = min_y.min(top);
            max_x = max_x.max(left + d.fill.w as i32);
            max_y = max_y.max(top + d.fill.h as i32);
        }
        if min_x == i32::MAX {
            continue;
        }
        let sx0 = min_x.max(x0);
        let sy0 = min_y.max(y0);
        let sx1 = max_x.min(x0 + w as i32);
        let sy1 = max_y.min(y0 + h as i32);
        if sx1 <= sx0 || sy1 <= sy0 {
            continue;
        }
        let sw = (sx1 - sx0) as u32;
        let sh = (sy1 - sy0) as u32;
        let swu = sw as usize;
        let shu = sh as usize;
        let Some(mut base) = alloc_zero_vec(swu * shu) else {
            return false;
        };
        for &i in &item.glyphs {
            let d = &layout.cached[i];
            composite_glyph_mask(&mut base, swu, shu, sx0, sy0, &d.fill, d.ix, d.iy);
        }
        let Some((lit, unlit)) = split_sweep_masks(sx0, sw, sh, &base, item.split_x, item.rtl)
        else {
            return false;
        };
        finalize_and_emit(
            out,
            sx0,
            sy0,
            sw,
            sh,
            unlit,
            item.secondary,
            ImageKind::Character,
            ev,
            cfg,
        );
        finalize_and_emit(
            out,
            sx0,
            sy0,
            sw,
            sh,
            lit,
            item.primary,
            ImageKind::Character,
            ev,
            cfg,
        );
    }
    true
}

fn rasterize_event_glyph_cached(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
    outline_cache: Option<&mut OutlineCache>,
    glyph_cache: &mut GlyphBitmapCache,
    out: &mut Vec<RenderedImage>,
) -> bool {
    let layout = match build_glyph_cache_layout(lib, ev, embedded, cfg, outline_cache, glyph_cache)
    {
        GlyphCacheBuild::Ready(layout) => layout,
        GlyphCacheBuild::Empty => return true,
        GlyphCacheBuild::Failed => return false,
    };
    let x0 = layout.x0;
    let y0 = layout.y0;
    let w = layout.w;
    let h = layout.h;

    let mut fill_all_buf: Option<Vec<u8>> = if layout.outline_groups.is_empty() {
        None
    } else {
        let Some(buf) = layout.compose(&layout.fill_all_indices, false) else {
            return false;
        };
        Some(buf)
    };

    let mut rendered_outlines: BTreeMap<OutlineKey, Vec<u8>> = BTreeMap::new();
    for (okey, idxs) in &layout.outline_groups {
        let Some(buf) = layout.compose(idxs, true) else {
            return false;
        };
        rendered_outlines.insert(*okey, buf);
    }

    // 1. Shadow layers (2), reusing a single matching outline mask when possible.
    for ((color, sx_q, sy_q, bx_q, by_q, _be, _blur_q), (idxs, has_bord)) in &layout.shadow_groups {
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
                return false;
            };
            owned_src = b;
            owned_src.as_slice()
        };
        finalize_and_emit_shifted(
            out,
            src_buf,
            x0,
            y0,
            w,
            h,
            sx,
            sy,
            *color,
            ImageKind::Shadow,
            ev,
            cfg,
        );
    }

    // 2. Outline layers (1) with fill coverage subtraction.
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
            finalize_and_emit(out, x0, y0, w, h, buf, color, ImageKind::Outline, ev, cfg);
        }
    }

    // 3. Character fill layers (0).
    let reuse_fill_all =
        fill_all_buf.is_some() && layout.fill_groups.len() == 1 && layout.sweep_groups.is_empty();
    if reuse_fill_all {
        let ((color, _, _), _idxs) = layout.fill_groups.iter().next().expect("one fill group");
        let buf = fill_all_buf.take().expect("fill_all mask");
        finalize_and_emit(
            out,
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
    } else {
        for ((color, _, _), idxs) in &layout.fill_groups {
            if (color & 0xFF) >= 0xFF {
                continue;
            }
            let Some(buf) = layout.compose(idxs, false) else {
                return false;
            };
            finalize_and_emit(
                out,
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
        }
    }

    // 4. Partially swept karaoke (\kf/\K) dual-color Character fills.
    emit_cached_sweeps(&layout, ev, cfg, out)
}

type OutlineKey = (u32, i32, i32, i32, i32);
type ShadowKey = (u32, i32, i32, i32, i32, i32, i32);
type FillKey = (u32, i32, i32);

struct SweepItem {
    path: BezPath,
    primary: u32,
    secondary: u32,
    split_x: f32,
    rtl: bool,
    be: i32,
    blur_q: i32,
}

struct EventGeometry {
    fill_all: BezPath,
    fill_groups: BTreeMap<FillKey, BezPath>,
    outline_groups: BTreeMap<OutlineKey, BezPath>,
    shadow_groups: BTreeMap<ShadowKey, (BezPath, bool)>,
    sweep_items: Vec<SweepItem>,
    max_bord_x: f32,
    max_bord_y: f32,
    max_shad_x: f32,
    max_shad_y: f32,
    max_blur: f32,
    max_be: i32,
}

fn collect_event_geometry(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    mut outline_cache: Option<&mut OutlineCache>,
) -> EventGeometry {
    let mut fill_all = BezPath::new();
    let mut fill_groups: BTreeMap<FillKey, BezPath> = BTreeMap::new();
    let mut outline_groups: BTreeMap<OutlineKey, BezPath> = BTreeMap::new();
    let mut shadow_groups: BTreeMap<ShadowKey, (BezPath, bool)> = BTreeMap::new();
    let mut sweep_items: Vec<SweepItem> = Vec::new();

    let mut max_bord_x = 0.0f32;
    let mut max_bord_y = 0.0f32;
    let mut max_shad_x = 0.0f32;
    let mut max_shad_y = 0.0f32;
    let mut max_blur = 0.0f32;
    let mut max_be = 0i32;
    let mut push_geom = |g_path: &BezPath,
                         fill_color: u32,
                         secondary_color: u32,
                         outline_color: u32,
                         shadow_color: u32,
                         bord_x: f32,
                         bord_y: f32,
                         shad_x: f32,
                         shad_y: f32,
                         be: i32,
                         blur_x: f32,
                         blur_y: f32,
                         border_style: i32,
                         karaoke_prog: f32,
                         karaoke_rtl: bool,
                         kx0: f32,
                         kx1: f32| {
        let blur_max = blur_x.max(blur_y);
        let blur_q = (blur_max * 64.0).round() as i32;
        max_blur = max_blur.max(blur_max);
        max_be = max_be.max(be);

        let has_bord = border_style == 1 && (bord_x > 0.0 || bord_y > 0.0);
        let fill_be = if has_bord { 0 } else { be };
        let fill_blur_q = if has_bord { 0 } else { blur_q };

        fill_all.extend(g_path.elements().iter().copied());
        if karaoke_prog <= 0.0 {
            fill_groups
                .entry((secondary_color, fill_be, fill_blur_q))
                .or_default()
                .extend(g_path.elements().iter().copied());
        } else if karaoke_prog < 1.0 {
            let split_x = if karaoke_rtl {
                kx1 - (kx1 - kx0) * karaoke_prog
            } else {
                kx0 + (kx1 - kx0) * karaoke_prog
            };
            let key_matches = sweep_items.last().is_some_and(|it| {
                it.primary == fill_color
                    && it.secondary == secondary_color
                    && it.split_x.to_bits() == split_x.to_bits()
                    && it.rtl == karaoke_rtl
                    && it.be == fill_be
                    && it.blur_q == fill_blur_q
            });
            if key_matches {
                if let Some(last) = sweep_items.last_mut() {
                    last.path.extend(g_path.elements().iter().copied());
                }
            } else {
                sweep_items.push(SweepItem {
                    path: g_path.clone(),
                    primary: fill_color,
                    secondary: secondary_color,
                    split_x,
                    rtl: karaoke_rtl,
                    be: fill_be,
                    blur_q: fill_blur_q,
                });
            }
        } else {
            fill_groups
                .entry((fill_color, fill_be, fill_blur_q))
                .or_default()
                .extend(g_path.elements().iter().copied());
        }

        if has_bord {
            max_bord_x = max_bord_x.max(bord_x);
            max_bord_y = max_bord_y.max(bord_y);
            let bx_q = (bord_x * 64.0).round() as i32;
            let by_q = (bord_y * 64.0).round() as i32;
            outline_groups
                .entry((outline_color, bx_q, by_q, be, blur_q))
                .or_default()
                .extend(g_path.elements().iter().copied());
        }

        if border_style == 1 && (shad_x != 0.0 || shad_y != 0.0) && (shadow_color & 0xFF) < 0xFF {
            max_shad_x = max_shad_x.max(shad_x.abs());
            max_shad_y = max_shad_y.max(shad_y.abs());
            let key = (
                shadow_color,
                (shad_x * 64.0).round() as i32,
                (shad_y * 64.0).round() as i32,
                (bord_x * 64.0).round() as i32,
                (bord_y * 64.0).round() as i32,
                be,
                blur_q,
            );
            let entry = shadow_groups
                .entry(key)
                .or_insert_with(|| (BezPath::new(), has_bord));
            entry.0.extend(g_path.elements().iter().copied());
        }
    };

    for g in &ev.glyphs {
        let Some(g_path) = load_glyph_outline(lib, embedded, g, outline_cache.as_deref_mut())
        else {
            continue;
        };
        if g_path.elements().is_empty() {
            continue;
        }
        let xf_spec = GlyphTransformSpec {
            frx_deg: g.frx,
            fry_deg: g.fry,
            frz_deg: g.frz,
            fax: g.fax,
            fay: g.fay,
            asc_px: g.asc_px as f64,
            anchor_x: g.x_px as f64,
            anchor_y: g.y_px as f64,
            center_x: ev.org_x as f64,
            center_y: ev.org_y as f64,
            z_cam: ev.z_cam,
            near_plane: ev.near_plane,
            est_scale: ev.est_scale,
        };
        let transformed = apply_glyph_transform(&g_path, &xf_spec);
        if transformed.elements().is_empty() {
            continue;
        }

        push_geom(
            &transformed,
            g.fill_color,
            g.secondary_color,
            g.outline_color,
            g.shadow_color,
            g.bord_x_px,
            g.bord_y_px,
            g.shad_x_px,
            g.shad_y_px,
            g.be,
            g.blur_x_px,
            g.blur_y_px,
            g.border_style,
            g.karaoke_prog,
            g.karaoke_rtl,
            g.karaoke_x0,
            g.karaoke_x1,
        );
    }

    for d in &ev.drawings {
        let bez = d.outline.to_bez_path(
            d.scale_x as f64,
            d.scale_y as f64,
            0.0,
            d.y_offset_px as f64,
        );
        if bez.elements().is_empty() {
            continue;
        }
        let xf_spec = GlyphTransformSpec {
            frx_deg: d.frx,
            fry_deg: d.fry,
            frz_deg: d.frz,
            fax: d.fax,
            fay: d.fay,
            asc_px: d.asc_px as f64,
            anchor_x: d.x_px as f64,
            anchor_y: d.y_px as f64,
            center_x: ev.org_x as f64,
            center_y: ev.org_y as f64,
            z_cam: ev.z_cam,
            near_plane: ev.near_plane,
            est_scale: ev.est_scale,
        };
        let transformed = apply_glyph_transform(&bez, &xf_spec);
        if transformed.elements().is_empty() {
            continue;
        }
        push_geom(
            &transformed,
            d.fill_color,
            d.fill_color,
            d.outline_color,
            d.shadow_color,
            d.bord_x_px,
            d.bord_y_px,
            d.shad_x_px,
            d.shad_y_px,
            d.be,
            d.blur_x_px,
            d.blur_y_px,
            d.border_style,
            1.0,
            false,
            0.0,
            0.0,
        );
    }

    EventGeometry {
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
    }
}

fn rasterize_event(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
    mut outline_cache: Option<&mut OutlineCache>,
    glyph_cache: Option<&mut GlyphBitmapCache>,
    out: &mut Vec<RenderedImage>,
) {
    if !ev.line_boxes.is_empty() {
        rasterize_line_boxes(&ev.line_boxes, ev, cfg, out);
    }
    if ev.glyphs.is_empty() && ev.drawings.is_empty() {
        return;
    }
    if can_use_glyph_cache(ev)
        && let Some(gcache) = glyph_cache
    {
        let before = out.len();
        if rasterize_event_glyph_cached(
            lib,
            ev,
            embedded,
            cfg,
            outline_cache.as_deref_mut(),
            gcache,
            out,
        ) {
            return;
        }
        out.truncate(before);
    }

    let EventGeometry {
        fill_all,
        mut fill_groups,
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

    // Intersect to [-blur_pad, frame_w + blur_pad) x [-blur_pad, frame_h + blur_pad) before alloc.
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
    let tx = Transform::from_translate(-(x0 as f32), -(y0 as f32));

    // `fill_all` coverage is only needed to subtract fills from outlines.
    let mut fill_all_buf: Option<Vec<u8>> = if outline_groups.is_empty() {
        None
    } else {
        let Some(mut fill_all_mask) = alloc_mask(w, h) else {
            return;
        };
        fill_all_mask.fill_path(&fill_all_path, FillRule::Winding, true, tx);
        Some(fill_all_mask.take())
    };

    // Pre-rasterize & blur each unique outline group once so matching shadows can reuse the mask.
    let mut rendered_outlines: BTreeMap<OutlineKey, Vec<u8>> = BTreeMap::new();
    for (okey, bez) in &outline_groups {
        let (_, bx_q, by_q, be, blur_q) = *okey;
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
        let mut buf = m.take();
        apply_blur_pair(&mut buf, w as usize, h as usize, be, blur_q as f64 / 64.0);
        rendered_outlines.insert(*okey, buf);
    }

    // 1. Emit Shadow layers (2).
    for ((color, sx_q, sy_q, bx_q, by_q, be, blur_q), (bez, has_bord)) in shadow_groups {
        let sx = (sx_q as f32 / 64.0).round() as i32;
        let sy = (sy_q as f32 / 64.0).round() as i32;
        // Fast path: reuse already-stroked & blurred outline mask when a single matching outline exists.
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
            let mut b = m.take();
            apply_blur_pair(&mut b, w as usize, h as usize, be, blur_q as f64 / 64.0);
            owned_src = b;
            owned_src.as_slice()
        };

        let Some(mut buf) = alloc_zero_vec(w as usize * h as usize) else {
            continue;
        };
        let wu = w as usize;
        let hi = h as i32;
        let wi = w as i32;
        for row in 0..hi {
            let sr = row - sy;
            if sr < 0 || sr >= hi {
                continue;
            }
            let src_row = sr as usize * wu;
            let dst_row = row as usize * wu;
            let (c_start, c_end) = (sx.max(0), (wi + sx).min(wi));
            if c_end > c_start {
                let len = (c_end - c_start) as usize;
                let sc = (c_start - sx) as usize;
                let dc = c_start as usize;
                buf[dst_row + dc..dst_row + dc + len]
                    .copy_from_slice(&src_buf[src_row + sc..src_row + sc + len]);
            }
        }
        finalize_and_emit(out, x0, y0, w, h, buf, color, ImageKind::Shadow, ev, cfg);
    }

    // 2. Emit Outline layers (1) with unconditional fill coverage subtraction.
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
            finalize_and_emit(out, x0, y0, w, h, buf, color, ImageKind::Outline, ev, cfg);
        }
    }

    // 3. Emit Character fill layers (0) per color/blur group.
    // If all geometry landed in one unblurred fill group, its coverage equals `fill_all`.
    let reuse_fill_all = fill_all_buf.is_some()
        && fill_groups.len() == 1
        && sweep_items.is_empty()
        && fill_groups
            .keys()
            .next()
            .is_some_and(|(_, be, blur_q)| *be == 0 && *blur_q == 0);
    if reuse_fill_all {
        let ((color, _, _), _bez) = fill_groups.pop_first().unwrap();
        let buf = fill_all_buf.take().unwrap();
        finalize_and_emit(out, x0, y0, w, h, buf, color, ImageKind::Character, ev, cfg);
    } else {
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
            let mut buf = m.take();
            apply_blur_pair(&mut buf, w as usize, h as usize, be, blur_q as f64 / 64.0);
            finalize_and_emit(out, x0, y0, w, h, buf, color, ImageKind::Character, ev, cfg);
        }
    }

    // 4. Emit partially swept karaoke (\kf/\K) dual-color Character fills.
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
        let Some((lit, unlit)) = split_sweep_masks(x0, w, h, &base, item.split_x, item.rtl) else {
            continue;
        };
        finalize_and_emit(
            out,
            x0,
            y0,
            w,
            h,
            unlit,
            item.secondary,
            ImageKind::Character,
            ev,
            cfg,
        );
        finalize_and_emit(
            out,
            x0,
            y0,
            w,
            h,
            lit,
            item.primary,
            ImageKind::Character,
            ev,
            cfg,
        );
    }
}

fn append_rect_signed(bez: &mut BezPath, x: f64, y: f64, w: f64, h: f64) {
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
        return;
    }
    if w == 0.0 || h == 0.0 {
        return;
    }
    bez.move_to((x, y));
    bez.line_to((x + w, y));
    bez.line_to((x + w, y + h));
    bez.line_to((x, y + h));
    bez.close_path();
}

fn append_tiny_skia_to_kurbo(path: &tiny_skia::Path, out: &mut BezPath) {
    use tiny_skia::PathSegment;
    for seg in path.segments() {
        match seg {
            PathSegment::MoveTo(p) => out.move_to((p.x as f64, p.y as f64)),
            PathSegment::LineTo(p) => out.line_to((p.x as f64, p.y as f64)),
            PathSegment::QuadTo(p1, p2) => {
                out.quad_to((p1.x as f64, p1.y as f64), (p2.x as f64, p2.y as f64))
            }
            PathSegment::CubicTo(p1, p2, p3) => out.curve_to(
                (p1.x as f64, p1.y as f64),
                (p2.x as f64, p2.y as f64),
                (p3.x as f64, p3.y as f64),
            ),
            PathSegment::Close => out.close_path(),
        }
    }
}

fn kurbo_to_tiny_skia(bez: &BezPath) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    for el in bez.elements() {
        match *el {
            PathEl::MoveTo(p) => pb.move_to(p.x as f32, p.y as f32),
            PathEl::LineTo(p) => pb.line_to(p.x as f32, p.y as f32),
            PathEl::QuadTo(p1, p2) => {
                pb.quad_to(p1.x as f32, p1.y as f32, p2.x as f32, p2.y as f32)
            }
            PathEl::CurveTo(p1, p2, p3) => pb.cubic_to(
                p1.x as f32,
                p1.y as f32,
                p2.x as f32,
                p2.y as f32,
                p3.x as f32,
                p3.y as f32,
            ),
            PathEl::ClosePath => pb.close(),
        }
    }
    pb.finish()
}
