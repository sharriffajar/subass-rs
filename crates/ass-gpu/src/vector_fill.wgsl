// 8-px row-binned non-zero winding fill rasterizer (8x4 = 32 samples per pixel).
// Segment and band tables are stored in Rgba32Float textures (filterable: false)
// so this runs on every wgpu backend including GL llvmpipe and Vulkan without
// requiring fragment storage-buffer limits.

struct VectorUniform {
    // x = width, y = height, z = seg_tex_width, w = band_tex_width
    dims: vec4<u32>,
    // x = band_height (8), y = num_bands, z = 0, w = 0
    band_info: vec4<u32>,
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
    let xs = vec4<f32>(px + 0.125, px + 0.375, px + 0.625, px + 0.875);

    var w0 = vec4<i32>(0);
    var w1 = vec4<i32>(0);
    var w2 = vec4<i32>(0);
    var w3 = vec4<i32>(0);
    var w4 = vec4<i32>(0);
    var w5 = vec4<i32>(0);
    var w6 = vec4<i32>(0);
    var w7 = vec4<i32>(0);

    let y0_s = py + 0.0625;
    let y1_s = py + 0.1875;
    let y2_s = py + 0.3125;
    let y3_s = py + 0.4375;
    let y4_s = py + 0.5625;
    let y5_s = py + 0.6875;
    let y6_s = py + 0.8125;
    let y7_s = py + 0.9375;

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
            let xi = ax + (y0_s - ay) * inv_dy;
            w0 = w0 + select(vec4<i32>(0), dir_v, xs >= vec4<f32>(xi));
        }
        if ymin <= y1_s && y1_s < ymax {
            let xi = ax + (y1_s - ay) * inv_dy;
            w1 = w1 + select(vec4<i32>(0), dir_v, xs >= vec4<f32>(xi));
        }
        if ymin <= y2_s && y2_s < ymax {
            let xi = ax + (y2_s - ay) * inv_dy;
            w2 = w2 + select(vec4<i32>(0), dir_v, xs >= vec4<f32>(xi));
        }
        if ymin <= y3_s && y3_s < ymax {
            let xi = ax + (y3_s - ay) * inv_dy;
            w3 = w3 + select(vec4<i32>(0), dir_v, xs >= vec4<f32>(xi));
        }
        if ymin <= y4_s && y4_s < ymax {
            let xi = ax + (y4_s - ay) * inv_dy;
            w4 = w4 + select(vec4<i32>(0), dir_v, xs >= vec4<f32>(xi));
        }
        if ymin <= y5_s && y5_s < ymax {
            let xi = ax + (y5_s - ay) * inv_dy;
            w5 = w5 + select(vec4<i32>(0), dir_v, xs >= vec4<f32>(xi));
        }
        if ymin <= y6_s && y6_s < ymax {
            let xi = ax + (y6_s - ay) * inv_dy;
            w6 = w6 + select(vec4<i32>(0), dir_v, xs >= vec4<f32>(xi));
        }
        if ymin <= y7_s && y7_s < ymax {
            let xi = ax + (y7_s - ay) * inv_dy;
            w7 = w7 + select(vec4<i32>(0), dir_v, xs >= vec4<f32>(xi));
        }
    }

    var hits = 0.0;
    let zero = vec4<i32>(0);
    let ones = vec4<f32>(1.0);
    hits = hits + dot(select(vec4<f32>(0.0), ones, w0 != zero), ones);
    hits = hits + dot(select(vec4<f32>(0.0), ones, w1 != zero), ones);
    hits = hits + dot(select(vec4<f32>(0.0), ones, w2 != zero), ones);
    hits = hits + dot(select(vec4<f32>(0.0), ones, w3 != zero), ones);
    hits = hits + dot(select(vec4<f32>(0.0), ones, w4 != zero), ones);
    hits = hits + dot(select(vec4<f32>(0.0), ones, w5 != zero), ones);
    hits = hits + dot(select(vec4<f32>(0.0), ones, w6 != zero), ones);
    hits = hits + dot(select(vec4<f32>(0.0), ones, w7 != zero), ones);

    let cov = clamp(hits * (1.0 / 32.0), 0.0, 1.0);
    return vec4<f32>(cov, 0.0, 0.0, 1.0);
}
