struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@group(0) @binding(0) var atlas_tex: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    @location(0) rect: vec4<f32>,
    @location(1) uv_rect: vec4<f32>,
    @location(2) color: vec4<f32>,
) -> VsOut {
    let cx = select(0.0, 1.0, vertex_index == 1u || vertex_index == 4u || vertex_index == 5u);
    let cy = select(0.0, 1.0, vertex_index == 2u || vertex_index == 3u || vertex_index == 5u);
    let ndc = vec2<f32>(
        mix(rect.x, rect.z, cx),
        mix(rect.y, rect.w, cy),
    );
    let uv = vec2<f32>(
        mix(uv_rect.x, uv_rect.z, cx),
        mix(uv_rect.y, uv_rect.w, cy),
    );
    var out: VsOut;
    out.position = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = uv;
    out.color = color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let mask = textureSample(atlas_tex, atlas_sampler, in.uv).r;
    let a = mask * in.color.a;
    return vec4<f32>(in.color.rgb * a, a);
}
