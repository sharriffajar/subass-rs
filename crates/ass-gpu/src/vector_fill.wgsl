// 8-px row-binned non-zero winding fill rasterizer (8x8 = 64 samples per pixel).
// Segment and band tables are stored in Rgba32Float textures (filterable: false)
// so this runs on every wgpu backend including GL llvmpipe and Vulkan without
// requiring fragment storage-buffer limits.

struct VectorUniform {
    // x = width, y = height, z = seg_tex_width, w = band_tex_width
    dims: vec4<u32>,
    // x = band_height (8), y = num_bands, z = mode (0 = fill, 1 = stroke), w = 0
    band_info: vec4<u32>,
    // x = rx, y = ry, z = 1/rx, w = 1/ry (unused for fill)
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
fn fs_fill(in: VsOut) -> @location(0) vec4<f32> {
    let px_i = u32(in.pos.x);
    let py_i = u32(in.pos.y);
    if px_i >= params.dims.x || py_i >= params.dims.y {
        return vec4<f32>(0.0);
    }

    let band_h = params.band_info.x;
    let band_idx = min(py_i / band_h, params.band_info.y - 1u);
    let band_tw = params.dims.w;
    let band_coord = vec2<i32>(i32(band_idx % band_tw), i32(band_idx / band_tw));
    let band_meta = textureLoad(band_tex, band_coord, 0);
    let seg_offset = u32(band_meta.x + 0.5);
    let seg_count = u32(band_meta.y + 0.5);
    if seg_count == 0u {
        return vec4<f32>(0.0);
    }

    let px = floor(in.pos.x);
    let py = floor(in.pos.y);
    let seg_tw = params.dims.z;
    let xs_lo = vec4<f32>(px + 0.0625, px + 0.1875, px + 0.3125, px + 0.4375);
    let xs_hi = vec4<f32>(px + 0.5625, px + 0.6875, px + 0.8125, px + 0.9375);

    var w0a = vec4<i32>(0); var w0b = vec4<i32>(0);
    var w1a = vec4<i32>(0); var w1b = vec4<i32>(0);
    var w2a = vec4<i32>(0); var w2b = vec4<i32>(0);
    var w3a = vec4<i32>(0); var w3b = vec4<i32>(0);
    var w4a = vec4<i32>(0); var w4b = vec4<i32>(0);
    var w5a = vec4<i32>(0); var w5b = vec4<i32>(0);
    var w6a = vec4<i32>(0); var w6b = vec4<i32>(0);
    var w7a = vec4<i32>(0); var w7b = vec4<i32>(0);

    let y0_s = py + 0.0625;
    let y1_s = py + 0.1875;
    let y2_s = py + 0.3125;
    let y3_s = py + 0.4375;
    let y4_s = py + 0.5625;
    let y5_s = py + 0.6875;
    let y6_s = py + 0.8125;
    let y7_s = py + 0.9375;

    let zero = vec4<i32>(0);

    for (var i = 0u; i < seg_count; i = i + 1u) {
        let s_idx = seg_offset + i;
        let s_coord = vec2<i32>(i32(s_idx % seg_tw), i32(s_idx / seg_tw));
        let seg = textureLoad(seg_tex, s_coord, 0);
        let ax = seg.x;
        let ay = seg.y;
        let bx = seg.z;
        let by = seg.w;

        let ymin = min(ay, by);
        let ymax = max(ay, by);
        if ymax <= py || ymin >= py + 1.0 {
            continue;
        }
        let dir = select(-1, 1, by > ay);
        let dir_v = vec4<i32>(dir);
        let inv_dy = (bx - ax) / (by - ay);

        if ymin <= y0_s && y0_s < ymax {
            let xi = vec4<f32>(ax + (y0_s - ay) * inv_dy);
            w0a = w0a + select(zero, dir_v, xs_lo >= xi);
            w0b = w0b + select(zero, dir_v, xs_hi >= xi);
        }
        if ymin <= y1_s && y1_s < ymax {
            let xi = vec4<f32>(ax + (y1_s - ay) * inv_dy);
            w1a = w1a + select(zero, dir_v, xs_lo >= xi);
            w1b = w1b + select(zero, dir_v, xs_hi >= xi);
        }
        if ymin <= y2_s && y2_s < ymax {
            let xi = vec4<f32>(ax + (y2_s - ay) * inv_dy);
            w2a = w2a + select(zero, dir_v, xs_lo >= xi);
            w2b = w2b + select(zero, dir_v, xs_hi >= xi);
        }
        if ymin <= y3_s && y3_s < ymax {
            let xi = vec4<f32>(ax + (y3_s - ay) * inv_dy);
            w3a = w3a + select(zero, dir_v, xs_lo >= xi);
            w3b = w3b + select(zero, dir_v, xs_hi >= xi);
        }
        if ymin <= y4_s && y4_s < ymax {
            let xi = vec4<f32>(ax + (y4_s - ay) * inv_dy);
            w4a = w4a + select(zero, dir_v, xs_lo >= xi);
            w4b = w4b + select(zero, dir_v, xs_hi >= xi);
        }
        if ymin <= y5_s && y5_s < ymax {
            let xi = vec4<f32>(ax + (y5_s - ay) * inv_dy);
            w5a = w5a + select(zero, dir_v, xs_lo >= xi);
            w5b = w5b + select(zero, dir_v, xs_hi >= xi);
        }
        if ymin <= y6_s && y6_s < ymax {
            let xi = vec4<f32>(ax + (y6_s - ay) * inv_dy);
            w6a = w6a + select(zero, dir_v, xs_lo >= xi);
            w6b = w6b + select(zero, dir_v, xs_hi >= xi);
        }
        if ymin <= y7_s && y7_s < ymax {
            let xi = vec4<f32>(ax + (y7_s - ay) * inv_dy);
            w7a = w7a + select(zero, dir_v, xs_lo >= xi);
            w7b = w7b + select(zero, dir_v, xs_hi >= xi);
        }
    }

    var hits = 0.0;
    let ones = vec4<f32>(1.0);
    let zeros = vec4<f32>(0.0);
    hits = hits + dot(select(zeros, ones, w0a != zero) + select(zeros, ones, w0b != zero), ones);
    hits = hits + dot(select(zeros, ones, w1a != zero) + select(zeros, ones, w1b != zero), ones);
    hits = hits + dot(select(zeros, ones, w2a != zero) + select(zeros, ones, w2b != zero), ones);
    hits = hits + dot(select(zeros, ones, w3a != zero) + select(zeros, ones, w3b != zero), ones);
    hits = hits + dot(select(zeros, ones, w4a != zero) + select(zeros, ones, w4b != zero), ones);
    hits = hits + dot(select(zeros, ones, w5a != zero) + select(zeros, ones, w5b != zero), ones);
    hits = hits + dot(select(zeros, ones, w6a != zero) + select(zeros, ones, w6b != zero), ones);
    hits = hits + dot(select(zeros, ones, w7a != zero) + select(zeros, ones, w7b != zero), ones);

    let cov = clamp(hits * (1.0 / 64.0), 0.0, 1.0);
    return vec4<f32>(cov, 0.0, 0.0, 1.0);
}
