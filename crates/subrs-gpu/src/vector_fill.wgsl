// 16x8 2D tile-binned non-zero winding fill rasterizer (8x8 = 64 samples per pixel)
// with per-tile base winding folded on CPU for full-height segments strictly to the left.
// Segment and tile tables are stored in Rgba32Float textures (filterable: false)
// so this runs on every wgpu backend including GL llvmpipe and Vulkan without
// requiring fragment storage-buffer limits.

struct VectorUniform {
    // x = width, y = height, z = seg_tex_width, w = band_tex_width
    dims: vec4<u32>,
    // x = tile_h (8), y = tile_rows, z = mode (0 = fill, 1 = stroke), w = tile_cols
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

    let tile_h = params.band_info.x;
    let tile_x = min(px_i / 16u, params.band_info.w - 1u);
    let tile_y = min(py_i / tile_h, params.band_info.y - 1u);
    let tile_idx = tile_y * params.band_info.w + tile_x;
    let band_tw = params.dims.w;
    let band_coord = vec2<i32>(i32(tile_idx % band_tw), i32(tile_idx / band_tw));
    let band_meta = textureLoad(band_tex, band_coord, 0);
    let seg_offset = u32(band_meta.x + 0.5);
    let seg_count = u32(band_meta.y + 0.5);
    let base_w = i32(round(band_meta.z));
    if seg_count == 0u {
        return vec4<f32>(select(0.0, 1.0, base_w != 0), 0.0, 0.0, 1.0);
    }

    let px = floor(in.pos.x);
    let py = floor(in.pos.y);
    let seg_tw = params.dims.z;
    let xs_lo = vec4<f32>(px + 0.0625, px + 0.1875, px + 0.3125, px + 0.4375);
    let xs_hi = vec4<f32>(px + 0.5625, px + 0.6875, px + 0.8125, px + 0.9375);

    let init_w = vec4<i32>(base_w);
    var w0a = init_w; var w0b = init_w;
    var w1a = init_w; var w1b = init_w;
    var w2a = init_w; var w2b = init_w;
    var w3a = init_w; var w3b = init_w;
    var w4a = init_w; var w4b = init_w;
    var w5a = init_w; var w5b = init_w;
    var w6a = init_w; var w6b = init_w;
    var w7a = init_w; var w7b = init_w;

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
        // Packed as [ax, ay, by, inv_dy] where inv_dy = (bx - ax) / (by - ay).
        let ax = seg.x;
        let ay = seg.y;
        let by = seg.z;
        let inv_dy = seg.w;

        let ymin = min(ay, by);
        let ymax = max(ay, by);
        if ymax <= py || ymin >= py + 1.0 {
            continue;
        }
        let bx = ax + (by - ay) * inv_dy;
        let xmin = min(ax, bx);
        if xmin > px + 1.0 {
            continue;
        }
        let dir = select(-1, 1, by > ay);
        let dir_v = vec4<i32>(dir);
        let xmax = max(ax, bx);
        if xmax < px {
            if ymin <= y0_s && y0_s < ymax { w0a = w0a + dir_v; w0b = w0b + dir_v; }
            if ymin <= y1_s && y1_s < ymax { w1a = w1a + dir_v; w1b = w1b + dir_v; }
            if ymin <= y2_s && y2_s < ymax { w2a = w2a + dir_v; w2b = w2b + dir_v; }
            if ymin <= y3_s && y3_s < ymax { w3a = w3a + dir_v; w3b = w3b + dir_v; }
            if ymin <= y4_s && y4_s < ymax { w4a = w4a + dir_v; w4b = w4b + dir_v; }
            if ymin <= y5_s && y5_s < ymax { w5a = w5a + dir_v; w5b = w5b + dir_v; }
            if ymin <= y6_s && y6_s < ymax { w6a = w6a + dir_v; w6b = w6b + dir_v; }
            if ymin <= y7_s && y7_s < ymax { w7a = w7a + dir_v; w7b = w7b + dir_v; }
            continue;
        }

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
