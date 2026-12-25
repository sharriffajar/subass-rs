//! `\be` separable 3x3 binomial blur and `\blur` dynamic Gaussian / 3-pass sliding-window box blur.

/// Apply `\be` separable `[1, 2, 1] / 4` binomial filter `passes` times (clamped `0..=16`).
pub fn apply_be(buf: &mut [u8], w: usize, h: usize, passes: i32) {
    let n = passes.clamp(0, 16);
    if n == 0 || w == 0 || h == 0 || buf.len() != w * h {
        return;
    }
    let mut tmp = vec![0u8; w * h];
    for _ in 0..n {
        // Horizontal pass [1, 2, 1] / 4 (zero-padded).
        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                let l = if x > 0 { buf[row + x - 1] as u16 } else { 0 };
                let c = buf[row + x] as u16;
                let r = if x + 1 < w { buf[row + x + 1] as u16 } else { 0 };
                tmp[row + x] = ((l + c * 2 + r + 2) >> 2) as u8;
            }
        }
        // Vertical pass [1, 2, 1] / 4 (zero-padded).
        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                let u = if y > 0 { tmp[row - w + x] as u16 } else { 0 };
                let c = tmp[row + x] as u16;
                let d = if y + 1 < h { tmp[row + w + x] as u16 } else { 0 };
                buf[row + x] = ((u + c * 2 + d + 2) >> 2) as u8;
            }
        }
    }
}

/// Apply `\blur` to an 8-bit coverage mask (`sigma` clamped to `0.0..=32.0`).
///
/// Uses separable 1D Gaussian for `sigma <= 2.0`, and `O(1)`-per-pixel 3-pass sliding-window
/// box blur for `sigma > 2.0`.
pub fn apply_blur(buf: &mut [u8], w: usize, h: usize, sigma: f64) {
    if !sigma.is_finite() || sigma <= 0.0 || w == 0 || h == 0 || buf.len() != w * h {
        return;
    }
    let s = sigma.min(32.0);
    if s <= 2.0 {
        apply_gaussian_1d(buf, w, h, s);
    } else {
        let boxes = boxes_for_gauss(s);
        let mut tmp = vec![0f32; w * h];
        let mut cur = vec![0f32; w * h];
        let mut first_pass = true;
        for bw in boxes {
            let r = (bw - 1) / 2;
            if r == 0 {
                continue;
            }
            if first_pass {
                box_blur_h_from_u8(buf, &mut tmp, w, h, r);
                first_pass = false;
            } else {
                box_blur_h(&cur, &mut tmp, w, h, r);
            }
            box_blur_v(&tmp, &mut cur, w, h, r);
        }
        if first_pass {
            return;
        }
        for (dst, &src) in buf.iter_mut().zip(cur.iter()) {
            *dst = if src >= 254.5 {
                255
            } else if src <= 0.0 {
                0
            } else {
                (src + 0.5) as u8
            };
        }
    }
}

fn apply_gaussian_1d(buf: &mut [u8], w: usize, h: usize, sigma: f64) {
    let radius = (3.0 * sigma).ceil() as usize;
    if radius == 0 || w == 0 || h == 0 {
        return;
    }
    let mut kernel = Vec::with_capacity(radius * 2 + 1);
    let mut sum = 0.0f64;
    let inv_2s2 = 1.0 / (2.0 * sigma * sigma);
    for i in -(radius as isize)..=(radius as isize) {
        let x = i as f64;
        let v = (-x * x * inv_2s2).exp();
        kernel.push(v as f32);
        sum += v;
    }
    let inv = (1.0 / sum) as f32;
    for k in &mut kernel {
        *k *= inv;
    }

    let mut tmp = vec![0f32; w * h];
    // Horizontal pass: accumulate each kernel tap over contiguous rows (auto-vectorizable).
    for y in 0..h {
        let row = &buf[y * w..(y + 1) * w];
        let out = &mut tmp[y * w..(y + 1) * w];
        for (ki, &kv) in kernel.iter().enumerate() {
            let off = ki as isize - radius as isize;
            let start = (-off).max(0) as usize;
            let end = (w as isize - off).min(w as isize) as usize;
            if start < end {
                let src = &row[(start as isize + off) as usize..(end as isize + off) as usize];
                let dst = &mut out[start..end];
                for (d, &s) in dst.iter_mut().zip(src) {
                    *d += s as f32 * kv;
                }
            }
        }
    }

    // Vertical pass: accumulate each kernel tap over a contiguous output row.
    let mut acc = vec![0f32; w];
    for y in 0..h {
        acc.fill(0.0);
        for (ki, &kv) in kernel.iter().enumerate() {
            let sy = y as isize + ki as isize - radius as isize;
            if sy >= 0 && (sy as usize) < h {
                let src = &tmp[sy as usize * w..(sy as usize + 1) * w];
                for (a, &s) in acc.iter_mut().zip(src) {
                    *a += s * kv;
                }
            }
        }
        let out = &mut buf[y * w..(y + 1) * w];
        for (o, &a) in out.iter_mut().zip(&acc) {
            *o = if a >= 254.5 { 255 } else { (a + 0.5) as u8 };
        }
    }
}

fn boxes_for_gauss(sigma: f64) -> [usize; 3] {
    let w_ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let mut wl = w_ideal.floor() as usize;
    if wl.is_multiple_of(2) {
        wl = wl.saturating_sub(1);
    }
    wl = wl.max(1);
    let wu = wl + 2;
    let m_ideal =
        (12.0 * sigma * sigma - 3.0 * (wl * wl) as f64 - 12.0 * wl as f64 - 9.0)
            / (-4.0 * wl as f64 - 4.0);
    let m = m_ideal.round().clamp(0.0, 3.0) as usize;
    [
        if 0 < m { wl } else { wu },
        if 1 < m { wl } else { wu },
        if 2 < m { wl } else { wu },
    ]
}

fn box_blur_h_from_u8(src: &[u8], dst: &mut [f32], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 || r == 0 {
        for (d, &s) in dst.iter_mut().zip(src) {
            *d = s as f32;
        }
        return;
    }
    let inv = 1.0 / (2 * r + 1) as f32;
    let mut padded = vec![0.0f32; w + 2 * r];
    for y in 0..h {
        let row = y * w;
        let srow = &src[row..row + w];
        for (p, &s) in padded[r..r + w].iter_mut().zip(srow) {
            *p = s as f32;
        }
        let mut sum: f32 = padded[..=2 * r].iter().copied().sum();
        let out = &mut dst[row..row + w];
        for x in 0..w - 1 {
            out[x] = sum * inv;
            sum += padded[x + 2 * r + 1];
            sum -= padded[x];
        }
        out[w - 1] = sum * inv;
    }
}

fn box_blur_h(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 || r == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let inv = 1.0 / (2 * r + 1) as f32;
    // Zero-padded row: padded[x + r] == src[x]; window for x spans padded[x ..= x + 2r].
    let mut padded = vec![0.0f32; w + 2 * r];
    for y in 0..h {
        let row = y * w;
        padded[r..r + w].copy_from_slice(&src[row..row + w]);
        let mut sum: f32 = padded[..=2 * r].iter().copied().sum();
        let out = &mut dst[row..row + w];
        for x in 0..w - 1 {
            out[x] = sum * inv;
            sum += padded[x + 2 * r + 1];
            sum -= padded[x];
        }
        out[w - 1] = sum * inv;
    }
}

fn box_blur_v(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 || r == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let inv = 1.0 / (2 * r + 1) as f32;
    let mut sum = vec![0.0f32; w];
    let last_init_row = r.min(h - 1);
    for y in 0..=last_init_row {
        let src_row = &src[y * w..(y + 1) * w];
        for (s, &v) in sum.iter_mut().zip(src_row) {
            *s += v;
        }
    }
    for y in 0..h {
        let dst_row = &mut dst[y * w..(y + 1) * w];
        for (d, &s) in dst_row.iter_mut().zip(&sum) {
            *d = s * inv;
        }
        if y >= r {
            let old_row = &src[(y - r) * w..(y - r + 1) * w];
            for (s, &v) in sum.iter_mut().zip(old_row) {
                *s -= v;
            }
        }
        let add_y = y + r + 1;
        if add_y < h {
            let new_row = &src[add_y * w..(add_y + 1) * w];
            for (s, &v) in sum.iter_mut().zip(new_row) {
                *s += v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn be_and_blur_spread_energy_and_preserve_bounds() {
        let mut buf = vec![0u8; 32 * 32];
        buf[16 * 32 + 16] = 255;
        apply_be(&mut buf, 32, 32, 2);
        assert!(buf[16 * 32 + 16] > 0 && buf[16 * 32 + 16] < 255);
        assert!(buf[16 * 32 + 15] > 0);

        let mut g = vec![0u8; 48 * 48];
        g[24 * 48 + 24] = 255;
        apply_blur(&mut g, 48, 48, 1.5);
        assert!(g[24 * 48 + 23] > 0);

        let mut b = vec![0u8; 64 * 64];
        b[32 * 64 + 32] = 255;
        apply_blur(&mut b, 64, 64, 6.0);
        assert!(b[32 * 64 + 28] > 0);
        assert!(b[32 * 64 + 32] < 20);
    }
}
