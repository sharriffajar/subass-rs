//! Time-based animation helpers: `\t`, `\move`, `\fad`, `\fade`, and karaoke progress.

use crate::parser::KaraokeKind;

/// Evaluate `\t` interpolation factor in `[0.0, 1.0]`.
pub fn transform_progress(
    rel_ms: i64,
    duration_ms: i64,
    t1_opt: Option<i64>,
    t2_opt: Option<i64>,
    accel_opt: Option<f64>,
) -> f64 {
    let (t1, t2) = match (t1_opt, t2_opt) {
        (None, None) | (Some(0), Some(0)) => (0, duration_ms.max(0)),
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, duration_ms.max(0)),
        (None, Some(b)) => (0, b),
    };
    if t2 <= t1 {
        return if rel_ms >= t1 { 1.0 } else { 0.0 };
    }
    let accel = accel_opt
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0);
    let u = ((rel_ms - t1) as f64 / (t2 - t1) as f64).clamp(0.0, 1.0);
    u.powf(accel)
}

#[inline]
pub fn lerp_f64(a: f64, b: f64, p: f64) -> f64 {
    a + (b - a) * p
}

/// Linearly interpolate the `0x00BBGGRR` channels of two ASS colors, keeping `dst`'s alpha byte.
pub fn lerp_ass_bgr(from_aabbggrr: u32, to_bgr: u32, p: f64) -> u32 {
    let alpha = from_aabbggrr & 0xFF00_0000;
    let lerp_ch = |shift: u32| -> u32 {
        let c0 = ((from_aabbggrr >> shift) & 0xFF) as f64;
        let c1 = ((to_bgr >> shift) & 0xFF) as f64;
        ((c0 + (c1 - c0) * p).round().clamp(0.0, 255.0) as u32) << shift
    };
    alpha | lerp_ch(16) | lerp_ch(8) | lerp_ch(0)
}

/// Linearly interpolate one inverted ASS alpha byte (`0x00` opaque .. `0xFF` transparent).
pub fn lerp_alpha_byte(from: u8, to: u8, p: f64) -> u8 {
    let a0 = from as f64;
    let a1 = to as f64;
    (a0 + (a1 - a0) * p).round().clamp(0.0, 255.0) as u8
}

/// Evaluate `\move(x1, y1, x2, y2, [t1, t2])`.
#[allow(clippy::too_many_arguments)]
pub fn eval_move(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    t1: Option<i64>,
    t2: Option<i64>,
    rel_ms: i64,
    duration_ms: i64,
) -> (f64, f64) {
    let p = transform_progress(rel_ms, duration_ms, t1, t2, None);
    (lerp_f64(x1, x2, p), lerp_f64(y1, y2, p))
}

/// Evaluate `\fad(in_ms, out_ms)` or `\fade(a1, a2, a3, t1, t2, t3, t4)` as opacity in `[0.0, 1.0]`.
pub fn eval_fade_opacity(
    simple: Option<(i64, i64)>,
    complex: Option<(u8, u8, u8, i64, i64, i64, i64)>,
    rel_ms: i64,
    duration_ms: i64,
) -> f64 {
    if let Some((a1, a2, a3, t1, t2, t3, t4)) = complex {
        let inv = |a: u8| (255u32.saturating_sub(a as u32)) as f64 / 255.0;
        let o1 = inv(a1);
        let o2 = inv(a2);
        let o3 = inv(a3);
        if rel_ms < t1 {
            return o1;
        }
        if rel_ms < t2 {
            let denom = (t2 - t1).max(1) as f64;
            return lerp_f64(o1, o2, ((rel_ms - t1) as f64 / denom).clamp(0.0, 1.0));
        }
        if rel_ms < t3 {
            return o2;
        }
        if rel_ms < t4 {
            let denom = (t4 - t3).max(1) as f64;
            return lerp_f64(o2, o3, ((rel_ms - t3) as f64 / denom).clamp(0.0, 1.0));
        }
        return o3;
    }

    if let Some((mut tin, mut tout)) = simple {
        let dur = duration_ms.max(0);
        tin = tin.max(0);
        tout = tout.max(0);
        if tin.saturating_add(tout) > dur && dur > 0 {
            let scale = dur as f64 / (tin + tout) as f64;
            tin = (tin as f64 * scale).round() as i64;
            tout = dur - tin;
        }
        if tin > 0 && rel_ms < tin {
            return (rel_ms as f64 / tin as f64).clamp(0.0, 1.0);
        }
        if tout > 0 && rel_ms > dur - tout {
            return ((dur - rel_ms) as f64 / tout as f64).clamp(0.0, 1.0);
        }
    }
    1.0
}

/// Evaluate karaoke highlight progress in `[0.0, 1.0]` for one syllable span.
pub fn eval_karaoke_progress(
    kind: KaraokeKind,
    start_ms: i64,
    dur_ms: i64,
    rel_ms: i64,
) -> f32 {
    if rel_ms < start_ms {
        return 0.0;
    }
    if dur_ms <= 0 || rel_ms >= start_ms.saturating_add(dur_ms) {
        return 1.0;
    }
    match kind {
        KaraokeKind::Hard | KaraokeKind::Outline => 1.0,
        KaraokeKind::Sweep => ((rel_ms - start_ms) as f32 / dur_ms as f32).clamp(0.0, 1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_and_transform_progress_semantics() {
        assert!((eval_fade_opacity(Some((500, 500)), None, 250, 2000) - 0.5).abs() < 1e-6);
        assert!((eval_fade_opacity(Some((500, 500)), None, 1750, 2000) - 0.5).abs() < 1e-6);
        assert!((eval_fade_opacity(Some((1000, 1000)), None, 500, 1000) - 1.0).abs() < 1e-6);
        assert!(
            (eval_fade_opacity(Some((0, 0)), Some((255, 0, 128, 0, 100, 200, 300)), 50, 500) - 0.5)
                .abs()
                < 1e-2
        );
        assert!((transform_progress(500, 1000, None, None, Some(2.0)) - 0.25).abs() < 1e-6);
        assert!((transform_progress(500, 1000, Some(0), Some(0), Some(-3.0)) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn karaoke_hard_and_sweep() {
        assert_eq!(eval_karaoke_progress(KaraokeKind::Hard, 100, 400, 99), 0.0);
        assert_eq!(eval_karaoke_progress(KaraokeKind::Hard, 100, 400, 100), 1.0);
        assert!((eval_karaoke_progress(KaraokeKind::Sweep, 100, 400, 300) - 0.5).abs() < 1e-6);
    }
}
