// 16x16 2D tile-binned anisotropic round-cap/round-join stroke rasterizer (4x4 = 16 samples/px).
// A point is inside the stroke iff its Euclidean distance to any segment in
// (1/rx, 1/ry)-scaled space is <= 1.0 (exact Minkowski sum with an ellipse of radii (rx, ry)).

struct VectorUniform {
    // x = width, y = height, z = seg_tex_width, w = band_tex_width
    dims: vec4<u32>,
    // x = tile_size (16), y = tile_rows, z = mode (1 = stroke), w = tile_cols
    band_info: vec4<u32>,
    // x = rx, y = ry, z = 1/rx, w = 1/ry
    stroke: vec4<f32>,
};

@group(0) @binding(0) var seg_tex: texture_2d<f32>;
@group(0) @binding(1) var band_tex: texture_2d<f32>;
@group(0) @binding(2) var<uniform> params: VectorUniform;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) idx: u32) -> VsOut {
    var out: VsOut;
    let x = f32((idx << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(idx & 2u) * 2.0 - 1.0;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    return out;
}

@fragment
fn fs_stroke(in: VsOut) -> @location(0) vec4<f32> {
    let px_i = u32(in.pos.x);
    let py_i = u32(in.pos.y);
    if px_i >= params.dims.x || py_i >= params.dims.y {
        return vec4<f32>(0.0);
    }

    let tile_size = params.band_info.x;
    let tile_x = min(px_i / tile_size, params.band_info.w - 1u);
    let tile_y = min(py_i / tile_size, params.band_info.y - 1u);
    let tile_idx = tile_y * params.band_info.w + tile_x;
    let band_tw = params.dims.w;
    let band_coord = vec2<i32>(i32(tile_idx % band_tw), i32(tile_idx / band_tw));
    let band_meta = textureLoad(band_tex, band_coord, 0);
    let seg_offset = u32(band_meta.x + 0.5);
    let seg_count = u32(band_meta.y + 0.5);
    if seg_count == 0u {
        return vec4<f32>(0.0);
    }

    let px = floor(in.pos.x);
    let py = floor(in.pos.y);
    let seg_tw = params.dims.z;
    let inv_r = params.stroke.zw;
    let p0_s = vec2<f32>(px, py) * inv_r;
    let p1_s = vec2<f32>(px + 1.0, py + 1.0) * inv_r;
    let step_s = inv_r * 0.25;
    let base_s = p0_s + step_s * 0.5;

    var covered = 0u;

    for (var i = 0u; i < seg_count; i = i + 1u) {
        let s_idx = seg_offset + i;
        let s_coord = vec2<i32>(i32(s_idx % seg_tw), i32(s_idx / seg_tw));
        // Pre-scaled on CPU into (1/rx, 1/ry) space: [ax_s, ay_s, bx_s, by_s].
        let seg = textureLoad(seg_tex, s_coord, 0);
        let a_s = seg.xy;
        let b_s = seg.zw;
        let xmin_s = min(a_s.x, b_s.x);
        let xmax_s = max(a_s.x, b_s.x);
        let ymin_s = min(a_s.y, b_s.y);
        let ymax_s = max(a_s.y, b_s.y);
        if xmax_s + 1.0 < p0_s.x || xmin_s - 1.0 > p1_s.x || ymax_s + 1.0 < p0_s.y || ymin_s - 1.0 > p1_s.y {
            continue;
        }

        let ab = b_s - a_s;
        let ab_len2 = dot(ab, ab);
        let has_len = ab_len2 > 1e-12;
        let inv_ab_len2 = select(0.0, 1.0 / ab_len2, has_len);

        for (var sy = 0u; sy < 4u; sy = sy + 1u) {
            let fy_s = base_s.y + f32(sy) * step_s.y;
            for (var sx = 0u; sx < 4u; sx = sx + 1u) {
                let bit = 1u << (sy * 4u + sx);
                if (covered & bit) != 0u {
                    continue;
                }
                let fx_s = base_s.x + f32(sx) * step_s.x;
                let ap = vec2<f32>(fx_s, fy_s) - a_s;
                let t = clamp(dot(ap, ab) * inv_ab_len2, 0.0, 1.0);
                let diff = ap - ab * t;
                if dot(diff, diff) <= 1.0 {
                    covered = covered | bit;
                }
            }
        }
        if covered == 0xFFFFu {
            break;
        }
    }

    let cov = f32(countOneBits(covered)) * (1.0 / 16.0);
    return vec4<f32>(cov, 0.0, 0.0, 1.0);
}
