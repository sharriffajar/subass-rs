//! Fase 1 layout: override tag resolution, PlayRes/LayoutRes/PAR scaling,
//! OS/2 WinAscent/WinDescent metrics, UAX #9 levels -> `harfrust` shaping ->
//! logical `WrapStyle 0..3` wrap -> per-visual-line BiDi reordering.

pub mod bidi_wrap;

use std::sync::Arc;

use read_fonts::TableProvider;
use skrifa::FontRef;
use unicode_bidi::BidiInfo;

use crate::fonts::{FontId, Library};
use crate::parser::{
    ass_colour_to_rgba_u32, parse_text_runs, OverrideTag, ParsedTrack, ScriptInfo, StyleData,
    TextSegment,
};
use crate::{AspectMode, RenderConfig};

use bidi_wrap::{
    annotate_break_opportunities, reorder_visual_line, trim_trailing_ascii_spaces,
    trimmed_width_px, wrap_logical_lines, LogicalGlyph,
};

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
    pub drawing_mode: i32,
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
            drawing_mode: 0,
        }
    }
}

impl ResolvedStyle {
    fn weight(&self) -> u16 {
        match self.bold {
            -1 | 1 => 700,
            w if w >= 100 => w.clamp(100, 900) as u16,
            _ => 400,
        }
    }

    fn apply_tag(&mut self, tag: &OverrideTag, styles: &[StyleData], default_style: &StyleData) {
        match tag {
            OverrideTag::FontName(n) => {
                self.font_name = if n.is_empty() {
                    default_style.font_name.clone()
                } else {
                    n.clone()
                };
            }
            OverrideTag::FontSize(v) => {
                self.font_size = if *v == 0.0 {
                    default_style.font_size
                } else {
                    *v
                };
            }
            OverrideTag::ScaleX(v) => self.scale_x = *v,
            OverrideTag::ScaleY(v) => self.scale_y = *v,
            OverrideTag::Spacing(v) => self.spacing = *v,
            OverrideTag::Border(v) => {
                self.bord_x = *v;
                self.bord_y = *v;
            }
            OverrideTag::BorderX(v) => self.bord_x = *v,
            OverrideTag::BorderY(v) => self.bord_y = *v,
            OverrideTag::Shadow(v) => {
                self.shad_x = *v;
                self.shad_y = *v;
            }
            OverrideTag::ShadowX(v) => self.shad_x = *v,
            OverrideTag::ShadowY(v) => self.shad_y = *v,
            OverrideTag::Colour { index, bgr } => {
                let dst = match index {
                    1 => &mut self.primary_colour,
                    2 => &mut self.secondary_colour,
                    3 => &mut self.outline_colour,
                    4 => &mut self.back_colour,
                    _ => return,
                };
                *dst = (*dst & 0xFF00_0000) | (bgr & 0x00FF_FFFF);
            }
            OverrideTag::Alpha { index, alpha } => {
                let a = (*alpha as u32) << 24;
                match index {
                    0 => {
                        for dst in [
                            &mut self.primary_colour,
                            &mut self.secondary_colour,
                            &mut self.outline_colour,
                            &mut self.back_colour,
                        ] {
                            *dst = (*dst & 0x00FF_FFFF) | a;
                        }
                    }
                    1 => self.primary_colour = (self.primary_colour & 0x00FF_FFFF) | a,
                    2 => self.secondary_colour = (self.secondary_colour & 0x00FF_FFFF) | a,
                    3 => self.outline_colour = (self.outline_colour & 0x00FF_FFFF) | a,
                    4 => self.back_colour = (self.back_colour & 0x00FF_FFFF) | a,
                    _ => {}
                }
            }
            OverrideTag::Bold(v) => self.bold = *v,
            OverrideTag::Italic(v) => self.italic = *v,
            OverrideTag::Underline(v) => self.underline = *v,
            OverrideTag::StrikeOut(v) => self.strike_out = *v,
            OverrideTag::DrawingMode(v) => self.drawing_mode = *v,
            OverrideTag::Reset(name_opt) => {
                let target = name_opt
                    .as_deref()
                    .and_then(|n| styles.iter().find(|s| s.name.eq_ignore_ascii_case(n)))
                    .unwrap_or(default_style);
                *self = ResolvedStyle::from(target);
            }
            _ => {}
        }
    }
}

/// Shaped glyph positioned relative to screen origin, carrying per-glyph style properties.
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
    pub outline_color: u32,
    pub shadow_color: u32,
    pub bord_x_px: f32,
    pub bord_y_px: f32,
    pub shad_x_px: f32,
    pub shad_y_px: f32,
    pub border_style: i32,
    pub underline: bool,
    pub strike_out: bool,
    pub adv_px: f32,
    pub asc_px: f32,
    pub desc_px: f32,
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
}

/// Laid-out dialogue event ready for rasterization.
#[derive(Debug, Clone)]
pub struct PositionedEvent {
    pub glyphs: Vec<PositionedGlyph>,
    pub line_boxes: Vec<VisualLineBox>,
}

#[derive(Debug, Clone, Default)]
pub struct LayoutFrame {
    pub events: Vec<PositionedEvent>,
}

struct StyledChar {
    ch: char,
    style_idx: usize,
}

struct EventLevelMeta {
    alignment: Option<i32>,
    pos: Option<(f64, f64)>,
    wrap_style: Option<i32>,
}

/// Lay out all active events at `now_ms`.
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
        let Some(base_style) = track.styles.get(ev.style_idx).or_else(|| track.styles.first())
        else {
            continue;
        };
        let segs = parse_text_runs(&ev.text);

        // First pass: capture first-wins event-level overrides (\an/\a, \pos/\move) and \q.
        let mut meta = EventLevelMeta {
            alignment: None,
            pos: None,
            wrap_style: None,
        };
        for seg in &segs {
            if let TextSegment::Tags(tags) = seg {
                for t in tags {
                    match t {
                        OverrideTag::Alignment(an) if meta.alignment.is_none() => {
                            meta.alignment = Some(*an);
                        }
                        OverrideTag::Pos(x, y) if meta.pos.is_none() => {
                            meta.pos = Some((*x, *y));
                        }
                        OverrideTag::Move { x1, y1, .. } if meta.pos.is_none() => {
                            // Full \move interpolation arrives in Fase 2.
                            meta.pos = Some((*x1, *y1));
                        }
                        OverrideTag::WrapStyle(q) => {
                            meta.wrap_style = Some(*q);
                        }
                        _ => {}
                    }
                }
            }
        }
        let wrap_style = meta.wrap_style.unwrap_or(track.info.wrap_style).clamp(0, 3);
        let alignment = meta.alignment.unwrap_or(base_style.alignment).clamp(1, 9);

        // Build inline style table and logical paragraphs split by hard breaks.
        let mut styles_tbl: Vec<ResolvedStyle> = vec![ResolvedStyle::from(base_style)];
        let mut cur_style_idx = 0usize;
        let mut paragraphs: Vec<Vec<StyledChar>> = vec![Vec::new()];

        for seg in &segs {
            match seg {
                TextSegment::Tags(tags) => {
                    let mut next = styles_tbl[cur_style_idx].clone();
                    for t in tags {
                        next.apply_tag(t, &track.styles, base_style);
                    }
                    styles_tbl.push(next);
                    cur_style_idx = styles_tbl.len() - 1;
                }
                TextSegment::HardBreak => paragraphs.push(Vec::new()),
                TextSegment::SoftBreak => {
                    if wrap_style == 2 {
                        paragraphs.push(Vec::new());
                    } else if styles_tbl[cur_style_idx].drawing_mode == 0 {
                        paragraphs.last_mut().unwrap().push(StyledChar {
                            ch: ' ',
                            style_idx: cur_style_idx,
                        });
                    }
                }
                TextSegment::HardSpace => {
                    if styles_tbl[cur_style_idx].drawing_mode == 0 {
                        paragraphs.last_mut().unwrap().push(StyledChar {
                            ch: '\u{00A0}',
                            style_idx: cur_style_idx,
                        });
                    }
                }
                TextSegment::Text(s) => {
                    if styles_tbl[cur_style_idx].drawing_mode != 0 {
                        // Drawing mode (\p1+) is rendered in Fase 2.
                        continue;
                    }
                    let para = paragraphs.last_mut().unwrap();
                    for ch in s.chars() {
                        para.push(StyledChar {
                            ch,
                            style_idx: cur_style_idx,
                        });
                    }
                }
            }
        }

        let ml = if ev.margin_l > 0 { ev.margin_l } else { base_style.margin_l } as f64
            * fs_scale.scale_x;
        let mr = if ev.margin_r > 0 { ev.margin_r } else { base_style.margin_r } as f64
            * fs_scale.scale_x;
        let mv = if ev.margin_v > 0 { ev.margin_v } else { base_style.margin_v } as f64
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
        let max_w_px = if meta.pos.is_some() {
            f32::INFINITY
        } else {
            (cfg.frame_w as f64 - eff_ml - eff_mr).max(1.0) as f32
        };

        let mut visual_lines: Vec<Vec<LogicalGlyph>> = Vec::new();
        for para in &paragraphs {
            if para.is_empty() {
                visual_lines.push(Vec::new());
                continue;
            }
            let mut logical = shape_paragraph(
                lib,
                para,
                &styles_tbl,
                &track.fonts,
                &fs_scale,
                cfg.font_scale as f64,
                track.info.kerning,
            );
            annotate_break_opportunities(&mut logical);
            let mut wrapped = wrap_logical_lines(&logical, wrap_style, max_w_px);
            for line in &mut wrapped {
                trim_trailing_ascii_spaces(line);
                reorder_visual_line(line);
            }
            visual_lines.extend(wrapped);
        }

        if visual_lines.iter().all(Vec::is_empty) {
            continue;
        }

        let (bsx, bsy) = if track.info.scaled_border_and_shadow {
            (fs_scale.scale_x, fs_scale.scale_y)
        } else {
            (1.0, 1.0)
        };

        // Measure per-line ascent/descent and total block height.
        let default_asc_desc = {
            let w = ResolvedStyle::from(base_style).weight();
            lib.resolve_with_embedded(&base_style.font_name, w, base_style.italic, &track.fonts)
                .and_then(|(id, _, _)| lib.font_bytes_with_embedded(id, &track.fonts))
                .and_then(|(b, i)| {
                    let f = FontRef::from_index(&b, i).ok()?;
                    let (a, d, u) = win_metrics(&f);
                    let target = base_style.font_size * fs_scale.scale_y * cfg.font_scale as f64;
                    let em = target * (u / (a + d).max(1.0));
                    Some(((a * em / u) as f32, (d * em / u) as f32))
                })
                .unwrap_or((24.0, 6.0))
        };
        let line_metrics: Vec<(f32, f32, f32)> = visual_lines
            .iter()
            .map(|line| {
                let asc = line
                    .iter()
                    .map(|g| g.asc_px)
                    .fold(0.0f32, f32::max)
                    .max(if line.is_empty() { default_asc_desc.0 } else { 0.0 });
                let desc = line
                    .iter()
                    .map(|g| g.desc_px)
                    .fold(0.0f32, f32::max)
                    .max(if line.is_empty() { default_asc_desc.1 } else { 0.0 });
                let w = trimmed_width_px(line);
                (asc, desc, w)
            })
            .collect();

        let line_gap = cfg.line_spacing;
        let total_h: f32 = line_metrics.iter().map(|(a, d, _)| a + d).sum::<f32>()
            + line_gap * (line_metrics.len().saturating_sub(1) as f32);

        let col = (alignment - 1) % 3;
        let row = (alignment - 1) / 3;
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

        let mut glyphs = Vec::new();
        let mut line_boxes = Vec::new();
        let mut cur_y_top = block_top;

        for (line, &(asc_px, desc_px, line_w)) in visual_lines.iter().zip(line_metrics.iter()) {
            let baseline_y = cur_y_top + asc_px;
            let origin_x = if let Some((px, _)) = meta.pos {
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
                    });
                }
            }

            let mut pen_x = Fixed26_6::from_f64(origin_x as f64);
            for g in line {
                let st = &styles_tbl[g.style_idx];
                let x_px = (pen_x.0 + g.x_off_26_6) as f32 / 64.0;
                let y_px = baseline_y - g.y_off_px;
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
                    fill_color: ass_colour_to_rgba_u32(st.primary_colour),
                    outline_color: ass_colour_to_rgba_u32(st.outline_colour),
                    shadow_color: ass_colour_to_rgba_u32(st.back_colour),
                    bord_x_px: (st.bord_x * bsx) as f32,
                    bord_y_px: (st.bord_y * bsy) as f32,
                    shad_x_px: (st.shad_x * bsx) as f32,
                    shad_y_px: (st.shad_y * bsy) as f32,
                    border_style: st.border_style,
                    underline: st.underline,
                    strike_out: st.strike_out,
                    adv_px: Fixed26_6(g.adv_26_6).to_f32(),
                    asc_px: g.asc_px,
                    desc_px: g.desc_px,
                });
                pen_x.0 = pen_x.0.saturating_add(g.adv_26_6);
            }

            cur_y_top += asc_px + desc_px + line_gap;
        }

        if !glyphs.is_empty() || !line_boxes.is_empty() {
            out.events.push(PositionedEvent { glyphs, line_boxes });
        }
    }
    out
}

fn shape_paragraph(
    lib: &Library,
    para: &[StyledChar],
    styles: &[ResolvedStyle],
    embedded: &[crate::parser::EmbeddedFont],
    fs_scale: &FrameScale,
    global_font_scale: f64,
    kerning: bool,
) -> Vec<LogicalGlyph> {
    let text: String = para.iter().map(|sc| sc.ch).collect();
    let bidi = BidiInfo::new(&text, Some(unicode_bidi::Level::ltr()));
    let mut levels: Vec<u8> = Vec::with_capacity(para.len());
    let mut byte_pos = 0usize;
    for sc in para {
        levels.push(bidi.levels.get(byte_pos).map(|l| l.number()).unwrap_or(0));
        byte_pos += sc.ch.len_utf8();
    }

    // Resolve font per character so CJK/Arabic/Latin mix cleanly without breaking shaping runs on color.
    struct ResolvedChar {
        ch: char,
        style_idx: usize,
        level: u8,
        font_id: FontId,
        faux_bold: bool,
        faux_italic: bool,
        font_size_bits: u64,
        spacing_bits: u64,
    }
    let mut rchars = Vec::with_capacity(para.len());
    for (sc, &lvl) in para.iter().zip(levels.iter()) {
        let st = &styles[sc.style_idx];
        let req_w = st.weight();
        let req_it = st.italic;
        let Some((prim_id, _, _)) =
            lib.resolve_with_embedded(&st.font_name, req_w, req_it, embedded)
        else {
            continue;
        };
        let (fid, actual_w, actual_it) =
            lib.fallback_for_char(prim_id, sc.ch, req_w, req_it, embedded);
        rchars.push(ResolvedChar {
            ch: sc.ch,
            style_idx: sc.style_idx,
            level: lvl,
            font_id: fid,
            faux_bold: req_w >= 600 && actual_w < 600,
            faux_italic: req_it && !actual_it,
            font_size_bits: st.font_size.to_bits(),
            spacing_bits: st.spacing.to_bits(),
        });
    }

    // Split shaping runs ONLY on (font_id, font_size, spacing, bidi_level, faux_bold, faux_italic).
    // Color/alpha overrides do NOT break cursive Arabic shaping.
    let mut out = Vec::with_capacity(rchars.len());
    let mut start = 0usize;
    while start < rchars.len() {
        let key = (
            rchars[start].font_id,
            rchars[start].font_size_bits,
            rchars[start].spacing_bits,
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
        let sx = (st0.scale_x / 100.0) * (fs_scale.scale_x / fs_scale.scale_y);
        let sy = st0.scale_y / 100.0;
        let upem_to_px_y = em_size_px / upem;
        let upem_to_px_x = upem_to_px_y * sx;
        let spacing_px = st0.spacing * fs_scale.scale_x;
        let asc_px = (ascent * em_size_px / upem) as f32;
        let desc_px = (descent * em_size_px / upem) as f32;

        let mut run_str = String::new();
        let mut byte_to_char_idx = Vec::with_capacity(run.len());
        for (i, rc) in run.iter().enumerate() {
            byte_to_char_idx.push((run_str.len(), i));
            run_str.push(rc.ch);
        }
        let rtl = key.3 % 2 == 1;
        if let Some(mut shaped) = shape_run(Arc::clone(&bytes), face_index, &run_str, rtl, kerning) {
            if rtl {
                // harfrust emits RTL runs already in visual LTR order; flip back to
                // logical order so wrapping, trimming, and UAX #9 L2 work without
                // double-reversing cursive Arabic glyphs.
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
                out.push(LogicalGlyph {
                    ch: rc.ch,
                    is_ascii_space: rc.ch == ' ',
                    font_id: key.0,
                    glyph_id: g.glyph_id,
                    adv_26_6: Fixed26_6::from_f64(g.x_advance as f64 * upem_to_px_x + spacing_px).0,
                    x_off_26_6: Fixed26_6::from_f64(g.x_offset as f64 * upem_to_px_x).0,
                    y_off_px: (g.y_offset as f64 * upem_to_px_y) as f32,
                    em_size_px: em_size_px as f32,
                    asc_px,
                    desc_px,
                    scale_x: sx as f32,
                    scale_y: sy as f32,
                    faux_bold: key.4,
                    faux_italic: key.5,
                    style_idx: rc.style_idx,
                    bidi_level: key.3,
                    break_after: false,
                });
            }
        }
        start = end;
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
        st.apply_tag(&OverrideTag::Colour { index: 1, bgr: 0x0000FF }, &[def.clone(), alt.clone()], &def);
        st.apply_tag(&OverrideTag::Alpha { index: 1, alpha: 0x40 }, &[def.clone(), alt.clone()], &def);
        assert_eq!(st.primary_colour, 0x4000_00FF);
        st.apply_tag(&OverrideTag::Reset(Some("Alt".into())), &[def.clone(), alt], &def);
        assert_eq!(st.primary_colour, 0x0000_FF00);
    }
}
