//! UAX #9 embedding analysis, logical-order `WrapStyle 0..3` wrapping with CJK `LineBreak`,
//! trailing-space trimming (preserving `\h`), and per-visual-line BiDi reordering.

use icu_properties::props::LineBreak;
use icu_properties::CodePointMapData;

use super::Fixed26_6;

/// One logical shaped glyph unit tracked through wrapping and visual reordering.
#[derive(Debug, Clone)]
pub struct LogicalGlyph {
    pub ch: char,
    pub is_ascii_space: bool,
    pub font_id: crate::fonts::FontId,
    pub glyph_id: u16,
    pub adv_26_6: i32,
    /// Unspaced glyph advance in 26.6 px (used for underline/strikeout width).
    pub glyph_adv_26_6: i32,
    pub x_off_26_6: i32,
    pub y_off_px: f32,
    pub em_size_px: f32,
    pub asc_px: f32,
    pub desc_px: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub faux_bold: bool,
    pub faux_italic: bool,
    pub style_idx: usize,
    pub para_idx: u32,
    pub source_idx: u32,
    pub bidi_level: u8,
    pub break_after: bool,
    pub karaoke_span_id: u32,
    pub karaoke_prog: f32,
    pub karaoke_is_sweep: bool,
    pub karaoke_is_outline: bool,
}

/// Mark break opportunities on `glyphs` using libass defaults (ASCII spaces only).
///
/// Kept for existing callers/tests; behavior equals UAX #14 / CJK breaks enabled.
pub fn annotate_break_opportunities(glyphs: &mut [LogicalGlyph]) {
    annotate_break_opportunities_ext(glyphs, true);
}

/// Mark break opportunities with explicit `ASS_FEATURE_WRAP_UNICODE` toggle.
///
/// libass only treats `' '` as breakable unless `ASS_FEATURE_WRAP_UNICODE` is enabled,
/// in which case libunibreak's UAX #14 line-breaking opportunities are used.
pub fn annotate_break_opportunities_ext(glyphs: &mut [LogicalGlyph], unicode_wrap: bool) {
    let lb_map = if unicode_wrap {
        Some(CodePointMapData::<LineBreak>::new())
    } else {
        None
    };
    let len = glyphs.len();
    for i in 0..len {
        let ch = glyphs[i].ch;
        // libass `ass_get_next_char` maps literal tabs to ASCII spaces.
        let mut can_break = matches!(ch, ' ' | '\t');
        if !can_break
            && let Some(map) = lb_map.as_ref()
            && let Some(nch) = glyphs.get(i + 1).map(|g| g.ch)
        {
            let lb = map.get(ch);
            let nlb = map.get(nch);
            let is_cjk_pair = matches!(lb, LineBreak::Ideographic)
                || matches!(nlb, LineBreak::Ideographic);
            if is_cjk_pair && !is_no_break_before(nlb) && !is_no_break_after(lb) {
                can_break = true;
            }
        }
        glyphs[i].break_after = can_break;
    }
    if let Some(last) = glyphs.last_mut() {
        last.break_after = false;
    }
}

fn is_no_break_before(lb: LineBreak) -> bool {
    matches!(
        lb,
        LineBreak::ClosePunctuation
            | LineBreak::CloseParenthesis
            | LineBreak::Nonstarter
            | LineBreak::Exclamation
            | LineBreak::InfixNumeric
            | LineBreak::Glue
            | LineBreak::WordJoiner
            | LineBreak::Space
    )
}

fn is_no_break_after(lb: LineBreak) -> bool {
    matches!(
        lb,
        LineBreak::OpenPunctuation | LineBreak::Glue | LineBreak::WordJoiner
    )
}

/// Wrap logical glyphs according to ASS `WrapStyle` (`0..=3`), matching libass
/// `wrap_lines_naive` + `wrap_lines_rebalance` semantics.
pub fn wrap_logical_lines(
    glyphs: &[LogicalGlyph],
    wrap_style: i32,
    max_width_px: f32,
) -> Vec<Vec<LogicalGlyph>> {
    if glyphs.is_empty() {
        return Vec::new();
    }
    if wrap_style == 2 || !max_width_px.is_finite() {
        return vec![glyphs.to_vec()];
    }

    let n = glyphs.len();
    // Cumulative pen positions in pixels, approximating libass glyph positions.
    let mut pos = Vec::with_capacity(n + 1);
    let mut acc: i64 = 0;
    for g in glyphs {
        pos.push(acc);
        acc = acc.saturating_add(g.adv_26_6 as i64);
    }
    pos.push(acc);
    let x = |i: usize| pos[i] as f64 / 64.0;

    // Each line start: (glyph index, linebreak kind: 1 soft, 2 hard/forced).
    let mut starts: Vec<(usize, u8)> = vec![(0, 0)];
    let mut s1 = 0usize;
    let mut last_breakable: Option<usize> = None;
    let max_w = max_width_px as f64;

    for (i, cur) in glyphs.iter().enumerate() {
        let s_offset = x(s1);
        let cur_end = x(i + 1);
        let len = cur_end - s_offset;
        let mut break_at: Option<usize> = None;
        let mut break_type = 0u8;
        if cur.ch == '\n' {
            break_type = 2;
            break_at = Some(i);
        } else if len >= max_w && cur.ch != ' ' && wrap_style != 2 {
            break_type = 1;
            break_at = last_breakable;
        }
        if cur.break_after || cur.ch == ' ' || cur.ch == '\t' {
            last_breakable = Some(i);
        }
        if let Some(ba) = break_at
            && ba + 1 < n
        {
            let lead = ba + 1;
            if starts.last().is_some_and(|(st, _)| *st == lead) {
                if let Some(last) = starts.last_mut() {
                    last.1 = break_type;
                }
            } else {
                starts.push((lead, break_type));
            }
            last_breakable = None;
            s1 = lead;
        }
    }

    // libass wrap_lines_rebalance (applies to styles 0 and 3 identically; style 1 disabled).
    if wrap_style != 1 && starts.len() > 1 {
        loop {
            let mut changed = false;
            let mut k = 1usize;
            while k < starts.len() {
                if starts[k].1 != 1 {
                    k += 1;
                    continue;
                }
                let s1i = starts[k - 1].0;
                let s2i = starts[k].0;
                let s3i = if k + 1 < starts.len() {
                    starts[k + 1].0
                } else {
                    n
                };
                if !(s1i < s2i && s2i < s3i) {
                    k += 1;
                    continue;
                }
                // rewind_trailing_spaces(s1, s2)
                let mut w = s2i - 1;
                while w > s1i && glyphs[w].is_ascii_space {
                    w -= 1;
                }
                let e1_old = w;
                let mut bw = w;
                while bw > s1i && !(glyphs[bw].break_after || glyphs[bw].is_ascii_space) {
                    bw -= 1;
                }
                let mut e1 = bw;
                while e1 > s1i && glyphs[e1].is_ascii_space {
                    e1 -= 1;
                }
                let mut w_new = bw;
                if glyphs[w_new].ch == ' ' {
                    w_new += 1;
                }
                if w_new == s1i || w_new >= s2i {
                    k += 1;
                    continue;
                }
                // rewind_trailing_spaces(s2, s3)
                let mut e2 = s3i - 1;
                while e2 > s2i && glyphs[e2].is_ascii_space {
                    e2 -= 1;
                }
                let line_len = |a: usize, b_inclusive: usize| -> f64 {
                    if b_inclusive < a || b_inclusive >= n {
                        0.0
                    } else {
                        (pos[b_inclusive + 1] - pos[a]) as f64 / 64.0
                    }
                };
                let l1 = line_len(s1i, e1_old);
                let l2 = line_len(s2i, e2);
                let l1_new = line_len(s1i, e1);
                let l2_new = line_len(w_new, e2);
                if (l1_new - l2_new).abs() < (l1 - l2).abs() {
                    starts[k].0 = w_new;
                    changed = true;
                }
                k += 1;
            }
            if !changed {
                break;
            }
        }
    }

    let mut out = Vec::with_capacity(starts.len());
    for li in 0..starts.len() {
        let a = starts[li].0;
        let b = if li + 1 < starts.len() {
            starts[li + 1].0
        } else {
            n
        };
        if a < b {
            out.push(glyphs[a..b].to_vec());
        } else {
            out.push(Vec::new());
        }
    }
    out
}

/// Width of a line in pixels excluding trailing ASCII spaces (`0x20`). Keeps `\h` (`\u{00A0}`).
pub fn trimmed_width_px(line: &[LogicalGlyph]) -> f32 {
    Fixed26_6(trimmed_slice_26_6(line)).to_f32()
}

pub fn trimmed_slice_26_6(line: &[LogicalGlyph]) -> i32 {
    let end = line
        .iter()
        .rposition(|g| !g.is_ascii_space)
        .map(|i| i + 1)
        .unwrap_or(0);
    line[..end].iter().fold(0i32, |acc, g| acc.saturating_add(g.adv_26_6))
}

/// Trim trailing ASCII space glyphs (`0x20`) from a visual line (keeps `\h`).
pub fn trim_trailing_ascii_spaces(line: &mut Vec<LogicalGlyph>) {
    while line.last().is_some_and(|g| g.is_ascii_space) {
        line.pop();
    }
}

/// Trim leading and trailing ASCII space glyphs (`0x20`), mirroring libass `trim_whitespace`.
pub fn trim_ascii_spaces(line: &mut Vec<LogicalGlyph>) {
    while line.first().is_some_and(|g| g.is_ascii_space) {
        line.remove(0);
    }
    while line.last().is_some_and(|g| g.is_ascii_space) {
        line.pop();
    }
}

/// UAX #9 Rule L2 visual reordering for one wrapped line using resolved embedding levels.
pub fn reorder_visual_line(line: &mut [LogicalGlyph]) {
    if line.len() <= 1 {
        return;
    }
    let max_level = line.iter().map(|g| g.bidi_level).max().unwrap_or(0);
    if max_level == 0 {
        return;
    }
    let min_odd = line
        .iter()
        .filter(|g| g.bidi_level % 2 == 1)
        .map(|g| g.bidi_level)
        .min()
        .unwrap_or(max_level + 1);
    if min_odd > max_level {
        return;
    }
    for level in (min_odd..=max_level).rev() {
        let mut i = 0;
        while i < line.len() {
            if line[i].bidi_level >= level {
                let start = i;
                while i < line.len() && line[i].bidi_level >= level {
                    i += 1;
                }
                line[start..i].reverse();
            } else {
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::FontId;

    fn mk_glyph(ch: char, adv_px: f32, level: u8) -> LogicalGlyph {
        LogicalGlyph {
            ch,
            is_ascii_space: ch == ' ',
            font_id: FontId(0),
            glyph_id: ch as u16,
            adv_26_6: Fixed26_6::from_f64(adv_px as f64).0,
            glyph_adv_26_6: Fixed26_6::from_f64(adv_px as f64).0,
            x_off_26_6: 0,
            y_off_px: 0.0,
            em_size_px: 20.0,
            asc_px: 16.0,
            desc_px: 4.0,
            scale_x: 1.0,
            scale_y: 1.0,
            faux_bold: false,
            faux_italic: false,
            style_idx: 0,
            para_idx: 0,
            source_idx: 0,
            bidi_level: level,
            break_after: false,
            karaoke_span_id: 0,
            karaoke_prog: 1.0,
            karaoke_is_sweep: false,
            karaoke_is_outline: false,
        }
    }

    #[test]
    fn trailing_space_trimmed_but_hard_space_preserved() {
        let line = vec![mk_glyph('A', 10.0, 0), mk_glyph(' ', 5.0, 0)];
        assert_eq!(trimmed_width_px(&line), 10.0);
        let hard = vec![mk_glyph('A', 10.0, 0), mk_glyph('\u{00A0}', 5.0, 0)];
        assert_eq!(trimmed_width_px(&hard), 15.0);
    }

    #[test]
    fn wrap_style_0_vs_3_libass_rebalance() {
        let mut gs: Vec<LogicalGlyph> = "aaa bbb ccc ddd"
            .chars()
            .map(|c| mk_glyph(c, 10.0, 0))
            .collect();
        annotate_break_opportunities(&mut gs);
        let w0 = wrap_logical_lines(&gs, 0, 105.0);
        let w3 = wrap_logical_lines(&gs, 3, 105.0);
        assert_eq!(w0.len(), 2);
        assert_eq!(w3.len(), 2);
        // Upstream libass rebalance ignores WrapStyle 0/3 differences (FIXME upstream).
        assert_eq!(trimmed_width_px(&w0[0]), trimmed_width_px(&w3[0]));
        assert_eq!(trimmed_width_px(&w0[1]), trimmed_width_px(&w3[1]));
    }

    #[test]
    fn cjk_break_opportunities() {
        let mut gs: Vec<LogicalGlyph> = "日本語テスト。".chars().map(|c| mk_glyph(c, 20.0, 0)).collect();
        annotate_break_opportunities(&mut gs);
        assert!(gs[0].break_after); // after 日
        assert!(!gs[5].break_after); // do not break before 。
    }

    #[test]
    fn bidi_visual_reorder_reverses_rtl_run() {
        let mut gs = vec![
            mk_glyph('A', 10.0, 0),
            mk_glyph(' ', 5.0, 0),
            mk_glyph('ب', 10.0, 1),
            mk_glyph('ت', 10.0, 1),
        ];
        reorder_visual_line(&mut gs);
        let s: String = gs.iter().map(|g| g.ch).collect();
        assert_eq!(s, "A تب");
    }
}
