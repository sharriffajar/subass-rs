struct FinalizeParams {
    // x = offset_x, y = offset_y,
    // z = flags (bit0 cpu cutout, bit1 cpu clip, bit2 sweep, bit3 sweep rtl, bit4 sweep primary,
    //            bit5 gpu cutout_tex, bit6 analytic rect clip, bit7 inverse rect clip,
    //            bit8 gpu clip_tex, bit9 inverse gpu clip_tex)
    shift_flags: vec4<i32>,
    opacity_scale: vec4<f32>,  // x = opacity, y = source scale (255 for u8 source)
    sweep: vec4<f32>,          // x = split_x (frame space), y = layer origin x
    clip_rect: vec4<f32>,      // x = left, y = top, z = right, w = bottom (layer-local)
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var aux_tex: texture_2d<f32>;    // r = cutout, g = clip (CPU fallback)
@group(0) @binding(2) var<uniform> params: FinalizeParams;
@group(0) @binding(3) var cutout_tex: texture_2d<f32>; // r = GPU-rasterized cutout mask
@group(0) @binding(4) var clip_tex: texture_2d<f32>;   // r = GPU-rasterized vector clip mask

@vertex
fn vs_fullscreen(@builtin(vertex_index) vertex_index: u32) -> @builtin(position) vec4<f32> {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(positions[vertex_index], 0.0, 1.0);
}

fn sample_blur(coord: vec2<i32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(src_tex));
    if (coord.x < 0 || coord.y < 0 || coord.x >= dims.x || coord.y >= dims.y) {
        return 0.0;
    }
    return textureLoad(src_tex, coord, 0).r * params.opacity_scale.y;
}

fn sample_aux(coord: vec2<i32>) -> vec2<f32> {
    let dims = vec2<i32>(textureDimensions(aux_tex));
    if (coord.x < 0 || coord.y < 0 || coord.x >= dims.x || coord.y >= dims.y) {
        return vec2<f32>(0.0, 0.0);
    }
    return textureLoad(aux_tex, coord, 0).rg;
}

fn sample_r8(tex: texture_2d<f32>, coord: vec2<i32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(tex));
    if (coord.x < 0 || coord.y < 0 || coord.x >= dims.x || coord.y >= dims.y) {
        return 0.0;
    }
    return textureLoad(tex, coord, 0).r;
}

@fragment
fn fs_finalize(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let out_coord = vec2<i32>(floor(pos.xy));
    let src_coord = out_coord - vec2<i32>(params.shift_flags.x, params.shift_flags.y);
    var a = clamp(floor(sample_blur(src_coord) + 0.5), 0.0, 255.0);
    let flags = params.shift_flags.z;
    if ((flags & 4) != 0) {
        let px = params.sweep.y + f32(out_coord.x);
        let f = clamp(params.sweep.x - px, 0.0, 1.0);
        let lit_frac = select(f, 1.0 - f, (flags & 8) != 0);
        let lit = floor(a * lit_frac + 0.5);
        if ((flags & 16) != 0) {
            a = lit;
        } else {
            a = max(a - lit, 0.0);
        }
    }
    if ((flags & 32) != 0) {
        let cutout = floor(sample_r8(cutout_tex, out_coord) * 255.0 + 0.5);
        a = max(a - cutout, 0.0);
    } else if ((flags & 1) != 0) {
        let cutout = floor(sample_aux(out_coord).r * 255.0 + 0.5);
        a = max(a - cutout, 0.0);
    }
    if ((flags & 64) != 0) {
        let px = f32(out_coord.x);
        let py = f32(out_coord.y);
        let cx = clamp(min(params.clip_rect.z - px, 1.0) - max(params.clip_rect.x - px, 0.0), 0.0, 1.0);
        let cy = clamp(min(params.clip_rect.w - py, 1.0) - max(params.clip_rect.y - py, 0.0), 0.0, 1.0);
        let inside = cx * cy;
        let factor = select(inside, 1.0 - inside, (flags & 128) != 0);
        a = floor(a * factor + 0.5);
    } else if ((flags & 256) != 0) {
        let m = floor(sample_r8(clip_tex, out_coord) * 255.0 + 0.5);
        let keep = select(m, 255.0 - m, (flags & 512) != 0);
        a = floor((a * keep + 127.0) / 255.0);
    } else if ((flags & 2) != 0) {
        let clip = floor(sample_aux(out_coord).g * 255.0 + 0.5);
        a = floor((a * clip + 127.0) / 255.0);
    }
    if (params.opacity_scale.x < 0.9999) {
        a = floor(a * params.opacity_scale.x + 0.5);
    }
    a = clamp(a, 0.0, 255.0);
    return vec4<f32>(a / 255.0, 0.0, 0.0, 1.0);
}
