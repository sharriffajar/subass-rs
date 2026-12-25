//! Pure-Rust analytic coverage scanline rasterizer (`ftgrays`-style single-buffer prefix sum).
//!
//! Replaces `tiny-skia`'s 4x4 supersampled edge walker + raster pipeline interpreter for
//! 8-bit `FillRule::Winding` coverage masks with zero heap allocation per call via
//! thread-local scratch buffers.

use std::cell::RefCell;

use kurbo::{BezPath, PathEl};

#[derive(Default)]
struct ScanlineScratch {
    /// Width `w + 1` per row, height `h`. Stores signed coverage deltas.
    deltas: Vec<f32>,
    /// Per-row inclusive minimum touched x index (`u32::MAX` if row is untouched).
    row_min: Vec<u32>,
    /// Per-row exclusive maximum touched x index.
    row_max: Vec<u32>,
}

impl ScanlineScratch {
    fn prepare(&mut self, w: usize, h: usize) -> usize {
        let stride = w + 1;
        let total_deltas = stride.saturating_mul(h);
        if self.deltas.len() < total_deltas {
            self.deltas.resize(total_deltas, 0.0);
        }
        if self.row_min.len() < h {
            self.row_min.resize(h, u32::MAX);
        } else {
            self.row_min[..h].fill(u32::MAX);
        }
        if self.row_max.len() < h {
            self.row_max.resize(h, 0);
        }
        stride
    }

    fn resolve_and_clear(&mut self, stride: usize, w: usize, h: usize, dst: &mut [u8]) {
        let deltas = &mut self.deltas[..stride * h];
        let row_min = &mut self.row_min[..h];
        let row_max = &mut self.row_max[..h];

        for y in 0..h {
            let out_row = &mut dst[y * w..(y + 1) * w];
            let rmin = row_min[y];
            if rmin == u32::MAX {
                out_row.fill(0);
                continue;
            }
            let rmax = (row_max[y] as usize).min(w);
            let rmin = (rmin as usize).min(rmax);
            let d_row = &mut deltas[y * stride..(y + 1) * stride];

            if rmin > 0 {
                out_row[..rmin].fill(0);
            }
            let mut acc = 0.0f32;
            for (o, d) in out_row[rmin..rmax].iter_mut().zip(&mut d_row[rmin..rmax]) {
                let v = *d;
                *d = 0.0;
                acc += v;
                let cov = acc.abs().min(1.0);
                *o = (cov * 255.0 + 0.5) as u8;
            }
            if rmax < stride {
                d_row[rmax] = 0.0;
            }
            if rmax + 1 < stride {
                d_row[rmax + 1] = 0.0;
            }
            if rmax < w {
                let fill_val = (acc.abs().min(1.0) * 255.0 + 0.5) as u8;
                out_row[rmax..w].fill(fill_val);
            }
            row_min[y] = u32::MAX;
        }
    }
}

thread_local! {
    static SCANLINE_SCRATCH: RefCell<ScanlineScratch> = RefCell::new(ScanlineScratch::default());
}

fn fill_path_els_analytic(
    iter: impl IntoIterator<Item = PathEl>,
    tx_x: f32,
    tx_y: f32,
    w: usize,
    h: usize,
    tolerance: f64,
    dst: &mut [u8],
) {
    if w == 0 || h == 0 || dst.len() != w * h {
        return;
    }
    SCANLINE_SCRATCH.with_borrow_mut(|ws| {
        let stride = ws.prepare(w, h);
        let deltas = &mut ws.deltas[..stride * h];
        let row_min = &mut ws.row_min[..h];
        let row_max = &mut ws.row_max[..h];

        let mut start = (0.0f32, 0.0f32);
        let mut cur = (0.0f32, 0.0f32);
        let mut has_start = false;
        let tol = tolerance.max(0.05);

        kurbo::flatten(iter, tol, |el| match el {
            PathEl::MoveTo(p) => {
                if has_start {
                    add_segment(
                        deltas, row_min, row_max, stride, w, h, cur.0, cur.1, start.0, start.1,
                    );
                }
                let pt = (p.x as f32 + tx_x, p.y as f32 + tx_y);
                start = pt;
                cur = pt;
                has_start = true;
            }
            PathEl::LineTo(p) => {
                let pt = (p.x as f32 + tx_x, p.y as f32 + tx_y);
                if has_start {
                    add_segment(
                        deltas, row_min, row_max, stride, w, h, cur.0, cur.1, pt.0, pt.1,
                    );
                }
                cur = pt;
            }
            PathEl::ClosePath if has_start => {
                add_segment(
                    deltas, row_min, row_max, stride, w, h, cur.0, cur.1, start.0, start.1,
                );
                cur = start;
            }
            _ => {}
        });
        if has_start {
            add_segment(
                deltas, row_min, row_max, stride, w, h, cur.0, cur.1, start.0, start.1,
            );
        }

        ws.resolve_and_clear(stride, w, h, dst);
    });
}

/// Rasterize a `kurbo::BezPath` translated by `(tx_x, tx_y)` into an 8-bit row-major
/// `w x h` non-zero winding coverage buffer using exact analytic trapezoid areas.
pub fn fill_bezpath_analytic(
    path: &BezPath,
    tx_x: f32,
    tx_y: f32,
    w: usize,
    h: usize,
    tolerance: f64,
    dst: &mut [u8],
) {
    fill_path_els_analytic(path.iter(), tx_x, tx_y, w, h, tolerance, dst);
}

/// Rasterize a `tiny_skia::Path` (such as a stroked outline returned by
/// `stroke_path_anisotropic`) translated by `(tx_x, tx_y)` into an 8-bit row-major
/// `w x h` non-zero winding coverage buffer using exact analytic trapezoid areas.
pub fn fill_tiny_skia_analytic(
    path: &tiny_skia::Path,
    tx_x: f32,
    tx_y: f32,
    w: usize,
    h: usize,
    tolerance: f64,
    dst: &mut [u8],
) {
    let iter = path.segments().map(|seg| match seg {
        tiny_skia::PathSegment::MoveTo(p) => {
            PathEl::MoveTo(kurbo::Point::new(p.x as f64, p.y as f64))
        }
        tiny_skia::PathSegment::LineTo(p) => {
            PathEl::LineTo(kurbo::Point::new(p.x as f64, p.y as f64))
        }
        tiny_skia::PathSegment::QuadTo(p1, p2) => PathEl::QuadTo(
            kurbo::Point::new(p1.x as f64, p1.y as f64),
            kurbo::Point::new(p2.x as f64, p2.y as f64),
        ),
        tiny_skia::PathSegment::CubicTo(p1, p2, p3) => PathEl::CurveTo(
            kurbo::Point::new(p1.x as f64, p1.y as f64),
            kurbo::Point::new(p2.x as f64, p2.y as f64),
            kurbo::Point::new(p3.x as f64, p3.y as f64),
        ),
        tiny_skia::PathSegment::Close => PathEl::ClosePath,
    });
    fill_path_els_analytic(iter, tx_x, tx_y, w, h, tolerance, dst);
}

#[inline]
fn mark_dirty(row_min: &mut [u32], row_max: &mut [u32], iy: usize, x_lo: u32, x_hi: u32) {
    if row_min[iy] == u32::MAX {
        row_min[iy] = x_lo;
        row_max[iy] = x_hi;
    } else {
        if x_lo < row_min[iy] {
            row_min[iy] = x_lo;
        }
        if x_hi > row_max[iy] {
            row_max[iy] = x_hi;
        }
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn add_segment(
    deltas: &mut [f32],
    row_min: &mut [u32],
    row_max: &mut [u32],
    stride: usize,
    w: usize,
    h: usize,
    mut x0: f32,
    mut y0: f32,
    mut x1: f32,
    mut y1: f32,
) {
    if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
        return;
    }
    let dy_full = y1 - y0;
    if dy_full.abs() < 1e-6 {
        return;
    }

    let h_f = h as f32;
    let w_f = w as f32;
    let y_min = y0.min(y1);
    let y_max = y0.max(y1);
    if y_max <= 0.0 || y_min >= h_f {
        return;
    }

    let dx_per_y = (x1 - x0) / dy_full;

    if y0 < 0.0 {
        x0 += (0.0 - y0) * dx_per_y;
        y0 = 0.0;
    } else if y0 > h_f {
        x0 += (h_f - y0) * dx_per_y;
        y0 = h_f;
    }
    if y1 < 0.0 {
        x1 += (0.0 - y1) * dx_per_y;
        y1 = 0.0;
    } else if y1 > h_f {
        x1 += (h_f - y1) * dx_per_y;
        y1 = h_f;
    }

    let (sx0, sy0, sx1, sy1, dir) = if y0 <= y1 {
        (x0, y0, x1, y1, 1.0f32)
    } else {
        (x1, y1, x0, y0, -1.0f32)
    };
    let total_dy = sy1 - sy0;
    if total_dy <= 1e-6 {
        return;
    }

    let mut cur_y = sy0;
    let mut cur_x = sx0;
    let end_y = sy1;

    while cur_y < end_y {
        let iy = (cur_y.floor() as isize).clamp(0, h as isize - 1) as usize;
        let row_top = iy as f32;
        let row_bot = (iy + 1) as f32;
        let next_y = end_y.min(row_bot);
        let dy = next_y - cur_y;
        if dy <= 0.0 {
            break;
        }
        let next_x = if next_y == end_y {
            sx1
        } else {
            sx0 + (next_y - sy0) * dx_per_y
        };
        let signed_dy = dy * dir;
        let row_off = iy * stride;

        if cur_x <= 0.0 && next_x <= 0.0 {
            deltas[row_off] += signed_dy;
            mark_dirty(row_min, row_max, iy, 0, 1);
        } else if cur_x >= w_f && next_x >= w_f {
            // Strictly right of the canvas: zero contribution.
        } else {
            let (lo, hi) = add_row_subsegment(
                &mut deltas[row_off..row_off + stride],
                w,
                w_f,
                cur_x,
                cur_y - row_top,
                next_x,
                next_y - row_top,
                dir,
            );
            if lo < hi {
                mark_dirty(row_min, row_max, iy, lo as u32, hi as u32);
            }
        }

        cur_y = next_y;
        cur_x = next_x;
    }
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn add_row_subsegment(
    row: &mut [f32],
    w: usize,
    w_f: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    dir: f32,
) -> (usize, usize) {
    let dy_tot = y1 - y0;
    if dy_tot <= 0.0 {
        return (w, 0);
    }
    let dx = x1 - x0;
    if dx.abs() < 1e-6 {
        let signed_dy = dy_tot * dir;
        if x0 <= 0.0 {
            row[0] += signed_dy;
            return (0, 1);
        } else if x0 < w_f {
            let ix = x0.floor() as usize;
            let frac = x0 - ix as f32;
            row[ix] += signed_dy * (1.0 - frac);
            row[ix + 1] += signed_dy * frac;
            return (ix, (ix + 2).min(w + 1));
        }
        return (w, 0);
    }

    let (ax, ay, bx, by, sdir) = if x0 <= x1 {
        (x0, y0, x1, y1, dir)
    } else {
        (x1, y1, x0, y0, -dir)
    };
    let dy_per_x = (by - ay) / (bx - ax);

    let mut cx = ax;
    let mut cy = ay;
    let mut lo = usize::MAX;
    let mut hi = 0usize;

    if cx < 0.0 {
        let nx = bx.min(0.0);
        let ny = if nx == bx {
            by
        } else {
            ay + (0.0 - ax) * dy_per_x
        };
        row[0] += (ny - cy) * sdir;
        lo = 0;
        hi = 1;
        cx = nx;
        cy = ny;
    }
    let limit = bx.min(w_f);
    while cx < limit {
        let ix = cx.floor() as usize;
        if ix >= w {
            break;
        }
        let col_right = (ix + 1) as f32;
        let nx = limit.min(col_right);
        let ny = if nx == bx {
            by
        } else {
            ay + (nx - ax) * dy_per_x
        };
        let signed_dy = (ny - cy) * sdir;
        let mid_frac = (0.5 * (cx + nx) - ix as f32).clamp(0.0, 1.0);
        row[ix] += signed_dy * (1.0 - mid_frac);
        row[ix + 1] += signed_dy * mid_frac;
        if ix < lo {
            lo = ix;
        }
        let r_end = (ix + 2).min(w + 1);
        if r_end > hi {
            hi = r_end;
        }
        cx = nx;
        cy = ny;
    }
    if lo == usize::MAX { (w, 0) } else { (lo, hi) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Point;

    #[test]
    fn analytic_rect_matches_exact_coverage() {
        let mut path = BezPath::new();
        path.move_to(Point::new(4.0, 6.0));
        path.line_to(Point::new(20.0, 6.0));
        path.line_to(Point::new(20.0, 18.0));
        path.line_to(Point::new(4.0, 18.0));
        path.close_path();
        let mut out = vec![0u8; 32 * 24];
        fill_bezpath_analytic(&path, 0.0, 0.0, 32, 24, 0.15, &mut out);
        for y in 0..24 {
            for x in 0..32 {
                let expected = if (4..20).contains(&x) && (6..18).contains(&y) {
                    255
                } else {
                    0
                };
                assert_eq!(out[y * 32 + x], expected, "at ({x}, {y})");
            }
        }
    }

    #[test]
    fn analytic_fractional_rect_area() {
        let mut path = BezPath::new();
        path.move_to(Point::new(2.5, 2.0));
        path.line_to(Point::new(5.5, 2.0));
        path.line_to(Point::new(5.5, 5.0));
        path.line_to(Point::new(2.5, 5.0));
        path.close_path();
        let mut out = vec![0u8; 8 * 8];
        fill_bezpath_analytic(&path, 0.0, 0.0, 8, 8, 0.15, &mut out);
        assert_eq!(out[3 * 8 + 2], 128);
        assert_eq!(out[3 * 8 + 3], 255);
        assert_eq!(out[3 * 8 + 4], 255);
        assert_eq!(out[3 * 8 + 5], 128);
        assert_eq!(out[3 * 8 + 6], 0);
    }

    #[test]
    fn analytic_nonzero_hole() {
        let mut path = BezPath::new();
        path.move_to(Point::new(2.0, 2.0));
        path.line_to(Point::new(14.0, 2.0));
        path.line_to(Point::new(14.0, 14.0));
        path.line_to(Point::new(2.0, 14.0));
        path.close_path();
        path.move_to(Point::new(5.0, 5.0));
        path.line_to(Point::new(5.0, 11.0));
        path.line_to(Point::new(11.0, 11.0));
        path.line_to(Point::new(11.0, 5.0));
        path.close_path();
        let mut out = vec![0u8; 16 * 16];
        fill_bezpath_analytic(&path, 0.0, 0.0, 16, 16, 0.15, &mut out);
        assert_eq!(out[3 * 16 + 3], 255);
        assert_eq!(out[8 * 16 + 8], 0);
    }

    /// Property/invariant check: deterministic random closed polygons (including
    /// extreme out-of-bounds coords, NaN/Inf, winding reversal, and tiny 1x1 buffers)
    /// must never panic, never leak dirty scratch state across calls, and winding
    /// reversal must produce identical coverage masks.
    #[test]
    fn invariant_winding_symmetry_and_clean_scratch() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next_f64 = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as f64) / (u32::MAX as f64)
        };

        for case in 0..64 {
            let w = 1 + (case % 31);
            let h = 1 + ((case * 7) % 29);
            let n_pts = 3 + (case % 9);
            let pts: Vec<Point> = (0..n_pts)
                .map(|_| {
                    let x = next_f64() * (w as f64 + 20.0) - 10.0;
                    let y = next_f64() * (h as f64 + 20.0) - 10.0;
                    Point::new(x, y)
                })
                .collect();

            let mut fwd = BezPath::new();
            let mut rev = BezPath::new();
            fwd.move_to(pts[0]);
            for &p in &pts[1..] {
                fwd.line_to(p);
            }
            fwd.close_path();

            rev.move_to(pts[0]);
            for &p in pts[1..].iter().rev() {
                rev.line_to(p);
            }
            rev.close_path();

            let mut a = vec![123u8; w * h];
            let mut b = vec![231u8; w * h];
            fill_bezpath_analytic(&fwd, 0.0, 0.0, w, h, 0.15, &mut a);
            fill_bezpath_analytic(&rev, 0.0, 0.0, w, h, 0.15, &mut b);

            let max_d = a.iter().zip(&b).map(|(&x, &y)| x.abs_diff(y)).max().unwrap_or(0);
            assert!(
                max_d <= 1,
                "case {case} ({w}x{h}): winding symmetry violated, max_d={max_d}"
            );

            // Empty path after dirty polygon must overwrite every pixel to 0 (no scratch leak).
            let mut empty_out = vec![255u8; w * h];
            fill_bezpath_analytic(&BezPath::new(), 0.0, 0.0, w, h, 0.15, &mut empty_out);
            assert!(
                empty_out.iter().all(|&v| v == 0),
                "case {case}: scratch leak after polygon"
            );
        }

        // Non-finite coords must never panic or corrupt output.
        let mut bad = BezPath::new();
        bad.move_to(Point::new(f64::NAN, 0.0));
        bad.line_to(Point::new(f64::INFINITY, f64::NEG_INFINITY));
        bad.line_to(Point::new(10.0, 10.0));
        bad.close_path();
        let mut out = vec![99u8; 16 * 16];
        fill_bezpath_analytic(&bad, 0.0, 0.0, 16, 16, 0.15, &mut out);
        assert!(out.iter().all(|&v| v == 0));
    }
}
