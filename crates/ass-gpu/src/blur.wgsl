struct BlurParams {
    header: vec4<u32>,           // x = dir (0 horizontal, 1 vertical)
    scalars: vec4<f32>,        // x = sigma, y = source scale (255 for u8 source), z = box inverse width
    weights: array<vec4<f32>, 4>, // centered 13-tap Gaussian kernel, zero-padded to offsets -6..=6
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var<uniform> params: BlurParams;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vertex_index: u32) -> @builtin(position) vec4<f32> {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(positions[vertex_index], 0.0, 1.0);
}

fn sample_raw(coord: vec2<i32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(src_tex));
    if (coord.x < 0 || coord.y < 0 || coord.x >= dims.x || coord.y >= dims.y) {
        return 0.0;
    }
    return textureLoad(src_tex, coord, 0).r * params.scalars.y;
}

fn direction_step() -> vec2<i32> {
    return select(vec2<i32>(0, -1), vec2<i32>(-1, 0), params.header.x == 0u);
}

@fragment
fn fs_gauss(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let center = vec2<i32>(floor(pos.xy));
    let step = direction_step();
    var acc = 0.0;
    acc += sample_raw(center + step * (-6)) * params.weights[0].x;
    acc += sample_raw(center + step * (-5)) * params.weights[0].y;
    acc += sample_raw(center + step * (-4)) * params.weights[0].z;
    acc += sample_raw(center + step * (-3)) * params.weights[0].w;
    acc += sample_raw(center + step * (-2)) * params.weights[1].x;
    acc += sample_raw(center + step * (-1)) * params.weights[1].y;
    acc += sample_raw(center) * params.weights[1].z;
    acc += sample_raw(center + step * 1) * params.weights[1].w;
    acc += sample_raw(center + step * 2) * params.weights[2].x;
    acc += sample_raw(center + step * 3) * params.weights[2].y;
    acc += sample_raw(center + step * 4) * params.weights[2].z;
    acc += sample_raw(center + step * 5) * params.weights[2].w;
    acc += sample_raw(center + step * 6) * params.weights[3].x;
    return vec4<f32>(acc, 0.0, 0.0, 1.0);
}

@fragment
fn fs_box(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let center = vec2<i32>(floor(pos.xy));
    let step = direction_step();
    let radius = i32(params.header.z);
    var sum = 0.0;
    for (var i = -radius; i <= radius; i = i + 1) {
        sum += sample_raw(center + step * i);
    }
    return vec4<f32>(sum * params.scalars.z, 0.0, 0.0, 1.0);
}

@fragment
fn fs_be(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let center = vec2<i32>(floor(pos.xy));
    let step = direction_step();
    let l = i32(round(sample_raw(center - step)));
    let c = i32(round(sample_raw(center)));
    let r = i32(round(sample_raw(center + step)));
    let q = (l + c * 2 + r + 2) / 4;
    return vec4<f32>(f32(q), 0.0, 0.0, 1.0);
}
