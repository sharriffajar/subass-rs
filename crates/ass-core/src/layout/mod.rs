//! Fase 0 layout: PlayRes/LayoutRes/PAR scaling, OS/2 WinAscent/WinDescent metrics,
//! UAX #9 paragraph embedding levels, `harfrust` shaping, and alignment placement.

use read_fonts::TableProvider;
use skrifa::FontRef;
use unicode_bidi::BidiInfo;

use crate::fonts::{FontId, Library};
use crate::parser::{ass_colour_to_rgba_u32, strip_override_blocks, ParsedTrack, ScriptInfo};
use crate::{AspectMode, RenderConfig};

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

/// Active coordinate scaling factors from `LayoutRes` to screen pixels.
#[derive(Debug, Clone, Copy)]
pub struct FrameScale {
    pub scale_x: f64,
    pub scale_y: f64,
    pub par: f64,
    pub layout_res_x: f64,
    pub layout_res_y: f64,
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
    let layout_res_x = if info.layout_res_x > 0 {
        info.layout_res_x as f64
    } else {
        play_x
    };
    let layout_res_y = if info.layout_res_y > 0 {
        info.layout_res_y as f64
    } else {
        play_y
    };
    let scale_y = cfg.frame_h as f64 / layout_res_y;
    let par = match cfg.aspect_mode {
        AspectMode::PixelAspect if cfg.par > 0.0 => cfg.par as f64,
        AspectMode::Ratio if cfg.dar > 0.0 && cfg.sar > 0.0 => cfg.dar as f64 / cfg.sar as f64,
        _ => 1.0,
    };
    let scale_x = scale_y / par;
    Some(FrameScale {
        scale_x,
        scale_y,
        par,
        layout_res_x,
        layout_res_y,
    })
}

/// Shaped glyph positioned relative to the screen origin.
#[derive(Debug, Clone)]
pub struct PositionedGlyph {
    pub font_id: FontId,
    pub glyph_id: u16,
    pub x_px: f32,
    pub y_px: f32,
    pub size_px: f32,
    pub scale_x: f32,
    pub scale_y: f32,
}

/// Laid-out dialogue event ready for rasterization.
#[derive(Debug, Clone)]
pub struct PositionedEvent {
    pub glyphs: Vec<PositionedGlyph>,
    pub fill_color: u32,
    pub outline_color: u32,
    pub shadow_color: u32,
    pub bord_x_px: f32,
    pub bord_y_px: f32,
    pub shad_x_px: f32,
    pub shad_y_px: f32,
}

#[derive(Debug, Clone, Default)]
pub struct LayoutFrame {
    pub events: Vec<PositionedEvent>,
}

/// Lay out all active events at `now_ms` (Fase 0 vertical slice: single-line plain text).
pub fn layout_frame(
    lib: &Library,
    track: &ParsedTrack,
    cfg: &RenderConfig,
    now_ms: i64,
) -> LayoutFrame {
    let Some(fs_scale) = compute_frame_scale(&track.info, cfg) else {
        return LayoutFrame::default();
    };
    let mut active: Vec<_> = track
        .events
        .iter()
        .enumerate()
        .filter(|(_, ev)| {
            let end_ms = ev.start_ms.saturating_add(ev.duration_ms);
            ev.start_ms <= now_ms && now_ms < end_ms
        })
        .collect();
    active.sort_by_key(|(idx, ev)| (ev.layer, ev.start_ms, *idx));

    let mut out = LayoutFrame::default();
    for (_, ev) in active {
        let Some(style) = track.styles.get(ev.style_idx).or_else(|| track.styles.first()) else {
            continue;
        };
        let weight = match style.bold {
            -1 | 1 => 700,
            w if w >= 100 => w.clamp(100, 900) as u16,
            _ => 400,
        };
        let Some(face) = lib.resolve(&style.font_name, weight, style.italic) else {
            continue;
        };
        let Some((bytes, face_index)) = lib.font_bytes(face.id) else {
            continue;
        };
        let Ok(sk_font) = FontRef::from_index(&bytes, face_index) else {
            continue;
        };

        let (ascent, descent, upem) = win_metrics(&sk_font);
        let win_sum = (ascent + descent).max(1.0);
        let target_px_y = style.font_size * fs_scale.scale_y * cfg.font_scale as f64;
        let em_size_px = target_px_y * (upem / win_sum);
        let sx = (style.scale_x / 100.0) * (fs_scale.scale_x / fs_scale.scale_y);
        let sy = style.scale_y / 100.0;

        let plain = strip_override_blocks(&ev.text)
            .replace("\\N", " ")
            .replace("\\n", " ")
            .replace("\\h", "\u{00A0}");
        if plain.is_empty() {
            continue;
        }

        // Step 1: UAX #9 embedding-level analysis on the logical line.
        let bidi = BidiInfo::new(&plain, None);
        let level_is_rtl = bidi
            .paragraphs
            .first()
            .is_some_and(|p| bidi.levels.get(p.range.start).is_some_and(|l| l.is_rtl()));

        // Step 2: Shape in UnitsPerEm using HarfRust, then scale to Fixed26_6.
        let Some(shaped) = shape_run(std::sync::Arc::clone(&bytes), face_index, &plain, level_is_rtl)
        else {
            continue;
        };

        let upem_to_px_y = em_size_px / upem;
        let upem_to_px_x = upem_to_px_y * sx;
        let spacing_px = style.spacing * fs_scale.scale_x;

        let total_adv_26_6: i32 = shaped
            .iter()
            .map(|g| {
                Fixed26_6::from_f64(g.x_advance as f64 * upem_to_px_x + spacing_px).0
            })
            .sum();
        let line_width_px = Fixed26_6(total_adv_26_6).to_f32();
        let asc_px = (ascent * em_size_px / upem) as f32;
        let desc_px = (descent * em_size_px / upem) as f32;
        let line_h_px = asc_px + desc_px;

        let ml = if ev.margin_l > 0 { ev.margin_l } else { style.margin_l } as f64
            * fs_scale.scale_x;
        let mr = if ev.margin_r > 0 { ev.margin_r } else { style.margin_r } as f64
            * fs_scale.scale_x;
        let mv = if ev.margin_v > 0 { ev.margin_v } else { style.margin_v } as f64
            * fs_scale.scale_y;

        let an = style.alignment.clamp(1, 9);
        let col = (an - 1) % 3;
        let row = (an - 1) / 3;
        let avail_w = cfg.frame_w as f32 - ml as f32 - mr as f32;
        let origin_x = match col {
            0 => ml as f32,
            1 => ml as f32 + (avail_w - line_width_px) * 0.5,
            _ => cfg.frame_w as f32 - mr as f32 - line_width_px,
        };
        let baseline_y = match row {
            0 => cfg.frame_h as f32 - mv as f32 - desc_px,
            1 => (cfg.frame_h as f32 - line_h_px) * 0.5 + asc_px,
            _ => mv as f32 + asc_px,
        };

        let mut pen_x = Fixed26_6::from_f64(origin_x as f64);
        let mut glyphs = Vec::with_capacity(shaped.len());
        for g in shaped {
            let x_px = (pen_x.0 + Fixed26_6::from_f64(g.x_offset as f64 * upem_to_px_x).0) as f32
                / 64.0;
            let y_px = baseline_y - (g.y_offset as f64 * upem_to_px_y) as f32;
            glyphs.push(PositionedGlyph {
                font_id: face.id,
                glyph_id: g.glyph_id,
                x_px,
                y_px,
                size_px: em_size_px as f32,
                scale_x: sx as f32,
                scale_y: sy as f32,
            });
            pen_x.0 = pen_x
                .0
                .saturating_add(Fixed26_6::from_f64(g.x_advance as f64 * upem_to_px_x + spacing_px).0);
        }

        let (bsx, bsy) = if track.info.scaled_border_and_shadow {
            (fs_scale.scale_x, fs_scale.scale_y)
        } else {
            (1.0, 1.0)
        };
        out.events.push(PositionedEvent {
            glyphs,
            fill_color: ass_colour_to_rgba_u32(style.primary_colour),
            outline_color: ass_colour_to_rgba_u32(style.outline_colour),
            shadow_color: ass_colour_to_rgba_u32(style.back_colour),
            bord_x_px: (style.outline * bsx) as f32,
            bord_y_px: (style.outline * bsy) as f32,
            shad_x_px: (style.shadow * bsx) as f32,
            shad_y_px: (style.shadow * bsy) as f32,
        });
    }
    out
}

fn win_metrics(font: &FontRef<'_>) -> (f64, f64, f64) {
    let upem = font.head().map(|h| h.units_per_em() as f64).unwrap_or(1000.0);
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
    x_advance: i32,
    x_offset: i32,
    y_offset: i32,
}

/// True if `ch` allows line breaks around ideographs under Fase 1 `WrapStyle` rules.
pub fn is_cjk_ideograph_break(ch: char) -> bool {
    use icu_properties::props::LineBreak;
    let lb = icu_properties::CodePointMapData::<LineBreak>::new().get(ch);
    matches!(lb, LineBreak::Ideographic)
}

fn shape_run(
    bytes: std::sync::Arc<[u8]>,
    face_index: u32,
    text: &str,
    rtl: bool,
) -> Option<Vec<ShapedGlyph>> {
    struct ArcBytes(std::sync::Arc<[u8]>);
    impl AsRef<[u8]> for ArcBytes {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }
    let blob: std::sync::Arc<dyn AsRef<[u8]> + Send + Sync> = std::sync::Arc::new(ArcBytes(bytes));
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
    harfrust::shape(&shaper_font, &mut buf, harfrust::ShapeOptions::default()).ok()?;
    let infos = buf.glyph_infos();
    let pos = buf.glyph_positions();
    let mut out = Vec::with_capacity(infos.len());
    for (info, p) in infos.iter().zip(pos.iter()) {
        out.push(ShapedGlyph {
            glyph_id: info.glyph_id as u16,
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
}
