//! `\be` separable 3x3 binomial blur and `\blur` dynamic Gaussian / 3-pass sliding-window box blur.

use std::cell::RefCell;

#[derive(Default)]
struct BlurScratch {
    f32_a: Vec<f32>,
    f32_b: Vec<f32>,
    padded: Vec<f32>,
    acc: Vec<f32>,
    pad_f32: Vec<f32>,
    u8_tmp: Vec<u8>,
    u16_a: Vec<u16>,
    u16_b: Vec<u16>,
    prefix_u32: Vec<u32>,
    sum_u32: Vec<u32>,
}

thread_local! {
    static BLUR_SCRATCH: RefCell<BlurScratch> = RefCell::new(BlurScratch::default());
}

fn ensure_len<T: Clone>(v: &mut Vec<T>, len: usize, fill: T) {
    if v.len() < len {
        v.resize(len, fill);
    }
}

/// Apply `\be` separable `[1, 2, 1] / 4` binomial filter `passes` times (clamped `0..=16`).
pub fn apply_be(buf: &mut [u8], w: usize, h: usize, passes: i32) {
    let n = passes.clamp(0, 16);
    if n == 0 || w == 0 || h == 0 || buf.len() != w * h {
        return;
    }
    BLUR_SCRATCH.with_borrow_mut(|ws| {
        ensure_len(&mut ws.u8_tmp, w * h, 0);
        apply_be_with_scratch(buf, w, h, n, &mut ws.u8_tmp);
    });
}

fn apply_be_with_scratch(buf: &mut [u8], w: usize, h: usize, n: i32, tmp: &mut [u8]) {
    for _ in 0..n {
        // Horizontal pass [1, 2, 1] / 4 (zero-padded).
        if w == 1 {
            for y in 0..h {
                let c = buf[y] as u16;
                tmp[y] = ((c * 2 + 2) >> 2) as u8;
            }
        } else {
            for y in 0..h {
                let row = y * w;
                let src = &buf[row..row + w];
                let dst = &mut tmp[row..row + w];
                dst[0] = ((src[0] as u16 * 2 + src[1] as u16 + 2) >> 2) as u8;
                for x in 1..w - 1 {
                    dst[x] = ((src[x - 1] as u16 + src[x] as u16 * 2 + src[x + 1] as u16 + 2) >> 2)
                        as u8;
                }
                dst[w - 1] = ((src[w - 2] as u16 + src[w - 1] as u16 * 2 + 2) >> 2) as u8;
            }
        }
        // Vertical pass [1, 2, 1] / 4 (zero-padded).
        if h == 1 {
            for (dst, &c) in buf.iter_mut().zip(&tmp[..w]) {
                *dst = (((c as u16) * 2 + 2) >> 2) as u8;
            }
        } else {
            let (first, rest) = tmp.split_at(w);
            let dst = &mut buf[..w];
            for i in 0..w {
                dst[i] = ((first[i] as u16 * 2 + rest[i] as u16 + 2) >> 2) as u8;
            }
            for y in 1..h - 1 {
                let prev = &tmp[(y - 1) * w..y * w];
                let cur = &tmp[y * w..(y + 1) * w];
                let next = &tmp[(y + 1) * w..(y + 2) * w];
                let dst = &mut buf[y * w..(y + 1) * w];
                for i in 0..w {
                    dst[i] = ((prev[i] as u16 + cur[i] as u16 * 2 + next[i] as u16 + 2) >> 2) as u8;
                }
            }
            let prev = &tmp[(h - 2) * w..(h - 1) * w];
            let last = &tmp[(h - 1) * w..h * w];
            let dst = &mut buf[(h - 1) * w..h * w];
            for i in 0..w {
                dst[i] = ((prev[i] as u16 + last[i] as u16 * 2 + 2) >> 2) as u8;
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
        BLUR_SCRATCH.with_borrow_mut(|ws| {
            let radius = (3.0 * s).ceil() as usize;
            if radius == 0 {
                return;
            }
            ensure_len(&mut ws.f32_a, w * h, 0.0);
            ensure_len(&mut ws.acc, w, 0.0);
            ensure_len(&mut ws.pad_f32, w + 2 * radius, 0.0);
            apply_gaussian_1d(buf, w, h, s, radius, ws);
        });
    } else {
        let boxes = boxes_for_gauss(s);
        BLUR_SCRATCH.with_borrow_mut(|ws| {
            if w.saturating_add(64) <= 65500 {
                apply_box_int(buf, w, h, boxes, ws);
            } else {
                apply_box_f32(buf, w, h, boxes, ws);
            }
        });
    }
}

fn build_gaussian_kernel(sigma: f64, radius: usize) -> [f32; 13] {
    let mut kernel = [0.0f32; 13];
    let mut sum = 0.0f64;
    let inv_2s2 = 1.0 / (2.0 * sigma * sigma);
    for i in -(radius as isize)..=(radius as isize) {
        let x = i as f64;
        let v = (-x * x * inv_2s2).exp();
        kernel[(i + radius as isize) as usize] = v as f32;
        sum += v;
    }
    let inv = (1.0 / sum) as f32;
    for k in kernel.iter_mut().take(radius * 2 + 1) {
        *k *= inv;
    }
    kernel
}

fn horiz_const<const R: usize>(row: &[u8], out: &mut [f32], pad: &mut [f32], kernel: &[f32; 13]) {
    let w = row.len();
    for (p, &s) in pad[R..R + w].iter_mut().zip(row) {
        *p = s as f32;
    }
    for (x, ox) in out.iter_mut().enumerate() {
        let base = x + R;
        let mut sum = kernel[R] * pad[base];
        for k in 1..=R {
            let wt = kernel[R + k];
            sum += wt * (pad[base - k] + pad[base + k]);
        }
        *ox = sum;
    }
}

fn horiz_dispatch(row: &[u8], out: &mut [f32], pad: &mut [f32], kernel: &[f32; 13], r: usize) {
    match r {
        1 => horiz_const::<1>(row, out, pad, kernel),
        2 => horiz_const::<2>(row, out, pad, kernel),
        3 => horiz_const::<3>(row, out, pad, kernel),
        4 => horiz_const::<4>(row, out, pad, kernel),
        5 => horiz_const::<5>(row, out, pad, kernel),
        6 => horiz_const::<6>(row, out, pad, kernel),
        _ => {
            let w = row.len();
            for (p, &s) in pad[r..r + w].iter_mut().zip(row) {
                *p = s as f32;
            }
            for (x, ox) in out.iter_mut().enumerate() {
                let mut sum = 0.0f32;
                for (k, &kv) in kernel[..=2 * r].iter().enumerate() {
                    sum += kv * pad[x + k];
                }
                *ox = sum;
            }
        }
    }
}

fn apply_gaussian_1d(
    buf: &mut [u8],
    w: usize,
    h: usize,
    sigma: f64,
    radius: usize,
    ws: &mut BlurScratch,
) {
    let kernel = build_gaussian_kernel(sigma, radius);
    let tmp = &mut ws.f32_a[..w * h];
    let acc = &mut ws.acc[..w];
    let pad = &mut ws.pad_f32[..w + 2 * radius];
    pad.fill(0.0);
    for y in 0..h {
        let row = &buf[y * w..(y + 1) * w];
        let out = &mut tmp[y * w..(y + 1) * w];
        horiz_dispatch(row, out, pad, &kernel, radius);
    }

    // Vertical pass with symmetric kernel taps over whole rows (auto-vectorizable).
    let center = kernel[radius];
    for y in 0..h {
        let center_row = &tmp[y * w..(y + 1) * w];
        for (a, &s) in acc.iter_mut().zip(center_row) {
            *a = s * center;
        }
        for k in 1..=radius {
            let wt = kernel[radius + k];
            if y >= k {
                let src = &tmp[(y - k) * w..(y - k + 1) * w];
                for (a, &s) in acc.iter_mut().zip(src) {
                    *a += s * wt;
                }
            }
            if y + k < h {
                let src = &tmp[(y + k) * w..(y + k + 1) * w];
                for (a, &s) in acc.iter_mut().zip(src) {
                    *a += s * wt;
                }
            }
        }
        let out = &mut buf[y * w..(y + 1) * w];
        for (o, &a) in out.iter_mut().zip(acc.iter()) {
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
    let m_ideal = (12.0 * sigma * sigma - 3.0 * (wl * wl) as f64 - 12.0 * wl as f64 - 9.0)
        / (-4.0 * wl as f64 - 4.0);
    let m = m_ideal.round().clamp(0.0, 3.0) as usize;
    [
        if 0 < m { wl } else { wu },
        if 1 < m { wl } else { wu },
        if 2 < m { wl } else { wu },
    ]
}

/// Integer fixed-point (Q8) 3-pass box blur. Prefix sums make each horizontal window O(1)
/// and avoid per-pixel float division; the vertical pass is vectorizable across columns.
fn apply_box_int(buf: &mut [u8], w: usize, h: usize, boxes: [usize; 3], ws: &mut BlurScratch) {
    let len = w * h;
    ensure_len(&mut ws.u16_a, len, 0);
    ensure_len(&mut ws.u16_b, len, 0);
    ensure_len(&mut ws.prefix_u32, w + 65, 0);
    ensure_len(&mut ws.sum_u32, w, 0);
    let mut first_pass = true;
    for bw in boxes {
        let r = (bw - 1) / 2;
        if r == 0 {
            continue;
        }
        let n = (2 * r + 1) as u32;
        let recip = (65536 + n / 2) / n;
        let prefix = &mut ws.prefix_u32[..w + 2 * r + 1];
        if first_pass {
            box_h_u8(buf, &mut ws.u16_a, w, h, r, n, recip, prefix);
            box_v_u16(
                &ws.u16_a[..len],
                &mut ws.u16_b[..len],
                w,
                h,
                r,
                recip,
                &mut ws.sum_u32[..w],
            );
            first_pass = false;
        } else {
            box_h_u16(
                &ws.u16_b[..len],
                &mut ws.u16_a[..len],
                w,
                h,
                r,
                n,
                recip,
                prefix,
            );
            box_v_u16(
                &ws.u16_a[..len],
                &mut ws.u16_b[..len],
                w,
                h,
                r,
                recip,
                &mut ws.sum_u32[..w],
            );
        }
    }
    if !first_pass {
        for (dst, &src) in buf.iter_mut().zip(&ws.u16_b[..len]) {
            *dst = ((src as u32 + 128) >> 8).min(255) as u8;
        }
    }
}

fn prefix_row_u8(row: &[u8], w: usize, r: usize, prefix: &mut [u32]) {
    prefix[..=r].fill(0);
    let mut s = 0u32;
    for (x, &v) in row.iter().enumerate() {
        s += v as u32;
        prefix[r + 1 + x] = s;
    }
    prefix[r + w + 1..w + 2 * r + 1].fill(s);
}

fn prefix_row_u16(row: &[u16], w: usize, r: usize, prefix: &mut [u32]) {
    prefix[..=r].fill(0);
    let mut s = 0u32;
    for (x, &v) in row.iter().enumerate() {
        s += v as u32;
        prefix[r + 1 + x] = s;
    }
    prefix[r + w + 1..w + 2 * r + 1].fill(s);
}

#[allow(clippy::too_many_arguments)]
fn box_h_u8(
    src: &[u8],
    dst: &mut [u16],
    w: usize,
    h: usize,
    r: usize,
    n: u32,
    recip: u32,
    prefix: &mut [u32],
) {
    let n = n as usize;
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let out = &mut dst[y * w..(y + 1) * w];
        if row.iter().all(|&v| v == 0) {
            out.fill(0);
            continue;
        }
        prefix_row_u8(row, w, r, prefix);
        for x in 0..w {
            let diff = prefix[x + n] - prefix[x];
            out[x] = ((diff * recip + 128) >> 8) as u16;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn box_h_u16(
    src: &[u16],
    dst: &mut [u16],
    w: usize,
    h: usize,
    r: usize,
    n: u32,
    recip: u32,
    prefix: &mut [u32],
) {
    let n = n as usize;
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let out = &mut dst[y * w..(y + 1) * w];
        if row.iter().all(|&v| v == 0) {
            out.fill(0);
            continue;
        }
        prefix_row_u16(row, w, r, prefix);
        for x in 0..w {
            let diff = prefix[x + n] - prefix[x];
            out[x] = ((diff * recip + 32768) >> 16) as u16;
        }
    }
}

fn box_v_u16(
    src: &[u16],
    dst: &mut [u16],
    w: usize,
    h: usize,
    r: usize,
    recip: u32,
    sum: &mut [u32],
) {
    sum.fill(0);
    for yy in 0..=r.min(h - 1) {
        let row = &src[yy * w..(yy + 1) * w];
        for (s, &v) in sum.iter_mut().zip(row) {
            *s += v as u32;
        }
    }
    for y in 0..h {
        let out = &mut dst[y * w..(y + 1) * w];
        for (d, &s) in out.iter_mut().zip(sum.iter()) {
            *d = ((s * recip + 32768) >> 16) as u16;
        }
        if y >= r {
            let row = &src[(y - r) * w..(y - r + 1) * w];
            for (s, &v) in sum.iter_mut().zip(row) {
                *s -= v as u32;
            }
        }
        let add = y + r + 1;
        if add < h {
            let row = &src[add * w..(add + 1) * w];
            for (s, &v) in sum.iter_mut().zip(row) {
                *s += v as u32;
            }
        }
    }
}

/// Float fallback for very wide masks where a Q8 horizontal prefix sum could overflow `u32`.
fn apply_box_f32(buf: &mut [u8], w: usize, h: usize, boxes: [usize; 3], ws: &mut BlurScratch) {
    let len = w * h;
    ensure_len(&mut ws.f32_a, len, 0.0);
    ensure_len(&mut ws.f32_b, len, 0.0);
    let mut first_pass = true;
    for bw in boxes {
        let r = (bw - 1) / 2;
        if r == 0 {
            continue;
        }
        ensure_len(&mut ws.padded, w + 2 * r, 0.0);
        if first_pass {
            box_blur_h_from_u8(
                buf,
                &mut ws.f32_a[..len],
                w,
                h,
                r,
                &mut ws.padded[..w + 2 * r],
            );
            first_pass = false;
        } else {
            box_blur_h(
                &ws.f32_b[..len],
                &mut ws.f32_a[..len],
                w,
                h,
                r,
                &mut ws.padded[..w + 2 * r],
            );
        }
        box_blur_v(&ws.f32_a[..len], &mut ws.f32_b[..len], w, h, r);
    }
    if !first_pass {
        for (dst, &src) in buf.iter_mut().zip(&ws.f32_b[..len]) {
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

fn box_blur_h_from_u8(
    src: &[u8],
    dst: &mut [f32],
    w: usize,
    h: usize,
    r: usize,
    padded: &mut [f32],
) {
    if w == 0 || h == 0 || r == 0 {
        for (d, &s) in dst.iter_mut().zip(src) {
            *d = s as f32;
        }
        return;
    }
    let inv = 1.0 / (2 * r + 1) as f32;
    padded.fill(0.0);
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

fn box_blur_h(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, padded: &mut [f32]) {
    if w == 0 || h == 0 || r == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let inv = 1.0 / (2 * r + 1) as f32;
    // Zero-padded row: padded[x + r] == src[x]; window for x spans padded[x ..= x + 2r].
    padded.fill(0.0);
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
