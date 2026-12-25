//! 2D/3D ASS transforms (`\frx`, `\fry`, `\frz`, `\fax`, `\fay`, `\org`) with near-plane clipping.

use kurbo::{Affine, BezPath, PathEl, Point};

/// Maximum flattened vertices accepted during 3D perspective projection.
pub const MAX_FLATTENED_VERTICES: usize = 65_536;

/// Event-level transform parameters in frame pixels.
#[derive(Debug, Clone, Copy)]
pub struct TransformSpec {
    pub frx_deg: f64,
    pub fry_deg: f64,
    pub frz_deg: f64,
    pub fax: f64,
    pub fay: f64,
    pub org_x: f64,
    pub org_y: f64,
    pub z_cam: f64,
    pub near_plane: f64,
    pub est_scale: f64,
}

impl TransformSpec {
    pub fn is_identity(&self) -> bool {
        self.frx_deg.abs() < 1e-6
            && self.fry_deg.abs() < 1e-6
            && self.frz_deg.abs() < 1e-6
            && self.fax.abs() < 1e-6
            && self.fay.abs() < 1e-6
    }

    pub fn is_3d(&self) -> bool {
        self.frx_deg.abs() >= 1e-6 || self.fry_deg.abs() >= 1e-6
    }
}

/// Apply shear (`\fax`/`\fay`) and rotation (`\frz`/`\fry`/`\frx`) around `(org_x, org_y)`.
///
/// Uses an exact `Affine` for 2D transforms (`frx == 0 && fry == 0`), and curve flattening
/// + Sutherland-Hodgman near-plane clipping (`z_cam + z >= near_plane`) for 3D rotations.
pub fn apply_transform(path: &BezPath, spec: &TransformSpec) -> BezPath {
    if spec.is_identity() || path.elements().is_empty() {
        return path.clone();
    }

    if !spec.is_3d() {
        let mut out = path.clone();
        let rad_z = -spec.frz_deg.to_radians();
        let shear = Affine::new([1.0, spec.fay, spec.fax, 1.0, 0.0, 0.0]);
        let rot = Affine::rotate(rad_z);
        let xf = Affine::translate((spec.org_x, spec.org_y))
            * rot
            * shear
            * Affine::translate((-spec.org_x, -spec.org_y));
        out.apply_affine(xf);
        return out;
    }

    let tol = (0.25 / spec.est_scale.max(0.01)).clamp(0.05, 2.0);
    let mut contours: Vec<Vec<Point>> = Vec::new();
    let mut current: Vec<Point> = Vec::new();
    let mut total_verts = 0usize;
    let mut exceeded = false;

    kurbo::flatten(path.iter(), tol, |el| {
        if exceeded {
            return;
        }
        match el {
            PathEl::MoveTo(p) => {
                if !current.is_empty() {
                    contours.push(std::mem::take(&mut current));
                }
                current.push(p);
                total_verts += 1;
            }
            PathEl::LineTo(p) => {
                current.push(p);
                total_verts += 1;
            }
            PathEl::ClosePath if !current.is_empty() => {
                contours.push(std::mem::take(&mut current));
            }
            _ => {}
        }
        if total_verts > MAX_FLATTENED_VERTICES {
            exceeded = true;
        }
    });
    if exceeded {
        tracing::warn!(
            limit = MAX_FLATTENED_VERTICES,
            "3D flattened vertex limit exceeded; skipping primitive"
        );
        return BezPath::new();
    }
    if !current.is_empty() {
        contours.push(current);
    }

    let (sz, cz) = (-spec.frz_deg.to_radians()).sin_cos();
    let (sy, cy) = (-spec.fry_deg.to_radians()).sin_cos();
    let (sx, cx) = (-spec.frx_deg.to_radians()).sin_cos();
    let z_cam = spec.z_cam.max(1.0);
    let min_denom = spec.near_plane.max(1.0);

    let to_3d = |p: Point| -> [f64; 3] {
        let dx = p.x - spec.org_x;
        let dy = p.y - spec.org_y;
        // Shear first, then Euler Z (-frz) -> X (-frx) -> Y (-fry) matching libass convention.
        let x0 = dx + spec.fax * dy;
        let y0 = dy + spec.fay * dx;
        let z0 = 0.0;

        // Rz(-frz)
        let x1 = x0 * cz - y0 * sz;
        let y1 = x0 * sz + y0 * cz;
        let z1 = z0;

        // Rx(-frx)
        let x2 = x1;
        let y2 = y1 * cx - z1 * sx;
        let z2 = y1 * sx + z1 * cx;

        // Ry(-fry)
        let x3 = x2 * cy + z2 * sy;
        let y3 = y2;
        let z3 = -x2 * sy + z2 * cy;

        [x3, y3, z3]
    };

    let mut out = BezPath::new();
    for poly in contours {
        if poly.len() < 2 {
            continue;
        }
        let pts3: Vec<[f64; 3]> = poly.into_iter().map(to_3d).collect();
        let clipped = clip_near_plane(&pts3, z_cam, min_denom);
        if clipped.len() < 3 {
            continue;
        }
        let mut iter = clipped.into_iter().map(|[x, y, z]| {
            let denom = (z_cam + z).max(min_denom);
            let k = z_cam / denom;
            Point::new(spec.org_x + x * k, spec.org_y + y * k)
        });
        if let Some(first) = iter.next() {
            out.move_to(first);
            for p in iter {
                out.line_to(p);
            }
            out.close_path();
        }
    }
    out
}

/// Sutherland-Hodgman polygon clip against `z_cam + z >= near_plane`.
fn clip_near_plane(poly: &[[f64; 3]], z_cam: f64, near_plane: f64) -> Vec<[f64; 3]> {
    let mut out = Vec::with_capacity(poly.len());
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let da = z_cam + a[2] - near_plane;
        let db = z_cam + b[2] - near_plane;
        let a_in = da >= 0.0;
        let b_in = db >= 0.0;
        match (a_in, b_in) {
            (true, true) => out.push(b),
            (true, false) => {
                let t = da / (da - db);
                out.push(lerp3(a, b, t));
            }
            (false, true) => {
                let t = da / (da - db);
                out.push(lerp3(a, b, t));
                out.push(b);
            }
            (false, false) => {}
        }
    }
    out
}

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}


/// Per-glyph libass-compatible transform parameters (all lengths in frame pixels).
///
/// Mirrors `calc_transform_matrix()` in libass: shear ratios are pre-multiplied by
/// the style scale ratio (`fax = \fax * scale_x / scale_y`, etc.), the shear pivot uses
/// `info->asc`, and rotation is applied around the event origin/center.
#[derive(Debug, Clone, Copy)]
pub struct GlyphTransformSpec {
    pub frx_deg: f64,
    pub fry_deg: f64,
    pub frz_deg: f64,
    pub fax: f64,
    pub fay: f64,
    pub asc_px: f64,
    pub anchor_x: f64,
    pub anchor_y: f64,
    pub center_x: f64,
    pub center_y: f64,
    pub z_cam: f64,
    pub near_plane: f64,
    pub est_scale: f64,
}

impl GlyphTransformSpec {
    pub fn is_identity(&self) -> bool {
        self.frx_deg.abs() < 1e-9
            && self.fry_deg.abs() < 1e-9
            && self.frz_deg.abs() < 1e-9
            && self.fax.abs() < 1e-9
            && self.fay.abs() < 1e-9
    }

    fn is_3d(&self) -> bool {
        self.frx_deg.abs() >= 1e-9 || self.fry_deg.abs() >= 1e-9
    }
}

/// Apply libass `calc_transform_matrix` semantics to a glyph-local outline path.
pub fn apply_glyph_transform(path: &BezPath, spec: &GlyphTransformSpec) -> BezPath {
    if path.elements().is_empty() {
        return path.clone();
    }
    if spec.is_identity() {
        let mut out = path.clone();
        out.apply_affine(Affine::translate((spec.anchor_x, spec.anchor_y)));
        return out;
    }

    let (sz, cz) = (-spec.frz_deg.to_radians()).sin_cos();
    if !spec.is_3d() {
        // Output = C + Rz * (S * L + T)
        //   S = [[1, fax], [fay, 1]]
        //   T = (P - C + asc * fax, P - C)
        let a00 = cz - sz * spec.fay;
        let a01 = cz * spec.fax - sz;
        let a10 = sz + cz * spec.fay;
        let a11 = sz * spec.fax + cz;
        let tx = spec.anchor_x - spec.center_x + spec.asc_px * spec.fax;
        let ty = spec.anchor_y - spec.center_y;
        let bx = spec.center_x + cz * tx - sz * ty;
        let by = spec.center_y + sz * tx + cz * ty;
        let mut out = path.clone();
        out.apply_affine(Affine::new([a00, a10, a01, a11, bx, by]));
        return out;
    }

    let tol = (0.25 / spec.est_scale.max(0.01)).clamp(0.05, 2.0);
    let mut contours: Vec<Vec<Point>> = Vec::new();
    let mut current: Vec<Point> = Vec::new();
    let mut total_verts = 0usize;
    let mut exceeded = false;
    kurbo::flatten(path.iter(), tol, |el| {
        if exceeded {
            return;
        }
        match el {
            PathEl::MoveTo(p) => {
                if !current.is_empty() {
                    contours.push(std::mem::take(&mut current));
                }
                current.push(p);
                total_verts += 1;
            }
            PathEl::LineTo(p) => {
                current.push(p);
                total_verts += 1;
            }
            PathEl::ClosePath if !current.is_empty() => {
                contours.push(std::mem::take(&mut current));
            }
            _ => {}
        }
        if total_verts > MAX_FLATTENED_VERTICES {
            exceeded = true;
        }
    });
    if exceeded {
        tracing::warn!(
            limit = MAX_FLATTENED_VERTICES,
            "3D flattened vertex limit exceeded; skipping primitive"
        );
        return BezPath::new();
    }
    if !current.is_empty() {
        contours.push(current);
    }

    let (sy, cy) = spec.fry_deg.to_radians().sin_cos();
    let (sx, cx) = (-spec.frx_deg.to_radians()).sin_cos();
    let rotate3 = |x: f64, y: f64| -> [f64; 3] {
        let x2 = x * cz - y * sz;
        let y2 = x * sz + y * cz;
        let y3 = y2 * cx;
        let z3 = y2 * sx;
        let x4 = x2 * cy - z3 * sy;
        let z4 = x2 * sy + z3 * cy;
        [x4, y3, z4]
    };
    let tx = spec.anchor_x - spec.center_x + spec.asc_px * spec.fax;
    let ty = spec.anchor_y - spec.center_y;
    let tr = rotate3(tx, ty);
    let z_cam = spec.z_cam.max(1e-6);
    let near_plane = spec.near_plane.max(1e-6);

    let mut out = BezPath::new();
    for poly in contours {
        if poly.len() < 2 {
            continue;
        }
        let pts: Vec<[f64; 3]> = poly
            .into_iter()
            .map(|p| {
                let lx = p.x + spec.fax * p.y;
                let ly = spec.fay * p.x + p.y;
                let v = rotate3(lx, ly);
                [v[0] + tr[0], v[1] + tr[1], z_cam + v[2] + tr[2]]
            })
            .collect();
        let clipped = clip_near_plane_z(&pts, near_plane);
        if clipped.len() < 3 {
            continue;
        }
        let mut iter = clipped.into_iter().map(|[x, y, z]| {
            let k = z_cam / z.max(near_plane);
            Point::new(spec.center_x + x * k, spec.center_y + y * k)
        });
        if let Some(first) = iter.next() {
            out.move_to(first);
            for p in iter {
                out.line_to(p);
            }
            out.close_path();
        }
    }
    out
}

/// Sutherland-Hodgman polygon clip against `z >= near_plane`.
fn clip_near_plane_z(poly: &[[f64; 3]], near_plane: f64) -> Vec<[f64; 3]> {
    let mut out = Vec::with_capacity(poly.len());
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let da = a[2] - near_plane;
        let db = b[2] - near_plane;
        let a_in = da >= 0.0;
        let b_in = db >= 0.0;
        match (a_in, b_in) {
            (true, true) => out.push(b),
            (true, false) => {
                let t = da / (da - db);
                out.push(lerp3(a, b, t));
            }
            (false, true) => {
                let t = da / (da - db);
                out.push(lerp3(a, b, t));
                out.push(b);
            }
            (false, false) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_plane_clip_handles_extreme_frx() {
        let mut sq = BezPath::new();
        sq.move_to((0.0, 0.0));
        sq.line_to((200.0, 0.0));
        sq.line_to((200.0, 200.0));
        sq.line_to((0.0, 200.0));
        sq.close_path();

        let spec = TransformSpec {
            frx_deg: 89.0,
            fry_deg: 0.0,
            frz_deg: 0.0,
            fax: 0.0,
            fay: 0.0,
            org_x: 100.0,
            org_y: 100.0,
            z_cam: 100.0,
            near_plane: 10.0,
            est_scale: 1.0,
        };
        let out = apply_transform(&sq, &spec);
        assert!(!out.elements().is_empty());
        for el in out.elements() {
            if let PathEl::LineTo(p) | PathEl::MoveTo(p) = *el {
                assert!(p.x.is_finite() && p.y.is_finite());
            }
        }
    }
}
