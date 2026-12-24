//! Rectangular and vector `\clip` / `\iclip` masking.

use tiny_skia::{FillRule, Mask, Transform};

use super::drawing::parse_drawing_commands;
use super::kurbo_to_tiny_skia;

/// Pre-scaled clip mask descriptor for an event in frame coordinates.
#[derive(Debug, Clone)]
pub enum EventClip {
    Rect {
        inverse: bool,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    },
    Vector {
        inverse: bool,
        scale: i32,
        commands: String,
        scale_x: f64,
        scale_y: f64,
    },
}

/// Apply an `EventClip` to an 8-bit coverage buffer covering `[lx, lx+w) × [ly, ly+h)`.
pub fn apply_clip(clip: &EventClip, lx: i32, ly: i32, w: u32, h: u32, alpha: &mut [u8]) {
    let wu = w as usize;
    let hu = h as usize;
    if wu == 0 || hu == 0 || alpha.len() != wu * hu {
        return;
    }

    match clip {
        EventClip::Rect {
            inverse,
            x1,
            y1,
            x2,
            y2,
        } => {
            let (left, right) = if x1 <= x2 { (*x1, *x2) } else { (*x2, *x1) };
            let (top, bottom) = if y1 <= y2 { (*y1, *y2) } else { (*y2, *y1) };
            for row in 0..hu {
                let py = (ly + row as i32) as f64;
                let cy = ((bottom - py).min(1.0) - (top - py).max(0.0)).clamp(0.0, 1.0);
                for col in 0..wu {
                    let px = (lx + col as i32) as f64;
                    let cx = ((right - px).min(1.0) - (left - px).max(0.0)).clamp(0.0, 1.0);
                    let inside = cx * cy;
                    let factor = if *inverse { 1.0 - inside } else { inside };
                    let idx = row * wu + col;
                    alpha[idx] = (alpha[idx] as f64 * factor).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        EventClip::Vector {
            inverse,
            scale,
            commands,
            scale_x,
            scale_y,
        } => {
            let shift = ((*scale).clamp(1, 16) - 1) as u32;
            let div = (1u32 << shift) as f64;
            let bez = parse_drawing_commands(commands, *scale_x / div, *scale_y / div, 0.0, 0.0);
            if bez.elements().is_empty() {
                if !*inverse {
                    alpha.fill(0);
                }
                return;
            }
            let Some(path) = kurbo_to_tiny_skia(&bez) else {
                return;
            };
            let Some(mut mask) = Mask::new(w, h) else {
                return;
            };
            let tx = Transform::from_translate(-(lx as f32), -(ly as f32));
            mask.fill_path(&path, FillRule::Winding, true, tx);
            let mdata = mask.data();
            for (dst, &m) in alpha.iter_mut().zip(mdata.iter()) {
                let keep = if *inverse { 255 - m } else { m };
                *dst = (((*dst as u16 * keep as u16) + 127) / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_clip_and_iclip_invert() {
        let mut a = vec![255u8; 10 * 10];
        let clip = EventClip::Rect {
            inverse: false,
            x1: 8.0,
            y1: 8.0,
            x2: 2.0,
            y2: 2.0,
        };
        apply_clip(&clip, 0, 0, 10, 10, &mut a);
        assert_eq!(a[0], 0);
        assert_eq!(a[5 * 10 + 5], 255);

        let mut b = vec![255u8; 10 * 10];
        let iclip = EventClip::Rect {
            inverse: true,
            x1: 2.0,
            y1: 2.0,
            x2: 8.0,
            y2: 8.0,
        };
        apply_clip(&iclip, 0, 0, 10, 10, &mut b);
        assert_eq!(b[0], 255);
        assert_eq!(b[5 * 10 + 5], 0);
    }
}
