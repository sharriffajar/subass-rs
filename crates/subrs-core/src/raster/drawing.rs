//! ASS `\p1` vector drawing parser and B-spline converter.
//!
//! Implements the libass 0.17.1 drawing tokenizer and 26.6 fixed-point
//! outline converter, including its VSFilter-compatible handling of command
//! characters, repeated coordinates and closing B-splines.

use kurbo::{BezPath, Point};

/// Maximum coordinate tokens permitted in one `\p1` or vector `\clip` block.
pub const MAX_DRAW_COMMANDS: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DrawingPoint {
    x: i32,
    y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenType {
    Move,
    MoveNc,
    Line,
    CubicBezier,
    BSpline,
    ConicBezier,
}

#[derive(Debug, Clone, Copy)]
struct DrawingToken {
    typ: TokenType,
    point: DrawingPoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OutlineSegment {
    kind: u8,
    contour_end: bool,
}

const OUTLINE_LINE: u8 = 1;
const OUTLINE_CUBIC: u8 = 3;

/// Parsed drawing outline in libass's 26.6 script-coordinate units.
#[derive(Debug, Clone, Default)]
pub struct DrawingOutline {
    points: Vec<DrawingPoint>,
    segments: Vec<OutlineSegment>,
    /// Bounds tracked by libass's parser (used for `advance` and `asc`).
    parser_cbox: Option<[i32; 4]>,
    /// Bounds of the converted outline points (libass's outline `cbox`).
    outline_cbox: Option<[i32; 4]>,
}

impl DrawingOutline {
    /// Parsed outline is empty when it contains no drawable segments.
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Parser bounding box `[x_min, y_min, x_max, y_max]` in 26.6 units.
    pub fn parser_cbox(&self) -> Option<[i32; 4]> {
        self.parser_cbox
    }

    /// Outline control-point bounding box in 26.6 units.
    pub fn outline_cbox(&self) -> [i32; 4] {
        self.outline_cbox.unwrap_or([0, 0, 0, 0])
    }

    /// Convert this outline to a `BezPath` using the supplied scale/offset.
    pub fn to_bez_path(&self, sx: f64, sy: f64, ox: f64, oy: f64) -> BezPath {
        let mut path = BezPath::new();
        if self.segments.is_empty() || self.points.is_empty() {
            return path;
        }
        let map = |p: DrawingPoint| -> Point {
            Point::new(
                ox + (p.x as f64 / 64.0) * sx,
                oy + (p.y as f64 / 64.0) * sy,
            )
        };
        let mut start = 0usize;
        let mut cur = 0usize;
        let mut need_move = true;
        let mut contour_open = false;
        for seg in &self.segments {
            let n = (seg.kind & 3) as usize;
            if n == 0 || n > 3 || cur + n > self.points.len() {
                break;
            }
            cur += n;
            let end_idx = if seg.contour_end {
                let e = start;
                start = cur;
                e
            } else {
                cur
            };
            if need_move {
                if start < self.points.len() {
                    path.move_to(map(self.points[start]));
                }
                need_move = false;
                contour_open = true;
            }
            match n {
                1 => {
                    if cur >= 1 && end_idx < self.points.len() {
                        let from = self.points[cur - 1];
                        let to = self.points[end_idx];
                        // Avoid emitting a zero-length closing line when it coincides
                        // with the current point; close_path handles closure.
                        if seg.contour_end && from == to {
                            path.close_path();
                            contour_open = false;
                        } else {
                            path.line_to(map(to));
                        }
                    }
                }
                2 if cur >= 2 && end_idx < self.points.len() => {
                    path.quad_to(
                        map(self.points[cur - 1]),
                        map(self.points[end_idx]),
                    );
                }
                3 if cur >= 3 && end_idx < self.points.len() => {
                    path.curve_to(
                        map(self.points[cur - 2]),
                        map(self.points[cur - 1]),
                        map(self.points[end_idx]),
                    );
                }
                _ => {}
            }
            if seg.contour_end {
                if contour_open {
                    path.close_path();
                    contour_open = false;
                }
                need_move = true;
            }
        }
        if contour_open {
            path.close_path();
        }
        path
    }
}

/// Parse a libass drawing command string into an outline in 26.6 units.
pub fn parse_drawing_outline(commands: &str) -> DrawingOutline {
    let mut parser = DrawingParser {
        tokens: Vec::new(),
        error: false,
    };
    let tokens = parser.tokenize(commands);
    if parser.error {
        return DrawingOutline::default();
    }
    build_outline(&tokens)
}

/// Parse ASS vector drawing commands (`m, n, l, b, s, p, c`) into a `BezPath`.
///
/// If the token count exceeds `MAX_DRAW_COMMANDS`, logs a warning and returns an empty path.
/// Coordinates are multiplied by `(sx, sy)` and offset by `(ox, oy)`.
pub fn parse_drawing_commands(commands: &str, sx: f64, sy: f64, ox: f64, oy: f64) -> BezPath {
    let outline = parse_drawing_outline(commands);
    outline.to_bez_path(sx, sy, ox, oy)
}

struct DrawingParser {
    tokens: Vec<DrawingToken>,
    error: bool,
}

impl DrawingParser {
    fn tokenize(&mut self, s: &str) -> Vec<DrawingToken> {
        let bytes = s.as_bytes();
        let mut p = 0usize;
        let mut typ: Option<TokenType> = None;
        let mut is_set = 0u8;
        let mut point = DrawingPoint { x: 0, y: 0 };
        let mut spline_start: Option<usize> = None;

        while p < bytes.len() {
            let mut got_coord = false;
            let mut parsed_number = false;
            let c = bytes[p];
            if c == b'c' && spline_start.is_some() {
                let ss = spline_start.unwrap();
                let has_two = ss + 2 < self.tokens.len()
                    && self.tokens[ss + 1].typ == TokenType::BSpline
                    && self.tokens[ss + 2].typ == TokenType::BSpline;
                if has_two {
                    let p1 = self.tokens[ss].point;
                    let p2 = self.tokens[ss + 1].point;
                    let p3 = self.tokens[ss + 2].point;
                    for pt in [p1, p2, p3] {
                        if !self.push_token(TokenType::BSpline, pt) {
                            return Vec::new();
                        }
                    }
                    spline_start = None;
                }
            } else if is_set == 0 {
                if let Some((val, next)) = parse_number(bytes, p) {
                    point.x = double_to_d6(val);
                    is_set = 1;
                    got_coord = true;
                    parsed_number = true;
                    p = next;
                } else if let Some(nt) = command_type(c) {
                    typ = Some(nt);
                }
            } else if is_set == 1 {
                if let Some((val, next)) = parse_number(bytes, p) {
                    point.y = double_to_d6(val);
                    is_set = 2;
                    got_coord = true;
                    parsed_number = true;
                    p = next;
                } else if let Some(nt) = command_type(c) {
                    typ = Some(nt);
                }
            }

            if !got_coord {
                is_set = 0;
            }
            if let Some(tt) = typ
                && is_set == 2
            {
                if !self.push_token(tt, point) {
                    return Vec::new();
                }
                if tt == TokenType::BSpline && spline_start.is_none() {
                    spline_start = self.tokens.len().checked_sub(2);
                }
                is_set = 0;
            }
            if !parsed_number {
                p += 1;
            }
        }
        std::mem::take(&mut self.tokens)
    }

    fn push_token(&mut self, typ: TokenType, point: DrawingPoint) -> bool {
        if self.tokens.len() >= MAX_DRAW_COMMANDS {
            tracing::warn!(
                limit = MAX_DRAW_COMMANDS,
                "drawing command limit exceeded; culling block"
            );
            self.error = true;
            return false;
        }
        self.tokens.push(DrawingToken { typ, point });
        true
    }
}

fn command_type(c: u8) -> Option<TokenType> {
    match c {
        b'm' => Some(TokenType::Move),
        b'n' => Some(TokenType::MoveNc),
        b'l' => Some(TokenType::Line),
        b'b' => Some(TokenType::CubicBezier),
        b'q' => Some(TokenType::ConicBezier),
        b's' => Some(TokenType::BSpline),
        _ => None,
    }
}

fn parse_number(bytes: &[u8], start: usize) -> Option<(f64, usize)> {
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let num_start = i;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut digits = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    let text = std::str::from_utf8(&bytes[num_start..i]).ok()?;
    let val = text.parse::<f64>().ok()?;
    if !val.is_finite() {
        return Some((if val.is_sign_negative() { f64::MIN } else { f64::MAX }, i));
    }
    Some((val, i))
}

fn double_to_d6(v: f64) -> i32 {
    if !v.is_finite() {
        return if v.is_sign_negative() { i32::MIN } else { i32::MAX };
    }
    let scaled = v * 64.0;
    let rounded = scaled.round_ties_even();
    rounded.clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

fn rect_update(rect: &mut Option<[i32; 4]>, x: i32, y: i32) {
    match rect {
        None => *rect = Some([x, y, x, y]),
        Some(r) => {
            r[0] = r[0].min(x);
            r[1] = r[1].min(y);
            r[2] = r[2].max(x);
            r[3] = r[3].max(y);
        }
    }
}

fn rect_update_point(rect: &mut Option<[i32; 4]>, p: DrawingPoint) {
    rect_update(rect, p.x, p.y);
}

struct OutlineBuilder {
    points: Vec<DrawingPoint>,
    segments: Vec<OutlineSegment>,
}

impl OutlineBuilder {
    fn add_point(&mut self, pt: DrawingPoint, segment: u8) {
        self.points.push(pt);
        if segment != 0 {
            self.segments.push(OutlineSegment {
                kind: segment,
                contour_end: false,
            });
        }
    }

    fn add_segment(&mut self, kind: u8) {
        self.segments.push(OutlineSegment {
            kind,
            contour_end: false,
        });
    }

    fn close_contour(&mut self) {
        if let Some(seg) = self.segments.last_mut() {
            seg.contour_end = true;
        }
    }
}

fn add_curve(
    builder: &mut OutlineBuilder,
    cbox: &mut Option<[i32; 4]>,
    p: [DrawingPoint; 4],
    spline: bool,
    started: bool,
) {
    for pt in p {
        rect_update_point(cbox, pt);
    }
    let mut p = p;
    if spline {
        let x01 = (p[1].x - p[0].x) / 3;
        let y01 = (p[1].y - p[0].y) / 3;
        let x12 = (p[2].x - p[1].x) / 3;
        let y12 = (p[2].y - p[1].y) / 3;
        let x23 = (p[3].x - p[2].x) / 3;
        let y23 = (p[3].y - p[2].y) / 3;

        p[0].x = p[1].x + ((x12 - x01) >> 1);
        p[0].y = p[1].y + ((y12 - y01) >> 1);
        p[3].x = p[2].x + ((x23 - x12) >> 1);
        p[3].y = p[2].y + ((y23 - y12) >> 1);
        p[1].x += x12;
        p[1].y += y12;
        p[2].x -= x12;
        p[2].y -= y12;
    }
    if !started {
        builder.add_point(p[0], 0);
    }
    builder.add_point(p[1], 0);
    builder.add_point(p[2], 0);
    builder.add_point(p[3], OUTLINE_CUBIC);
}

fn token_check_values(tokens: &[DrawingToken], idx: usize, count: usize, typ: TokenType) -> bool {
    if idx + count > tokens.len() {
        return false;
    }
    tokens[idx..idx + count].iter().all(|t| t.typ == typ)
}

fn build_outline(tokens: &[DrawingToken]) -> DrawingOutline {
    let mut builder = OutlineBuilder {
        points: Vec::new(),
        segments: Vec::new(),
    };
    let mut cbox: Option<[i32; 4]> = None;
    let mut started = false;
    let mut pen = DrawingPoint { x: 0, y: 0 };
    let mut i = 0usize;
    while i < tokens.len() {
        match tokens[i].typ {
            TokenType::MoveNc => {
                pen = tokens[i].point;
                rect_update_point(&mut cbox, pen);
                i += 1;
            }
            TokenType::Move => {
                pen = tokens[i].point;
                rect_update_point(&mut cbox, pen);
                if started {
                    builder.add_segment(OUTLINE_LINE);
                    builder.close_contour();
                    started = false;
                }
                i += 1;
            }
            TokenType::Line => {
                let to = tokens[i].point;
                rect_update_point(&mut cbox, to);
                if !started {
                    builder.add_point(pen, 0);
                }
                builder.add_point(to, OUTLINE_LINE);
                started = true;
                i += 1;
            }
            TokenType::CubicBezier => {
                if token_check_values(tokens, i, 3, TokenType::CubicBezier) && i > 0 {
                    let p = [
                        tokens[i - 1].point,
                        tokens[i].point,
                        tokens[i + 1].point,
                        tokens[i + 2].point,
                    ];
                    add_curve(&mut builder, &mut cbox, p, false, started);
                    i += 3;
                    started = true;
                } else {
                    i += 1;
                }
            }
            TokenType::BSpline => {
                if token_check_values(tokens, i, 3, TokenType::BSpline) && i > 0 {
                    let p = [
                        tokens[i - 1].point,
                        tokens[i].point,
                        tokens[i + 1].point,
                        tokens[i + 2].point,
                    ];
                    add_curve(&mut builder, &mut cbox, p, true, started);
                    i += 1;
                    started = true;
                } else {
                    i += 1;
                }
            }
            TokenType::ConicBezier => {
                i += 1;
            }
        }
    }
    if started {
        builder.add_segment(OUTLINE_LINE);
        builder.close_contour();
    }

    let mut outline_cbox: Option<[i32; 4]> = None;
    for pt in &builder.points {
        rect_update_point(&mut outline_cbox, *pt);
    }
    DrawingOutline {
        points: builder.points,
        segments: builder.segments,
        parser_cbox: cbox,
        outline_cbox,
    }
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
