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

/// Mark break opportunities on `glyphs` using spaces/tabs and ICU4X `LineBreak` classes.
pub fn annotate_break_opportunities(glyphs: &mut [LogicalGlyph]) {
    let lb_map = CodePointMapData::<LineBreak>::new();
    let len = glyphs.len();
    for i in 0..len {
        let ch = glyphs[i].ch;
        let next_ch = glyphs.get(i + 1).map(|g| g.ch);
        let mut can_break = matches!(ch, ' ' | '\t');
        if !can_break && let Some(nch) = next_ch {
            let lb = lb_map.get(ch);
            let nlb = lb_map.get(nch);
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

/// Wrap logical glyphs according to ASS `WrapStyle` (`0..=3`).
///
/// Trailing ASCII spaces (`0x20`) are ignored when checking line-width fit; `\h` (`\u{00A0}`) is kept.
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
    let greedy = greedy_wrap(glyphs, max_width_px);
    if greedy.len() <= 1 || wrap_style == 1 {
        return greedy;
    }

    // Smart balancing for WrapStyle 0 (upper wider) and WrapStyle 3 (lower wider).
    if greedy.len() == 2 {
        return balance_two_lines(glyphs, max_width_px, wrap_style == 0);
    }

    let n_lines = greedy.len();
    let total_w = trimmed_width_px(glyphs);
    let mut best = greedy;
    let mut best_score = balance_score(&best, wrap_style == 0);

    // Probe a narrow set of target widths to balance line lengths without exponential search.
    for step in 0..=16 {
        let frac = 0.65 + (step as f32) * 0.025;
        let target = (total_w / n_lines as f32 * frac).min(max_width_px).max(1.0);
        let cand = greedy_wrap(glyphs, target);
        if cand.len() == n_lines {
            let s = balance_score(&cand, wrap_style == 0);
            if s < best_score {
                best_score = s;
                best = cand;
            }
        }
    }
    best
}

fn greedy_wrap(glyphs: &[LogicalGlyph], max_width_px: f32) -> Vec<Vec<LogicalGlyph>> {
    let max_26_6 = Fixed26_6::from_f64(max_width_px as f64).0;
    let mut lines = Vec::new();
    let mut start = 0usize;

    while start < glyphs.len() {
        let mut width = 0i32;
        let mut last_break: Option<usize> = None;
        let mut idx = start;
        let mut broke = false;

        while idx < glyphs.len() {
            let adv = glyphs[idx].adv_26_6;
            let next_w = width.saturating_add(adv);
            // Trailing ASCII space does not trigger wrap overflow by itself.
            if next_w > max_26_6 && !glyphs[idx].is_ascii_space && idx > start {
                let end = last_break.map(|b| b + 1).unwrap_or(idx);
                lines.push(glyphs[start..end].to_vec());
                start = end;
                while start < glyphs.len() && glyphs[start].is_ascii_space && last_break.is_some() {
                    // Preserve leading spaces only when the break wasn't at a space.
                    if start > 0 && glyphs[start - 1].is_ascii_space {
                        break;
                    }
                    start += 1;
                }
                broke = true;
                break;
            }
            width = next_w;
            if glyphs[idx].break_after {
                last_break = Some(idx);
            }
            idx += 1;
        }
        if !broke {
            lines.push(glyphs[start..].to_vec());
            break;
        }
    }
    lines
}

fn balance_two_lines(
    glyphs: &[LogicalGlyph],
    max_width_px: f32,
    upper_wider: bool,
) -> Vec<Vec<LogicalGlyph>> {
    let max_26_6 = Fixed26_6::from_f64(max_width_px as f64).0;
    let mut best: Option<(f32, usize)> = None;
    for (i, g) in glyphs.iter().enumerate() {
        if !g.break_after || i + 1 >= glyphs.len() {
            continue;
        }
        let l1 = trimmed_slice_26_6(&glyphs[..=i]);
        let l2 = trimmed_slice_26_6(&glyphs[i + 1..]);
        if l1 > max_26_6 || l2 > max_26_6 {
            continue;
        }
        let w1 = l1 as f32 / 64.0;
        let w2 = l2 as f32 / 64.0;
        let diff = (w1 - w2).abs();
        let penalty = if (upper_wider && w1 < w2) || (!upper_wider && w2 < w1) {
            1000.0
        } else {
            0.0
        };
        let score = diff + penalty;
        if best.is_none_or(|(s, _)| score < s) {
            best = Some((score, i + 1));
        }
    }
    if let Some((_, split)) = best {
        vec![glyphs[..split].to_vec(), glyphs[split..].to_vec()]
    } else {
        greedy_wrap(glyphs, max_width_px)
    }
}

fn balance_score(lines: &[Vec<LogicalGlyph>], upper_wider: bool) -> f32 {
    let ws: Vec<f32> = lines.iter().map(|l| trimmed_width_px(l)).collect();
    let max_w = ws.iter().copied().fold(0.0f32, f32::max);
    let min_w = ws.iter().copied().fold(f32::MAX, f32::min);
    let mut penalty = 0.0f32;
    if ws.len() >= 2
        && ((upper_wider && ws[0] < *ws.last().unwrap())
            || (!upper_wider && *ws.last().unwrap() < ws[0]))
    {
        penalty = 1000.0;
    }
    (max_w - min_w) + penalty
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
    fn wrap_style_0_vs_3_balance() {
        let mut gs: Vec<LogicalGlyph> = "aaa bbb ccc ddd"
            .chars()
            .map(|c| mk_glyph(c, 10.0, 0))
            .collect();
        annotate_break_opportunities(&mut gs);
        let w0 = wrap_logical_lines(&gs, 0, 105.0);
        let w3 = wrap_logical_lines(&gs, 3, 105.0);
        assert_eq!(w0.len(), 2);
        assert_eq!(w3.len(), 2);
        assert!(trimmed_width_px(&w0[0]) >= trimmed_width_px(&w0[1]));
        assert!(trimmed_width_px(&w3[1]) >= trimmed_width_px(&w3[0]));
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
