//! Fase 1 CPU rasterizer using `skrifa` outlines + `kurbo` + `tiny-skia::Mask`.
//!
//! Features:
//! - Y-up font outline flip before faux italic (`Affine::skew(-0.21, 0.0)`) and faux bold
//! - Underline (`\u1`) and strikeout (`\s1`) bars
//! - Per-color-group coverage compositing (`max(dst, src)`) + unconditional fill subtraction
//! - Anisotropic border (`\xbord != \ybord`) and `BorderStyle = 3` boxes
//! - Overflow checks and fallible `try_reserve` before buffer allocation

use std::collections::BTreeMap;

use kurbo::{BezPath, PathEl};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use tiny_skia::{FillRule, LineCap, LineJoin, Mask, PathBuilder, Rect, Stroke, Transform};

use crate::fonts::Library;
use crate::layout::{LayoutFrame, PositionedEvent, VisualLineBox};
use crate::parser::EmbeddedFont;
use crate::{ImageKind, RenderConfig, RenderedImage};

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
        self.0.quad_to((cx0 as f64, cy0 as f64), (x as f64, y as f64));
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
        rasterize_event(lib, ev, embedded, cfg, &mut images);
    }
    images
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

fn rasterize_line_boxes(boxes: &[VisualLineBox], cfg: &RenderConfig, out: &mut Vec<RenderedImage>) {
    for b in boxes {
        let bx0 = (b.x - b.pad_x).floor();
        let by0 = (b.y_top - b.pad_y).floor();
        let bx1 = (b.x + b.width + b.pad_x).ceil();
        let by1 = (b.y_top + b.height + b.pad_y).ceil();

        if (b.shad_x_px != 0.0 || b.shad_y_px != 0.0) && (b.shadow_color & 0xFF) < 0xFF {
            let sx0 = (bx0 + b.shad_x_px).max(0.0) as i32;
            let sy0 = (by0 + b.shad_y_px).max(0.0) as i32;
            let sx1 = (bx1 + b.shad_x_px).min(cfg.frame_w as f32) as i32;
            let sy1 = (by1 + b.shad_y_px).min(cfg.frame_h as f32) as i32;
            if sx1 > sx0 && sy1 > sy0 {
                let w = (sx1 - sx0) as u32;
                let h = (sy1 - sy0) as u32;
                if let Some(mut alpha) = alloc_zero_vec(w as usize * h as usize) {
                    alpha.fill(255);
                    out.push(RenderedImage {
                        x: sx0,
                        y: sy0,
                        w,
                        h,
                        stride: w as usize,
                        alpha,
                        color: b.shadow_color,
                        kind: ImageKind::Shadow,
                    });
                }
            }
        }

        if (b.box_color & 0xFF) < 0xFF {
            let x0 = bx0.max(0.0) as i32;
            let y0 = by0.max(0.0) as i32;
            let x1 = bx1.min(cfg.frame_w as f32) as i32;
            let y1 = by1.min(cfg.frame_h as f32) as i32;
            if x1 > x0 && y1 > y0 {
                let w = (x1 - x0) as u32;
                let h = (y1 - y0) as u32;
                if let Some(mut alpha) = alloc_zero_vec(w as usize * h as usize) {
                    alpha.fill(255);
                    out.push(RenderedImage {
                        x: x0,
                        y: y0,
                        w,
                        h,
                        stride: w as usize,
                        alpha,
                        color: b.box_color,
                        kind: ImageKind::Outline,
                    });
                }
            }
        }
    }
}

fn stroke_path_anisotropic(
    path: &tiny_skia::Path,
    bx: f32,
    by: f32,
) -> Option<tiny_skia::Path> {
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
    // Scale path so anisotropic (bx, by) becomes a circular stroke of radius max(bx, by).
    let rx = bx.max(0.05);
    let ry = by.max(0.05);
    let ratio_x = ry / rx;
    let scaled_in = path.clone().transform(Transform::from_scale(ratio_x, 1.0))?;
    let stroke = Stroke {
        width: ry * 2.0,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let stroked = scaled_in.stroke(&stroke, 1.0)?;
    stroked.transform(Transform::from_scale(1.0 / ratio_x, 1.0))
}

fn rasterize_event(
    lib: &Library,
    ev: &PositionedEvent,
    embedded: &[EmbeddedFont],
    cfg: &RenderConfig,
    out: &mut Vec<RenderedImage>,
) {
    // Emit BorderStyle=3 boxes first (shadow then box).
    if !ev.line_boxes.is_empty() {
        rasterize_line_boxes(&ev.line_boxes, cfg, out);
    }
    if ev.glyphs.is_empty() {
        return;
    }

    type OutlineKey = (u32, i32, i32);
    type ShadowKey = (u32, i32, i32, i32, i32);
    let mut fill_all = BezPath::new();
    let mut fill_groups: BTreeMap<u32, BezPath> = BTreeMap::new();
    let mut outline_groups: BTreeMap<OutlineKey, BezPath> = BTreeMap::new();
    let mut shadow_groups: BTreeMap<ShadowKey, (BezPath, bool)> = BTreeMap::new();

    let mut max_bord_x = 0.0f32;
    let mut max_bord_y = 0.0f32;
    let mut max_shad_x = 0.0f32;
    let mut max_shad_y = 0.0f32;

    for g in &ev.glyphs {
        let Some((bytes, face_index)) = lib.font_bytes_with_embedded(g.font_id, embedded) else {
            continue;
        };
        let Ok(font) = FontRef::from_index(&bytes, face_index) else {
            continue;
        };
        let outlines = font.outline_glyphs();
        let mut g_path = BezPath::new();
        if let Some(outline) = outlines.get(GlyphId::new(g.glyph_id as u32)) {
            let mut pen = KurboPen(BezPath::new());
            let settings = DrawSettings::unhinted(Size::new(g.size_px), LocationRef::default());
            if outline.draw(settings, &mut pen).is_ok() {
                // skrifa emits Y-up; flip Y-down first, then apply faux italic skew (-0.21) at y=0.
                let mut xf = kurbo::Affine::new([
                    g.scale_x as f64,
                    0.0,
                    0.0,
                    -(g.scale_y as f64),
                    0.0,
                    0.0,
                ]);
                if g.faux_italic {
                    xf = kurbo::Affine::skew(-0.21, 0.0) * xf;
                }
                xf = kurbo::Affine::translate((g.x_px as f64, g.y_px as f64)) * xf;
                let mut p = pen.0;
                p.apply_affine(xf);
                g_path.extend(p);
            }
        }

        // Faux bold: expand stroke slightly and merge into glyph fill path.
        if g.faux_bold
            && !g_path.elements().is_empty()
            && let Some(sk) = kurbo_to_tiny_skia(&g_path)
        {
            let stroke = Stroke {
                width: (g.size_px * 0.05).max(0.5),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            if let Some(expanded) = sk.stroke(&stroke, 1.0) {
                append_tiny_skia_to_kurbo(&expanded, &mut g_path);
            }
        }

        // Underline and strikeout bars.
        let thick = (g.size_px * 0.05).max(1.0);
        if g.underline && g.adv_px > 0.0 {
            let y = g.y_px + g.desc_px * 0.25;
            append_rect(&mut g_path, g.x_px, y, g.adv_px, thick);
        }
        if g.strike_out && g.adv_px > 0.0 {
            let y = g.y_px - g.asc_px * 0.3;
            append_rect(&mut g_path, g.x_px, y, g.adv_px, thick);
        }

        if g_path.elements().is_empty() {
            continue;
        }

        fill_all.extend(g_path.elements().iter().copied());
        fill_groups
            .entry(g.fill_color)
            .or_default()
            .extend(g_path.elements().iter().copied());

        let has_bord = g.border_style == 1 && (g.bord_x_px > 0.0 || g.bord_y_px > 0.0);
        if has_bord {
            max_bord_x = max_bord_x.max(g.bord_x_px);
            max_bord_y = max_bord_y.max(g.bord_y_px);
            let bx_q = (g.bord_x_px * 64.0).round() as i32;
            let by_q = (g.bord_y_px * 64.0).round() as i32;
            outline_groups
                .entry((g.outline_color, bx_q, by_q))
                .or_default()
                .extend(g_path.elements().iter().copied());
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
            );
            let entry = shadow_groups
                .entry(key)
                .or_insert_with(|| (BezPath::new(), has_bord));
            entry.0.extend(g_path.elements().iter().copied());
        }
    }

    let Some(fill_all_path) = kurbo_to_tiny_skia(&fill_all) else {
        return;
    };
    let bounds = fill_all_path.bounds();
    let pad_x = max_bord_x.ceil() + max_shad_x.ceil() + 2.0;
    let pad_y = max_bord_y.ceil() + max_shad_y.ceil() + 2.0;

    let x0 = (bounds.left() - pad_x).floor().max(0.0) as i32;
    let y0 = (bounds.top() - pad_y).floor().max(0.0) as i32;
    let x1 = (bounds.right() + pad_x).ceil().min(cfg.frame_w as f32) as i32;
    let y1 = (bounds.bottom() + pad_y).ceil().min(cfg.frame_h as f32) as i32;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let w = (x1 - x0) as u32;
    let h = (y1 - y0) as u32;
    let tx = Transform::from_translate(-(x0 as f32), -(y0 as f32));

    let Some(mut fill_all_mask) = alloc_mask(w, h) else {
        return;
    };
    fill_all_mask.fill_path(&fill_all_path, FillRule::Winding, true, tx);

    // 1. Emit Shadow layers (2).
    for ((color, sx_q, sy_q, bx_q, by_q), (bez, has_bord)) in shadow_groups {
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
        let sx = (sx_q as f32 / 64.0).round() as i32;
        let sy = (sy_q as f32 / 64.0).round() as i32;
        let Some(mut buf) = alloc_zero_vec(w as usize * h as usize) else {
            continue;
        };
        let src = m.data();
        for row in 0..h as i32 {
            let sr = row - sy;
            if sr < 0 || sr >= h as i32 {
                continue;
            }
            for col in 0..w as i32 {
                let sc = col - sx;
                if sc < 0 || sc >= w as i32 {
                    continue;
                }
                buf[(row as u32 * w + col as u32) as usize] =
                    src[(sr as u32 * w + sc as u32) as usize];
            }
        }
        if buf.iter().any(|&a| a > 0) {
            out.push(RenderedImage {
                x: x0,
                y: y0,
                w,
                h,
                stride: w as usize,
                alpha: buf,
                color,
                kind: ImageKind::Shadow,
            });
        }
    }

    // 2. Emit Outline layers (1) with unconditional fill coverage subtraction.
    let fill_all_data = fill_all_mask.data();
    for ((color, bx_q, by_q), bez) in outline_groups {
        if (color & 0xFF) >= 0xFF {
            continue;
        }
        let Some(path) = kurbo_to_tiny_skia(&bez) else {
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
        let buf: Vec<u8> = m
            .data()
            .iter()
            .zip(fill_all_data.iter())
            .map(|(&oa, &fa)| oa.saturating_sub(fa))
            .collect();
        if buf.iter().any(|&a| a > 0) {
            out.push(RenderedImage {
                x: x0,
                y: y0,
                w,
                h,
                stride: w as usize,
                alpha: buf,
                color,
                kind: ImageKind::Outline,
            });
        }
    }

    // 3. Emit Character fill layers (0) per color group.
    for (color, bez) in fill_groups {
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
        if m.data().iter().any(|&a| a > 0) {
            out.push(RenderedImage {
                x: x0,
                y: y0,
                w,
                h,
                stride: w as usize,
                alpha: m.data().to_vec(),
                color,
                kind: ImageKind::Character,
            });
        }
    }
}

fn append_rect(bez: &mut BezPath, x: f32, y: f32, w: f32, h: f32) {
    if let Some(_r) = Rect::from_xywh(x, y, w, h) {
        bez.move_to((x as f64, y as f64));
        bez.line_to(((x + w) as f64, y as f64));
        bez.line_to(((x + w) as f64, (y + h) as f64));
        bez.line_to((x as f64, (y + h) as f64));
        bez.close_path();
    }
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
            PathEl::QuadTo(p1, p2) => pb.quad_to(p1.x as f32, p1.y as f32, p2.x as f32, p2.y as f32),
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
