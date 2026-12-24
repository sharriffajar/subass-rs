//! Fase 0 CPU rasterizer using `skrifa` outlines + `kurbo` + `tiny-skia::Mask`.
//!
//! Uses coverage-buffer compositing (`max(dst, src)`) and unconditional fill
//! subtraction (`out_a.saturating_sub(fill_a)`) before emitting `RenderedImage`.

use kurbo::{BezPath, PathEl};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use tiny_skia::{FillRule, LineCap, LineJoin, Mask, PathBuilder, Stroke, Transform};

use crate::fonts::Library;
use crate::layout::{LayoutFrame, PositionedEvent};
use crate::{ImageKind, RenderConfig, RenderedImage};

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
pub fn rasterize_frame(lib: &Library, frame: &LayoutFrame, cfg: &RenderConfig) -> Vec<RenderedImage> {
    let mut images = Vec::new();
    for ev in &frame.events {
        rasterize_event(lib, ev, cfg, &mut images);
    }
    images
}

fn rasterize_event(
    lib: &Library,
    ev: &PositionedEvent,
    cfg: &RenderConfig,
    out: &mut Vec<RenderedImage>,
) {
    let mut combined = BezPath::new();
    for g in &ev.glyphs {
        let Some((bytes, face_index)) = lib.font_bytes(g.font_id) else {
            continue;
        };
        let Ok(font) = FontRef::from_index(&bytes, face_index) else {
            continue;
        };
        let outlines = font.outline_glyphs();
        let Some(outline) = outlines.get(GlyphId::new(g.glyph_id as u32)) else {
            continue;
        };
        let mut pen = KurboPen(BezPath::new());
        let settings = DrawSettings::unhinted(Size::new(g.size_px), LocationRef::default());
        if outline.draw(settings, &mut pen).is_err() {
            continue;
        }
        // skrifa emits outlines in Y-up space; flip Y to screen Y-down first.
        let xf = kurbo::Affine::new([
            g.scale_x as f64,
            0.0,
            0.0,
            -(g.scale_y as f64),
            g.x_px as f64,
            g.y_px as f64,
        ]);
        let mut transformed = pen.0;
        transformed.apply_affine(xf);
        combined.extend(transformed);
    }

    let Some(sk_path) = kurbo_to_tiny_skia(&combined) else {
        return;
    };
    let bounds = sk_path.bounds();
    let pad = ev.bord_x_px.max(ev.bord_y_px).ceil() + 2.0;
    let shad_pad_x = ev.shad_x_px.abs().ceil();
    let shad_pad_y = ev.shad_y_px.abs().ceil();

    let x0 = (bounds.left() - pad - shad_pad_x).floor().max(0.0) as i32;
    let y0 = (bounds.top() - pad - shad_pad_y).floor().max(0.0) as i32;
    let x1 = (bounds.right() + pad + shad_pad_x).ceil().min(cfg.frame_w as f32) as i32;
    let y1 = (bounds.bottom() + pad + shad_pad_y).ceil().min(cfg.frame_h as f32) as i32;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let w = (x1 - x0) as u32;
    let h = (y1 - y0) as u32;
    let tx = Transform::from_translate(-(x0 as f32), -(y0 as f32));

    let Some(mut fill_mask) = Mask::new(w, h) else {
        return;
    };
    fill_mask.fill_path(&sk_path, FillRule::Winding, true, tx);

    let bord_width = (ev.bord_x_px.max(ev.bord_y_px) * 2.0).max(0.0);
    let outline_mask = if bord_width > 0.0 {
        let mut m = Mask::new(w, h);
        if let Some(ref mut mask) = m {
            let stroke = Stroke {
                width: bord_width,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            if let Some(stroked) = sk_path.stroke(&stroke, 1.0) {
                mask.fill_path(&stroked, FillRule::Winding, true, tx);
            }
        }
        m
    } else {
        None
    };

    // Emit Shadow (2) -> Outline (1) -> Character (0).
    let shadow_alpha_byte = ev.shadow_color & 0xFF;
    if (ev.shad_x_px != 0.0 || ev.shad_y_px != 0.0) && shadow_alpha_byte < 0xFF {
        let src_mask = outline_mask.as_ref().unwrap_or(&fill_mask);
        let src_data = src_mask.data();
        let mut shadow_buf = vec![0u8; (w * h) as usize];
        let sx = ev.shad_x_px.round() as i32;
        let sy = ev.shad_y_px.round() as i32;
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
                shadow_buf[(row as u32 * w + col as u32) as usize] =
                    src_data[(sr as u32 * w + sc as u32) as usize];
            }
        }
        out.push(RenderedImage {
            x: x0,
            y: y0,
            w,
            h,
            stride: w as usize,
            alpha: shadow_buf,
            color: ev.shadow_color,
            kind: ImageKind::Shadow,
        });
    }

    if let Some(ref om) = outline_mask {
        let outline_alpha_byte = ev.outline_color & 0xFF;
        if outline_alpha_byte < 0xFF {
            let fill_data = fill_mask.data();
            let mut out_buf: Vec<u8> = om
                .data()
                .iter()
                .zip(fill_data.iter())
                .map(|(&oa, &fa)| oa.saturating_sub(fa))
                .collect();
            if out_buf.iter().any(|&a| a > 0) {
                out.push(RenderedImage {
                    x: x0,
                    y: y0,
                    w,
                    h,
                    stride: w as usize,
                    alpha: std::mem::take(&mut out_buf),
                    color: ev.outline_color,
                    kind: ImageKind::Outline,
                });
            }
        }
    }

    let fill_alpha_byte = ev.fill_color & 0xFF;
    if fill_alpha_byte < 0xFF && fill_mask.data().iter().any(|&a| a > 0) {
        out.push(RenderedImage {
            x: x0,
            y: y0,
            w,
            h,
            stride: w as usize,
            alpha: fill_mask.data().to_vec(),
            color: ev.fill_color,
            kind: ImageKind::Character,
        });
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
