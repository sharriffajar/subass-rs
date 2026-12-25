//! Alpha-over compositing onto `#808080`, `SSIM_RGB` on padded union bbox,
//! `bbox_delta_px`, and side-by-side diff PNG writer.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

pub struct RgbaLayer {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub stride: usize,
    pub alpha: Vec<u8>,
    pub color: u32, // 0xRRGGBBAA inverted alpha (0x00 opaque, 0xFF transparent)
}

/// Composite layers onto transparent canvas (`w * h * 4` RGBA straight bytes).
pub fn composite_layers(w: u32, h: u32, layers: &[RgbaLayer]) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    for layer in layers {
        let sr = ((layer.color >> 24) & 0xFF) as f32;
        let sg = ((layer.color >> 16) & 0xFF) as f32;
        let sb = ((layer.color >> 8) & 0xFF) as f32;
        let sa_base = (255 - (layer.color & 0xFF)) as f32 / 255.0;
        if sa_base <= 0.0 {
            continue;
        }
        for row in 0..layer.h {
            let dy = layer.y + row as i32;
            if dy < 0 || dy >= h as i32 {
                continue;
            }
            for col in 0..layer.w {
                let dx = layer.x + col as i32;
                if dx < 0 || dx >= w as i32 {
                    continue;
                }
                let mask = layer.alpha[row as usize * layer.stride + col as usize] as f32 / 255.0;
                let sa = mask * sa_base;
                if sa <= 0.0 {
                    continue;
                }
                let idx = (dy as u32 * w + dx as u32) as usize * 4;
                let da = out[idx + 3] as f32 / 255.0;
                let out_a = sa + da * (1.0 - sa);
                if out_a > 0.0 {
                    for (c, sc) in [sr, sg, sb].into_iter().enumerate() {
                        let dc = out[idx + c] as f32;
                        out[idx + c] =
                            ((sc * sa + dc * da * (1.0 - sa)) / out_a).round().clamp(0.0, 255.0) as u8;
                    }
                    out[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    out
}

/// Flatten straight RGBA onto opaque `#808080` RGB canvas (`w * h * 3`).
pub fn flatten_over_gray(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut rgb = vec![0x80u8; (w * h * 3) as usize];
    for i in 0..(w * h) as usize {
        let a = rgba[i * 4 + 3] as f32 / 255.0;
        for c in 0..3 {
            let fg = rgba[i * 4 + c] as f32;
            rgb[i * 3 + c] = (fg * a + 128.0 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
        }
    }
    rgb
}

pub fn alpha_bbox(w: u32, h: u32, rgba: &[u8], threshold: u8) -> Option<(i32, i32, i32, i32)> {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for y in 0..h {
        for x in 0..w {
            let a = rgba[(y * w + x) as usize * 4 + 3];
            if a > threshold {
                min_x = min_x.min(x as i32);
                min_y = min_y.min(y as i32);
                max_x = max_x.max(x as i32);
                max_y = max_y.max(y as i32);
            }
        }
    }
    if min_x <= max_x {
        Some((min_x, min_y, max_x, max_y))
    } else {
        None
    }
}

pub fn bbox_delta_px(
    a: Option<(i32, i32, i32, i32)>,
    b: Option<(i32, i32, i32, i32)>,
) -> Option<i32> {
    match (a, b) {
        (None, None) => Some(0),
        (Some(x), Some(y)) => Some(
            (x.0 - y.0)
                .abs()
                .max((x.1 - y.1).abs())
                .max((x.2 - y.2).abs())
                .max((x.3 - y.3).abs()),
        ),
        _ => None,
    }
}

/// Uniform 8x8 windowed `SSIM_RGB` over the padded (+8 px) union bounding box.
pub fn ssim_rgb_union_bbox(
    w: u32,
    h: u32,
    ref_rgba: &[u8],
    rust_rgba: &[u8],
) -> f64 {
    let br = alpha_bbox(w, h, ref_rgba, 0);
    let bs = alpha_bbox(w, h, rust_rgba, 0);
    let (x0, y0, x1, y1) = match (br, bs) {
        (None, None) => return 1.0,
        (Some(_), None) | (None, Some(_)) => return 0.0,
        (Some(a), Some(b)) => (
            (a.0.min(b.0) - 8).max(0) as u32,
            (a.1.min(b.1) - 8).max(0) as u32,
            (a.2.max(b.2) + 8).min(w as i32 - 1) as u32,
            (a.3.max(b.3) + 8).min(h as i32 - 1) as u32,
        ),
    };
    let bw = x1 - x0 + 1;
    let bh = y1 - y0 + 1;
    let ref_rgb = flatten_over_gray(w, h, ref_rgba);
    let rust_rgb = flatten_over_gray(w, h, rust_rgba);
    if bw < 8 || bh < 8 {
        return mse_to_ssim_fallback(w, x0, y0, x1, y1, &ref_rgb, &rust_rgb);
    }

    const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
    const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);

    let mut total = 0.0f64;
    let mut count = 0u64;
    for ch in 0..3usize {
        for wy in (y0..=y1 - 7).step_by(4) {
            for wx in (x0..=x1 - 7).step_by(4) {
                let mut sum_x = 0.0f64;
                let mut sum_y = 0.0f64;
                let mut sum_xx = 0.0f64;
                let mut sum_yy = 0.0f64;
                let mut sum_xy = 0.0f64;
                for dy in 0..8 {
                    for dx in 0..8 {
                        let i = ((wy + dy) * w + (wx + dx)) as usize * 3 + ch;
                        let vx = ref_rgb[i] as f64;
                        let vy = rust_rgb[i] as f64;
                        sum_x += vx;
                        sum_y += vy;
                        sum_xx += vx * vx;
                        sum_yy += vy * vy;
                        sum_xy += vx * vy;
                    }
                }
                let n = 64.0;
                let mx = sum_x / n;
                let my = sum_y / n;
                let var_x = (sum_xx / n - mx * mx).max(0.0);
                let var_y = (sum_yy / n - my * my).max(0.0);
                let cov = sum_xy / n - mx * my;
                let num = (2.0 * mx * my + C1) * (2.0 * cov + C2);
                let den = (mx * mx + my * my + C1) * (var_x + var_y + C2);
                total += num / den;
                count += 1;
            }
        }
    }
    if count == 0 {
        1.0
    } else {
        total / count as f64
    }
}

fn mse_to_ssim_fallback(
    w: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    a: &[u8],
    b: &[u8],
) -> f64 {
    let mut sum = 0.0f64;
    let mut n = 0u64;
    for y in y0..=y1 {
        for x in x0..=x1 {
            for ch in 0..3 {
                let i = (y * w + x) as usize * 3 + ch;
                let d = a[i] as f64 - b[i] as f64;
                sum += d * d;
                n += 1;
            }
        }
    }
    if n == 0 {
        1.0
    } else {
        let mse = sum / n as f64;
        1.0 / (1.0 + mse / (255.0 * 255.0))
    }
}

/// Write a side-by-side PNG (`ref | rust | diff*4`) over `#808080`.
pub fn write_side_by_side_png(
    path: &Path,
    w: u32,
    h: u32,
    ref_rgba: &[u8],
    rust_rgba: &[u8],
) -> std::io::Result<()> {
    let ref_rgb = flatten_over_gray(w, h, ref_rgba);
    let rust_rgb = flatten_over_gray(w, h, rust_rgba);
    let out_w = w * 3;
    let mut canvas = vec![0u8; (out_w * h * 3) as usize];
    for y in 0..h {
        for x in 0..w {
            let src = (y * w + x) as usize * 3;
            let dst_ref = (y * out_w + x) as usize * 3;
            let dst_rust = (y * out_w + w + x) as usize * 3;
            let dst_diff = (y * out_w + 2 * w + x) as usize * 3;
            for c in 0..3 {
                canvas[dst_ref + c] = ref_rgb[src + c];
                canvas[dst_rust + c] = rust_rgb[src + c];
                let d = (ref_rgb[src + c] as i16 - rust_rgb[src + c] as i16).unsigned_abs();
                canvas[dst_diff + c] = (d * 4).min(255) as u8;
            }
        }
    }
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let mut enc = png::Encoder::new(writer, out_w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut pw = enc.write_header()?;
    pw.write_image_data(&canvas)?;
    Ok(())
}
