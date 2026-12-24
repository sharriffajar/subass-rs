//! ASS `\p1` vector drawing parser and cubic B-spline converter.

use kurbo::{BezPath, Point};

/// Maximum commands permitted in one `\p1` or vector `\clip` block.
pub const MAX_DRAW_COMMANDS: usize = 16_384;

/// Parse ASS vector drawing commands (`m, n, l, b, s, p, c`) into a `BezPath`.
///
/// If the command count exceeds `MAX_DRAW_COMMANDS`, logs a warning and returns an empty path.
/// Coordinates are multiplied by `(sx, sy)` and offset by `(ox, oy)`.
pub fn parse_drawing_commands(commands: &str, sx: f64, sy: f64, ox: f64, oy: f64) -> BezPath {
    let mut path = BezPath::new();
    let mut tokens = tokenize(commands);
    let mut cmd_count = 0usize;
    let mut idx = 0usize;
    let mut cur_cmd: Option<u8> = None;
    let mut cur = Point::ZERO;
    let mut contour_open = false;
    let mut spline_pts: Vec<Point> = Vec::new();
    let mut spline_closed = false;

    let pt = |x: f64, y: f64| Point::new(ox + x * sx, oy + y * sy);

    let flush_spline = |pts: &mut Vec<Point>, path: &mut BezPath, close: bool| {
        if pts.len() >= 4 {
            let mut work = pts.clone();
            if close {
                // Close cubic B-spline smoothly by wrapping the first 3 control points.
                let c0 = pts[0];
                let c1 = pts[1];
                let c2 = pts[2];
                work.push(c0);
                work.push(c1);
                work.push(c2);
            }
            for win in work.windows(4) {
                let (p0, p1, p2, p3) = (win[0], win[1], win[2], win[3]);
                let b0 = Point::new(
                    (p0.x + 4.0 * p1.x + p2.x) / 6.0,
                    (p0.y + 4.0 * p1.y + p2.y) / 6.0,
                );
                let b1 = Point::new((2.0 * p1.x + p2.x) / 3.0, (2.0 * p1.y + p2.y) / 3.0);
                let b2 = Point::new((p1.x + 2.0 * p2.x) / 3.0, (p1.y + 2.0 * p2.y) / 3.0);
                let b3 = Point::new(
                    (p1.x + 4.0 * p2.x + p3.x) / 6.0,
                    (p1.y + 4.0 * p2.y + p3.y) / 6.0,
                );
                if win.as_ptr() == work.as_ptr() {
                    path.line_to(b0);
                }
                path.curve_to(b1, b2, b3);
            }
        }
        pts.clear();
    };

    while idx < tokens.len() {
        let tok = tokens[idx];
        if tok.len() == 1 {
            let b = tok.as_bytes()[0].to_ascii_lowercase();
            if matches!(b, b'm' | b'n' | b'l' | b'b' | b's' | b'p' | b'c') {
                cmd_count += 1;
                if cmd_count > MAX_DRAW_COMMANDS {
                    tracing::warn!(
                        limit = MAX_DRAW_COMMANDS,
                        "drawing command limit exceeded; culling block"
                    );
                    return BezPath::new();
                }
                idx += 1;
                if b == b'c' {
                    if !spline_pts.is_empty() {
                        flush_spline(&mut spline_pts, &mut path, true);
                        spline_closed = true;
                    }
                    if contour_open {
                        path.close_path();
                        contour_open = false;
                    }
                    cur_cmd = None;
                    continue;
                }
                if matches!(b, b'm' | b'n' | b'l' | b'b') && !spline_pts.is_empty() {
                    flush_spline(&mut spline_pts, &mut path, spline_closed);
                    spline_closed = false;
                }
                cur_cmd = Some(b);
                continue;
            }
        }

        let Some(cmd) = cur_cmd else {
            idx += 1;
            continue;
        };

        let read_pair = |tokens: &[&str], i: &mut usize| -> Option<Point> {
            if *i + 1 >= tokens.len() {
                return None;
            }
            let x = tokens[*i].parse::<f64>().ok().filter(|v| v.is_finite())?;
            let y = tokens[*i + 1].parse::<f64>().ok().filter(|v| v.is_finite())?;
            *i += 2;
            Some(pt(x, y))
        };

        match cmd {
            b'm' => {
                if let Some(p) = read_pair(&tokens, &mut idx) {
                    if contour_open {
                        path.close_path();
                    }
                    path.move_to(p);
                    cur = p;
                    contour_open = true;
                    spline_closed = false;
                    cur_cmd = Some(b'l');
                } else {
                    idx += 1;
                }
            }
            b'n' => {
                if let Some(p) = read_pair(&tokens, &mut idx) {
                    path.move_to(p);
                    cur = p;
                    contour_open = true;
                    spline_closed = false;
                    cur_cmd = Some(b'l');
                } else {
                    idx += 1;
                }
            }
            b'l' => {
                if let Some(p) = read_pair(&tokens, &mut idx) {
                    if !contour_open {
                        path.move_to(cur);
                        contour_open = true;
                    }
                    path.line_to(p);
                    cur = p;
                } else {
                    idx += 1;
                }
            }
            b'b' => {
                let Some(p1) = read_pair(&tokens, &mut idx) else {
                    idx += 1;
                    continue;
                };
                let Some(p2) = read_pair(&tokens, &mut idx) else {
                    continue;
                };
                let Some(p3) = read_pair(&tokens, &mut idx) else {
                    continue;
                };
                if !contour_open {
                    path.move_to(cur);
                    contour_open = true;
                }
                path.curve_to(p1, p2, p3);
                cur = p3;
            }
            b's' => {
                if spline_pts.is_empty() {
                    if !contour_open {
                        path.move_to(cur);
                        contour_open = true;
                    }
                    spline_pts.push(cur);
                }
                if let Some(p) = read_pair(&tokens, &mut idx) {
                    spline_pts.push(p);
                    cur = p;
                    cur_cmd = Some(b'p');
                } else {
                    idx += 1;
                }
            }
            b'p' => {
                if let Some(p) = read_pair(&tokens, &mut idx) {
                    if spline_pts.is_empty() {
                        spline_pts.push(cur);
                    }
                    spline_pts.push(p);
                    cur = p;
                } else {
                    idx += 1;
                }
            }
            _ => idx += 1,
        }
    }

    if !spline_pts.is_empty() {
        flush_spline(&mut spline_pts, &mut path, spline_closed);
    }
    if contour_open {
        path.close_path();
    }
    // Avoid unused mut warning when tokens are drained cleanly.
    tokens.clear();
    path
}

fn tokenize(s: &str) -> Vec<&str> {
    s.split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_square_and_implicit_close() {
        let p = parse_drawing_commands("m 0 0 l 100 0 100 100 0 100", 1.0, 1.0, 0.0, 0.0);
        let bb = kurbo::Shape::bounding_box(&p);
        assert_eq!(bb.x0, 0.0);
        assert_eq!(bb.y0, 0.0);
        assert_eq!(bb.x1, 100.0);
        assert_eq!(bb.y1, 100.0);
    }

    #[test]
    fn parses_bspline_and_culls_oversized_blocks() {
        let spline = parse_drawing_commands("m 0 0 s 0 50 50 50 50 0 c", 1.0, 1.0, 0.0, 0.0);
        assert!(!spline.elements().is_empty());

        let mut huge = String::from("m 0 0 ");
        for _ in 0..(MAX_DRAW_COMMANDS + 5) {
            huge.push_str("l 1 1 ");
        }
        let culled = parse_drawing_commands(&huge, 1.0, 1.0, 0.0, 0.0);
        assert!(culled.elements().is_empty());
    }
}
