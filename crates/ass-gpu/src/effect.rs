//! GPU blur/shadow/finalize pipeline for [`ass_core::GpuEffectLayer`] layers.

use std::num::NonZeroU64;

use ass_core::GpuEffectLayer;
use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct BlurUniform {
    meta: [u32; 4],
    scalars: [f32; 4],
    weights: [[f32; 4]; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct FinalizeUniform {
    shift_flags: [i32; 4],
    opacity_scale: [f32; 4],
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum BlurOp {
    Be { dir: u32 },
    Gauss { dir: u32, weights: [f32; 13] },
    Box { dir: u32, radius: u32, inv: f32 },
}

fn boxes_for_gauss(sigma: f64) -> [usize; 3] {
    let w_ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let mut wl = w_ideal.floor() as usize;
    if wl.is_multiple_of(2) {
        wl = wl.saturating_sub(1);
    }
    wl = wl.max(1);
    let wu = wl + 2;
    let m_ideal = (12.0 * sigma * sigma - 3.0 * (wl * wl) as f64 - 12.0 * wl as f64 - 9.0)
        / (-4.0 * wl as f64 - 4.0);
    let m = m_ideal.round().clamp(0.0, 3.0) as usize;
    [
        if 0 < m { wl } else { wu },
        if 1 < m { wl } else { wu },
        if 2 < m { wl } else { wu },
    ]
}

fn gaussian_13_weights(sigma: f64) -> [f32; 13] {
    let radius = (3.0 * sigma).ceil() as usize;
    if radius == 0 {
        let mut weights = [0.0f32; 13];
        weights[6] = 1.0;
        return weights;
    }
    let mut kernel = Vec::with_capacity(radius * 2 + 1);
    let mut sum = 0.0f64;
    let inv_2s2 = 1.0 / (2.0 * sigma * sigma);
    for i in -(radius as isize)..=(radius as isize) {
        let x = i as f64;
        let v = (-x * x * inv_2s2).exp();
        kernel.push(v as f32);
        sum += v;
    }
    let inv = (1.0 / sum) as f32;
    for k in &mut kernel {
        *k *= inv;
    }
    let mut weights = [0.0f32; 13];
    for offset in -6i32..=6 {
        let idx = offset + 6;
        let off = offset.unsigned_abs() as usize;
        if off <= radius {
            let kidx = (offset + radius as i32) as usize;
            weights[idx as usize] = kernel[kidx];
        }
    }
    weights
}

fn plan_blur_ops(be: i32, sigma: f32) -> Vec<BlurOp> {
    let mut ops = Vec::new();
    let be = be.clamp(0, 16);
    for _ in 0..be {
        ops.push(BlurOp::Be { dir: 0 });
        ops.push(BlurOp::Be { dir: 1 });
    }
    if sigma.is_finite() && sigma > 0.0 {
        let s = sigma.min(32.0) as f64;
        if s <= 2.0 {
            let weights = gaussian_13_weights(s);
            ops.push(BlurOp::Gauss { dir: 0, weights });
            ops.push(BlurOp::Gauss { dir: 1, weights });
        } else {
            for bw in boxes_for_gauss(s) {
                let r = (bw - 1) / 2;
                if r == 0 {
                    continue;
                }
                let inv = 1.0 / (2 * r + 1) as f32;
                ops.push(BlurOp::Box {
                    dir: 0,
                    radius: r as u32,
                    inv,
                });
                ops.push(BlurOp::Box {
                    dir: 1,
                    radius: r as u32,
                    inv,
                });
            }
        }
    }
    ops
}

fn blur_uniform(op: BlurOp, src_is_unorm: bool) -> BlurUniform {
    let src_scale = if src_is_unorm { 255.0 } else { 1.0 };
    match op {
        BlurOp::Be { dir } => BlurUniform {
            meta: [dir, 0, 0, 0],
            scalars: [0.0, src_scale, 0.0, 0.0],
            weights: [[0.0; 4]; 4],
        },
        BlurOp::Gauss { dir, weights } => {
            let mut w = [[0.0f32; 4]; 4];
            for (i, value) in weights.iter().enumerate() {
                w[i / 4][i % 4] = *value;
            }
            BlurUniform {
                meta: [dir, 1, 0, 0],
                scalars: [0.0, src_scale, 0.0, 0.0],
                weights: w,
            }
        }
        BlurOp::Box { dir, radius, inv } => BlurUniform {
            meta: [dir, 2, radius, 0],
            scalars: [0.0, src_scale, inv, 0.0],
            weights: [[0.0; 4]; 4],
        },
    }
}

fn align_up_u64(value: u64, alignment: u64) -> u64 {
    debug_assert!(alignment.is_power_of_two());
    value.div_ceil(alignment) * alignment
}

fn align_up_u32(value: u32, alignment: u32) -> u32 {
    debug_assert!(alignment.is_power_of_two());
    value.div_ceil(alignment) * alignment
}

pub(crate) struct EffectEngine {
    blur_layout: wgpu::BindGroupLayout,
    blur_gauss_pipeline: wgpu::RenderPipeline,
    blur_box_pipeline: wgpu::RenderPipeline,
    blur_be_pipeline: wgpu::RenderPipeline,
    finalize_layout: wgpu::BindGroupLayout,
    finalize_pipeline: wgpu::RenderPipeline,
    dummy_aux_view: wgpu::TextureView,
}

pub(crate) struct EffectOutput {
    pub(crate) composite_bind_group: wgpu::BindGroup,
    #[allow(dead_code)]
    keepalive_views: Vec<wgpu::TextureView>,
    #[allow(dead_code)]
    keepalive_bind_groups: Vec<wgpu::BindGroup>,
    #[allow(dead_code)]
    keepalive_buffers: Vec<wgpu::Buffer>,
}

impl EffectEngine {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ass-gpu-effect-blur-shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!("blur.wgsl"))),
        });
        let finalize_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ass-gpu-effect-finalize-shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "finalize.wgsl"
            ))),
        });

        let blur_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("ass-gpu-effect-blur-layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(
                                std::mem::size_of::<BlurUniform>() as u64
                            ),
                        },
                        count: None,
                    },
                ],
            });
        let finalize_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ass-gpu-effect-finalize-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<FinalizeUniform>() as u64
                        ),
                    },
                    count: None,
                },
            ],
        });

        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ass-gpu-effect-blur-pipeline-layout"),
            bind_group_layouts: &[Some(&blur_layout)],
            immediate_size: 0,
        });
        let finalize_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("ass-gpu-effect-finalize-pipeline-layout"),
                bind_group_layouts: &[Some(&finalize_layout)],
                immediate_size: 0,
            });

        let make_pipeline = |shader: &wgpu::ShaderModule,
                             entry: &'static str,
                             layout: &wgpu::PipelineLayout,
                             format: wgpu::TextureFormat,
                             label: &'static str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_fullscreen"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };

        let blur_gauss_pipeline = make_pipeline(
            &blur_shader,
            "fs_gauss",
            &blur_pipeline_layout,
            wgpu::TextureFormat::Rgba16Float,
            "ass-gpu-effect-gauss-pipeline",
        );
        let blur_box_pipeline = make_pipeline(
            &blur_shader,
            "fs_box",
            &blur_pipeline_layout,
            wgpu::TextureFormat::Rgba16Float,
            "ass-gpu-effect-box-pipeline",
        );
        let blur_be_pipeline = make_pipeline(
            &blur_shader,
            "fs_be",
            &blur_pipeline_layout,
            wgpu::TextureFormat::Rgba16Float,
            "ass-gpu-effect-be-pipeline",
        );
        let finalize_pipeline = make_pipeline(
            &finalize_shader,
            "fs_finalize",
            &finalize_pipeline_layout,
            wgpu::TextureFormat::R8Unorm,
            "ass-gpu-effect-finalize-pipeline",
        );

        let dummy_aux = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ass-gpu-effect-dummy-aux"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
        });
        let dummy_aux_view = dummy_aux.create_view(&wgpu::TextureViewDescriptor {
            label: Some("ass-gpu-effect-dummy-aux-view"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });

        Self {
            blur_layout,
            blur_gauss_pipeline,
            blur_box_pipeline,
            blur_be_pipeline,
            finalize_layout,
            finalize_pipeline,
            dummy_aux_view,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn process(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        composite_layout: &wgpu::BindGroupLayout,
        composite_sampler: &wgpu::Sampler,
        layer: &GpuEffectLayer,
    ) -> EffectOutput {
        let w = layer.w;
        let h = layer.h;
        let ops = plan_blur_ops(layer.blur_be, layer.blur_sigma);

        let source_tex = create_effect_texture(
            device,
            "ass-gpu-effect-source",
            w,
            h,
            wgpu::TextureFormat::R8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let source_view =
            source_tex.create_view(&composite_view_desc("ass-gpu-effect-source-view"));
        write_r8(queue, &source_tex, layer);

        let has_cutout = layer.cutout.is_some();
        let has_clip = layer.clip.is_some();
        let aux_view = if has_cutout || has_clip {
            let aux_tex = create_effect_texture(
                device,
                "ass-gpu-effect-aux",
                w,
                h,
                wgpu::TextureFormat::Rg8Unorm,
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            );
            write_aux(queue, &aux_tex, layer);
            Some(aux_tex.create_view(&composite_view_desc("ass-gpu-effect-aux-view")))
        } else {
            None
        };

        let align = device.limits().min_uniform_buffer_offset_alignment.max(1) as u64;
        let uniform_stride = align_up_u64(std::mem::size_of::<BlurUniform>() as u64, align);
        let uniform_size = uniform_stride * (ops.len() as u64 + 1);
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ass-gpu-effect-uniforms"),
            size: uniform_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut uniform_data = vec![0u8; uniform_size as usize];
        for (index, &op) in ops.iter().enumerate() {
            let uniform = blur_uniform(op, index == 0);
            let offset = index as u64 * uniform_stride;
            let bytes = bytemuck::bytes_of(&uniform);
            uniform_data[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
        }
        let flags = i32::from(has_cutout) | (i32::from(has_clip) << 1);
        let finalize_uniform = FinalizeUniform {
            shift_flags: [layer.offset_x, layer.offset_y, flags, 0],
            opacity_scale: [
                layer.opacity,
                if ops.is_empty() { 255.0 } else { 1.0 },
                0.0,
                0.0,
            ],
        };
        {
            let offset = ops.len() as u64 * uniform_stride;
            let bytes = bytemuck::bytes_of(&finalize_uniform);
            uniform_data[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
        }
        queue.write_buffer(&uniform_buffer, 0, &uniform_data);

        let mut ping_a_view = None;
        let mut ping_b_view = None;
        let mut blur_bind_groups = Vec::with_capacity(ops.len());
        if !ops.is_empty() {
            let a = create_effect_texture(
                device,
                "ass-gpu-effect-ping-a",
                w,
                h,
                wgpu::TextureFormat::Rgba16Float,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
            let b = create_effect_texture(
                device,
                "ass-gpu-effect-ping-b",
                w,
                h,
                wgpu::TextureFormat::Rgba16Float,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
            let a_view = a.create_view(&composite_view_desc("ass-gpu-effect-ping-a-view"));
            let b_view = b.create_view(&composite_view_desc("ass-gpu-effect-ping-b-view"));
            let blur_size = wgpu::BufferSize::new(std::mem::size_of::<BlurUniform>() as u64);
            for (index, &op) in ops.iter().enumerate() {
                let input_view: &wgpu::TextureView = if index == 0 {
                    &source_view
                } else if index % 2 == 1 {
                    &a_view
                } else {
                    &b_view
                };
                let target_view: &wgpu::TextureView =
                    if index % 2 == 0 { &a_view } else { &b_view };
                let pipeline = match op {
                    BlurOp::Be { .. } => &self.blur_be_pipeline,
                    BlurOp::Gauss { .. } => &self.blur_gauss_pipeline,
                    BlurOp::Box { .. } => &self.blur_box_pipeline,
                };
                let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("ass-gpu-effect-blur-bind-group"),
                    layout: &self.blur_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(input_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &uniform_buffer,
                                offset: index as u64 * uniform_stride,
                                size: blur_size,
                            }),
                        },
                    ],
                });
                record_fullscreen_pass(
                    encoder,
                    "ass-gpu-effect-blur-pass",
                    target_view,
                    pipeline,
                    &bind_group,
                );
                blur_bind_groups.push(bind_group);
            }
            drop(a);
            drop(b);
            ping_a_view = Some(a_view);
            ping_b_view = Some(b_view);
        }

        let final_source_view: &wgpu::TextureView = if ops.is_empty() {
            &source_view
        } else if ops.len() % 2 == 1 {
            ping_a_view.as_ref().expect("ping a exists")
        } else {
            ping_b_view.as_ref().expect("ping b exists")
        };
        let aux_binding: &wgpu::TextureView = aux_view.as_ref().unwrap_or(&self.dummy_aux_view);
        let final_tex = create_effect_texture(
            device,
            "ass-gpu-effect-final",
            w,
            h,
            wgpu::TextureFormat::R8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let final_view = final_tex.create_view(&composite_view_desc("ass-gpu-effect-final-view"));
        let finalize_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ass-gpu-effect-finalize-bind-group"),
            layout: &self.finalize_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(final_source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(aux_binding),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniform_buffer,
                        offset: ops.len() as u64 * uniform_stride,
                        size: wgpu::BufferSize::new(std::mem::size_of::<FinalizeUniform>() as u64),
                    }),
                },
            ],
        });
        record_fullscreen_pass(
            encoder,
            "ass-gpu-effect-finalize-pass",
            &final_view,
            &self.finalize_pipeline,
            &finalize_bind_group,
        );

        let composite_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ass-gpu-effect-composite-bind-group"),
            layout: composite_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&final_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(composite_sampler),
                },
            ],
        });

        let mut keepalive_views = vec![source_view, final_view];
        if let Some(view) = aux_view {
            keepalive_views.push(view);
        }
        if let Some(view) = ping_a_view {
            keepalive_views.push(view);
        }
        if let Some(view) = ping_b_view {
            keepalive_views.push(view);
        }
        let mut keepalive_bind_groups = blur_bind_groups;
        keepalive_bind_groups.push(finalize_bind_group);
        EffectOutput {
            composite_bind_group,
            keepalive_views,
            keepalive_bind_groups,
            keepalive_buffers: vec![uniform_buffer],
        }
    }
}

fn create_effect_texture(
    device: &wgpu::Device,
    label: &'static str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
    })
}

fn composite_view_desc(label: &'static str) -> wgpu::TextureViewDescriptor<'static> {
    wgpu::TextureViewDescriptor {
        label: Some(label),
        dimension: Some(wgpu::TextureViewDimension::D2),
        ..Default::default()
    }
}

fn record_fullscreen_pass(
    encoder: &mut wgpu::CommandEncoder,
    label: &'static str,
    target_view: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    bind_group: &wgpu::BindGroup,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, &[]);
    pass.draw(0..3, 0..1);
}

fn write_r8(queue: &wgpu::Queue, texture: &wgpu::Texture, layer: &GpuEffectLayer) {
    let padded_width = align_up_u32(layer.w, super::COPY_BYTES_PER_ROW_ALIGNMENT);
    let mut data = vec![0u8; padded_width as usize * layer.h as usize];
    let src_width = layer.w as usize;
    for row in 0..layer.h as usize {
        let src = row * layer.stride;
        let dst = row * padded_width as usize;
        data[dst..dst + src_width].copy_from_slice(&layer.alpha[src..src + src_width]);
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(padded_width),
            rows_per_image: Some(layer.h),
        },
        wgpu::Extent3d {
            width: layer.w,
            height: layer.h,
            depth_or_array_layers: 1,
        },
    );
}

fn write_aux(queue: &wgpu::Queue, texture: &wgpu::Texture, layer: &GpuEffectLayer) {
    let row_bytes = layer.w * 2;
    let padded_bytes = align_up_u32(row_bytes, super::COPY_BYTES_PER_ROW_ALIGNMENT);
    let mut data = vec![0u8; padded_bytes as usize * layer.h as usize];
    for row in 0..layer.h as usize {
        let src_row = row * layer.stride;
        let dst_row = row * padded_bytes as usize;
        for col in 0..layer.w as usize {
            let cutout = layer.cutout.as_ref().map_or(0, |buf| buf[src_row + col]);
            let clip = layer.clip.as_ref().map_or(0, |buf| buf[src_row + col]);
            data[dst_row + col * 2] = cutout;
            data[dst_row + col * 2 + 1] = clip;
        }
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(padded_bytes),
            rows_per_image: Some(layer.h),
        },
        wgpu::Extent3d {
            width: layer.w,
            height: layer.h,
            depth_or_array_layers: 1,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_plan_matches_cpu_dispatch() {
        assert!(plan_blur_ops(0, 0.0).is_empty());
        let be2 = plan_blur_ops(2, 0.0);
        assert_eq!(be2.len(), 4);
        assert!(matches!(be2[0], BlurOp::Be { dir: 0 }));
        assert!(matches!(be2[1], BlurOp::Be { dir: 1 }));

        let gauss = plan_blur_ops(0, 1.5);
        assert_eq!(gauss.len(), 2);
        assert!(matches!(gauss[0], BlurOp::Gauss { dir: 0, .. }));

        let boxed = plan_blur_ops(0, 6.0);
        assert_eq!(boxed.len(), 6);
        assert!(matches!(boxed[0], BlurOp::Box { dir: 0, .. }));
        assert!(matches!(boxed[1], BlurOp::Box { dir: 1, .. }));
    }
}
