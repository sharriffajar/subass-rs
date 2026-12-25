//! GPU blur/shadow/finalize pipeline for [`subrs_core::GpuEffectLayer`] layers.

use std::num::NonZeroU64;

use subrs_core::GpuEffectLayer;
use bytemuck::{Pod, Zeroable};

use crate::vector::VectorFillRasterizer;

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
    sweep: [f32; 4],
    clip_rect: [f32; 4],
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

struct SlotTexture {
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// Reusable per-effect GPU resources.
///
/// A slot is exclusive to one effect within a frame (uploads happen before the
/// command buffer is submitted), and is reused by the same effect index on later
/// frames. Intermediate bind groups are invalidated only when sizes, auxiliary
/// inputs, operation count, or the uniform buffer backing them change.
type FinalizeBindKey = (usize, usize, u64, usize, u64, usize, u64, usize, u64);

#[derive(Default)]
struct EffectSlot {
    source: Option<SlotTexture>,
    source_gen: u64,
    cutout_tex: Option<SlotTexture>,
    cutout_gen: u64,
    clip_tex: Option<SlotTexture>,
    clip_gen: u64,
    aux: Option<SlotTexture>,
    aux_gen: u64,
    ping_a: Option<SlotTexture>,
    ping_b: Option<SlotTexture>,
    final_tex: Option<SlotTexture>,
    composite_bind_group: Option<wgpu::BindGroup>,
    uniform_buffer: Option<wgpu::Buffer>,
    uniform_capacity: u64,
    blur_bind_groups: Vec<wgpu::BindGroup>,
    blur_bind_key: Option<(usize, usize, u64)>,
    finalize_bind_group: Option<wgpu::BindGroup>,
    finalize_bind_key: Option<FinalizeBindKey>,
}

impl EffectSlot {
    fn invalidate_intermediate_bind_groups(&mut self) {
        self.blur_bind_groups.clear();
        self.blur_bind_key = None;
        self.finalize_bind_group = None;
        self.finalize_bind_key = None;
    }
}

pub(crate) type SourceOwnerEntry = (u32, u32, usize, Option<[u32; 2]>, usize);
type CutoutOwnerEntry = (u32, u32, usize, usize);
type ClipOwnerEntry = (u32, u32, usize, usize);

pub(crate) struct EffectEngine {
    blur_layout: wgpu::BindGroupLayout,
    blur_gauss_pipeline: wgpu::RenderPipeline,
    blur_box_pipeline: wgpu::RenderPipeline,
    blur_be_pipeline: wgpu::RenderPipeline,
    finalize_layout: wgpu::BindGroupLayout,
    finalize_pipeline: wgpu::RenderPipeline,
    dummy_aux_view: wgpu::TextureView,
    uniform_align: u64,
    slots: Vec<EffectSlot>,
    scratch_r8: Vec<u8>,
    scratch_aux: Vec<u8>,
    scratch_uniform: Vec<u8>,
    /// Per-frame `(w, h, cutout_ptr, clip_ptr, owner_slot)` for deduplicating shared `aux` uploads.
    frame_aux_owners: Vec<(u32, u32, usize, usize, usize)>,
    /// Per-frame `(w, h, segs_ptr, stroke_bits, owner_slot)` for deduplicating vector `source` passes.
    frame_source_owners: Vec<SourceOwnerEntry>,
    /// Per-frame `(w, h, cutout_segs_ptr, owner_slot)` for deduplicating GPU `cutout` passes.
    frame_cutout_owners: Vec<CutoutOwnerEntry>,
    /// Per-frame `(w, h, clip_segs_ptr, owner_slot)` for deduplicating GPU vector `clip` passes.
    frame_clip_owners: Vec<ClipOwnerEntry>,
    vector: VectorFillRasterizer,
}

impl EffectEngine {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("subrs-gpu-effect-blur-shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!("blur.wgsl"))),
        });
        let finalize_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("subrs-gpu-effect-finalize-shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "finalize.wgsl"
            ))),
        });

        let blur_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("subrs-gpu-effect-blur-layout"),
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
            label: Some("subrs-gpu-effect-finalize-layout"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("subrs-gpu-effect-blur-pipeline-layout"),
            bind_group_layouts: &[Some(&blur_layout)],
            immediate_size: 0,
        });
        let finalize_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("subrs-gpu-effect-finalize-pipeline-layout"),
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
            "subrs-gpu-effect-gauss-pipeline",
        );
        let blur_box_pipeline = make_pipeline(
            &blur_shader,
            "fs_box",
            &blur_pipeline_layout,
            wgpu::TextureFormat::Rgba16Float,
            "subrs-gpu-effect-box-pipeline",
        );
        let blur_be_pipeline = make_pipeline(
            &blur_shader,
            "fs_be",
            &blur_pipeline_layout,
            wgpu::TextureFormat::Rgba16Float,
            "subrs-gpu-effect-be-pipeline",
        );
        let finalize_pipeline = make_pipeline(
            &finalize_shader,
            "fs_finalize",
            &finalize_pipeline_layout,
            wgpu::TextureFormat::R8Unorm,
            "subrs-gpu-effect-finalize-pipeline",
        );

        let dummy_aux = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("subrs-gpu-effect-dummy-aux"),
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
            label: Some("subrs-gpu-effect-dummy-aux-view"),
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
            uniform_align: u64::from(device.limits().min_uniform_buffer_offset_alignment.max(1)),
            slots: Vec::new(),
            scratch_r8: Vec::new(),
            scratch_aux: Vec::new(),
            scratch_uniform: Vec::new(),
            frame_aux_owners: Vec::new(),
            frame_source_owners: Vec::new(),
            frame_cutout_owners: Vec::new(),
            frame_clip_owners: Vec::new(),
            vector: VectorFillRasterizer::new(device),
        }
    }

    pub(crate) fn begin_frame(&mut self) {
        self.frame_aux_owners.clear();
        self.frame_source_owners.clear();
        self.frame_cutout_owners.clear();
        self.frame_clip_owners.clear();
    }

    pub(crate) fn composite_bind_group(&self, slot_index: usize) -> &wgpu::BindGroup {
        self.slots[slot_index]
            .composite_bind_group
            .as_ref()
            .expect("effect slot has been processed")
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn process(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        composite_layout: &wgpu::BindGroupLayout,
        composite_sampler: &wgpu::Sampler,
        slot_index: usize,
        layer: &GpuEffectLayer,
    ) {
        let EffectEngine {
            blur_layout,
            blur_gauss_pipeline,
            blur_box_pipeline,
            blur_be_pipeline,
            finalize_layout,
            finalize_pipeline,
            dummy_aux_view,
            uniform_align,
            slots,
            scratch_r8,
            scratch_aux,
            scratch_uniform,
            frame_aux_owners,
            frame_source_owners,
            frame_cutout_owners,
            frame_clip_owners,
            vector,
        } = self;
        let w = layer.w;
        let h = layer.h;
        let ops = plan_blur_ops(layer.blur_be, layer.blur_sigma);
        let has_cutout = layer.cutout.is_some();
        let has_clip = layer.clip.is_some();
        let has_aux = has_cutout || has_clip;
        let cutout_addr = layer
            .cutout
            .as_ref()
            .map_or(0, |a| std::sync::Arc::as_ptr(a) as usize);
        let clip_addr = layer
            .clip
            .as_ref()
            .map_or(0, |a| std::sync::Arc::as_ptr(a) as usize);
        let shared_aux_owner = if has_aux {
            frame_aux_owners
                .iter()
                .find(|&&(ow, oh, oc, ol, _)| {
                    ow == w && oh == h && oc == cutout_addr && ol == clip_addr
                })
                .map(|&(_, _, _, _, owner)| owner)
        } else {
            None
        };
        let stroke_bits = layer.source_stroke.map(|[x, y]| [x.to_bits(), y.to_bits()]);
        let segs_addr = layer
            .source_segments
            .as_ref()
            .map_or(0, |a| std::sync::Arc::as_ptr(a) as usize);
        let shared_source_owner = if segs_addr != 0 {
            frame_source_owners
                .iter()
                .find(|&&(ow, oh, os, ost, _)| {
                    ow == w && oh == h && os == segs_addr && ost == stroke_bits
                })
                .map(|&(_, _, _, _, owner)| owner)
        } else {
            None
        };
        let cutout_segs_addr = layer
            .cutout_segments
            .as_ref()
            .map_or(0, |a| std::sync::Arc::as_ptr(a) as usize);
        let shared_cutout_owner = if cutout_segs_addr != 0 {
            frame_cutout_owners
                .iter()
                .find(|&&(ow, oh, oc, _)| ow == w && oh == h && oc == cutout_segs_addr)
                .map(|&(_, _, _, owner)| owner)
        } else {
            None
        };
        let clip_segs_addr = layer
            .clip_segments
            .as_ref()
            .map_or(0, |a| std::sync::Arc::as_ptr(a) as usize);
        let shared_clip_owner = if clip_segs_addr != 0 {
            frame_clip_owners
                .iter()
                .find(|&&(ow, oh, oc, _)| ow == w && oh == h && oc == clip_segs_addr)
                .map(|&(_, _, _, owner)| owner)
        } else {
            None
        };

        while slots.len() <= slot_index {
            slots.push(EffectSlot::default());
        }
        let slot = &mut slots[slot_index];

        let mut intermediates_changed = false;
        let source_owner_slot = if let Some(owner) = shared_source_owner {
            owner
        } else {
            let source_recreated = ensure_slot_texture(
                device,
                &mut slot.source,
                "subrs-gpu-effect-source",
                w,
                h,
                wgpu::TextureFormat::R8Unorm,
                wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
            );
            if source_recreated {
                slot.source_gen = slot.source_gen.wrapping_add(1);
                intermediates_changed = true;
            }
            if let Some(segs) = layer.source_segments.as_deref() {
                let source_view = &slot.source.as_ref().expect("source texture").view;
                let _ = vector.record_into_view_slot(
                    device,
                    queue,
                    encoder,
                    slot_index * 3,
                    source_view,
                    w,
                    h,
                    segs,
                    layer.source_stroke,
                );
                frame_source_owners.push((w, h, segs_addr, stroke_bits, slot_index));
            } else {
                write_r8_into(
                    queue,
                    scratch_r8,
                    &slot.source.as_ref().expect("source texture").texture,
                    layer,
                );
            }
            slot_index
        };

        let cutout_owner_slot = if let Some(owner) = shared_cutout_owner {
            owner
        } else if let Some(segs) = layer.cutout_segments.as_deref() {
            let cutout_recreated = ensure_slot_texture(
                device,
                &mut slot.cutout_tex,
                "subrs-gpu-effect-cutout",
                w,
                h,
                wgpu::TextureFormat::R8Unorm,
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            );
            if cutout_recreated {
                slot.cutout_gen = slot.cutout_gen.wrapping_add(1);
                intermediates_changed = true;
            }
            let cutout_view = &slot.cutout_tex.as_ref().expect("cutout texture").view;
            let _ = vector.record_into_view_slot(
                device,
                queue,
                encoder,
                slot_index * 3 + 1,
                cutout_view,
                w,
                h,
                segs,
                None,
            );
            frame_cutout_owners.push((w, h, cutout_segs_addr, slot_index));
            slot_index
        } else {
            usize::MAX
        };

        let clip_owner_slot = if let Some(owner) = shared_clip_owner {
            owner
        } else if let Some(segs) = layer.clip_segments.as_deref() {
            let clip_recreated = ensure_slot_texture(
                device,
                &mut slot.clip_tex,
                "subrs-gpu-effect-clip",
                w,
                h,
                wgpu::TextureFormat::R8Unorm,
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            );
            if clip_recreated {
                slot.clip_gen = slot.clip_gen.wrapping_add(1);
                intermediates_changed = true;
            }
            let clip_view = &slot.clip_tex.as_ref().expect("clip texture").view;
            let _ = vector.record_into_view_slot(
                device,
                queue,
                encoder,
                slot_index * 3 + 2,
                clip_view,
                w,
                h,
                segs,
                None,
            );
            frame_clip_owners.push((w, h, clip_segs_addr, slot_index));
            slot_index
        } else {
            usize::MAX
        };

        let aux_owner_slot = if let Some(owner) = shared_aux_owner {
            debug_assert!(owner < slot_index);
            owner
        } else if has_aux {
            let aux_recreated = ensure_slot_texture(
                device,
                &mut slot.aux,
                "subrs-gpu-effect-aux",
                w,
                h,
                wgpu::TextureFormat::Rg8Unorm,
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            );
            if aux_recreated {
                slot.aux_gen = slot.aux_gen.wrapping_add(1);
                intermediates_changed = true;
            }
            write_aux_into(
                queue,
                scratch_aux,
                &slot.aux.as_ref().expect("aux texture").texture,
                layer,
            );
            frame_aux_owners.push((w, h, cutout_addr, clip_addr, slot_index));
            slot_index
        } else {
            usize::MAX
        };

        if !ops.is_empty() {
            intermediates_changed |= ensure_slot_texture(
                device,
                &mut slot.ping_a,
                "subrs-gpu-effect-ping-a",
                w,
                h,
                wgpu::TextureFormat::Rgba16Float,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
            intermediates_changed |= ensure_slot_texture(
                device,
                &mut slot.ping_b,
                "subrs-gpu-effect-ping-b",
                w,
                h,
                wgpu::TextureFormat::Rgba16Float,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
        }

        let uniform_stride =
            align_up_u64(std::mem::size_of::<BlurUniform>() as u64, *uniform_align);
        let uniform_size = uniform_stride * (ops.len() as u64 + 1);
        intermediates_changed |= ensure_uniform_buffer(device, slot, uniform_size);
        if intermediates_changed {
            slot.invalidate_intermediate_bind_groups();
        }

        let final_recreated = ensure_slot_texture(
            device,
            &mut slot.final_tex,
            "subrs-gpu-effect-final",
            w,
            h,
            wgpu::TextureFormat::R8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        if final_recreated || slot.composite_bind_group.is_none() {
            let final_view = &slot.final_tex.as_ref().expect("final texture").view;
            slot.composite_bind_group =
                Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("subrs-gpu-effect-composite-bind-group"),
                    layout: composite_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(final_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(composite_sampler),
                        },
                    ],
                }));
        }

        if scratch_uniform.len() < uniform_size as usize {
            scratch_uniform.resize(uniform_size as usize, 0);
        }
        for (index, &op) in ops.iter().enumerate() {
            let uniform = blur_uniform(op, index == 0);
            let offset = index as u64 * uniform_stride;
            let bytes = bytemuck::bytes_of(&uniform);
            scratch_uniform[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
        }
        let sweep = layer.sweep;
        let has_gpu_cutout = layer.cutout_segments.is_some();
        let has_gpu_clip = layer.clip_segments.is_some();
        let mut flags = i32::from(has_cutout) | (i32::from(has_clip) << 1);
        if let Some(sweep) = sweep {
            flags |= 4;
            if sweep.rtl {
                flags |= 8;
            }
            if sweep.primary {
                flags |= 16;
            }
        }
        if has_gpu_cutout {
            flags |= 32;
        }
        let clip_rect = if let Some(r) = layer.clip_rect {
            flags |= 64;
            if r.inverse {
                flags |= 128;
            }
            [r.left, r.top, r.right, r.bottom]
        } else {
            [0.0; 4]
        };
        if has_gpu_clip {
            flags |= 256;
            if layer.clip_inverse {
                flags |= 512;
            }
        }
        let finalize_uniform = FinalizeUniform {
            shift_flags: [layer.offset_x, layer.offset_y, flags, 0],
            opacity_scale: [
                layer.opacity,
                if ops.is_empty() { 255.0 } else { 1.0 },
                0.0,
                0.0,
            ],
            sweep: [sweep.map_or(0.0, |s| s.split_x), layer.x as f32, 0.0, 0.0],
            clip_rect,
        };
        {
            let offset = ops.len() as u64 * uniform_stride;
            let bytes = bytemuck::bytes_of(&finalize_uniform);
            scratch_uniform[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
        }
        {
            let uniform_buffer = slot.uniform_buffer.as_ref().expect("uniform buffer");
            queue.write_buffer(uniform_buffer, 0, &scratch_uniform[..uniform_size as usize]);
        }

        let source_owner_gen = slots[source_owner_slot].source_gen;
        let blur_key = (ops.len(), source_owner_slot, source_owner_gen);
        if slots[slot_index].blur_bind_key != Some(blur_key) {
            let mut new_bgs = Vec::new();
            if !ops.is_empty() {
                let (source_view, a_view, b_view, uniform_buffer) =
                    if source_owner_slot != slot_index {
                        let (head, tail) = slots.split_at_mut(slot_index);
                        let owner_src = &head[source_owner_slot]
                            .source
                            .as_ref()
                            .expect("owner source texture")
                            .view;
                        let cur = &tail[0];
                        (
                            owner_src,
                            &cur.ping_a.as_ref().expect("ping a texture").view,
                            &cur.ping_b.as_ref().expect("ping b texture").view,
                            cur.uniform_buffer.as_ref().expect("uniform buffer"),
                        )
                    } else {
                        let cur = &slots[slot_index];
                        (
                            &cur.source.as_ref().expect("source texture").view,
                            &cur.ping_a.as_ref().expect("ping a texture").view,
                            &cur.ping_b.as_ref().expect("ping b texture").view,
                            cur.uniform_buffer.as_ref().expect("uniform buffer"),
                        )
                    };
                let blur_size = wgpu::BufferSize::new(std::mem::size_of::<BlurUniform>() as u64);
                for index in 0..ops.len() {
                    let input_view: &wgpu::TextureView = if index == 0 {
                        source_view
                    } else if index % 2 == 1 {
                        a_view
                    } else {
                        b_view
                    };
                    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("subrs-gpu-effect-blur-bind-group"),
                        layout: blur_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(input_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: uniform_buffer,
                                    offset: index as u64 * uniform_stride,
                                    size: blur_size,
                                }),
                            },
                        ],
                    });
                    new_bgs.push(bind_group);
                }
            }
            let cur = &mut slots[slot_index];
            cur.blur_bind_groups = new_bgs;
            cur.blur_bind_key = Some(blur_key);
        }

        for (index, &op) in ops.iter().enumerate() {
            let cur = &slots[slot_index];
            let a_view = &cur.ping_a.as_ref().expect("ping a texture").view;
            let b_view = &cur.ping_b.as_ref().expect("ping b texture").view;
            let target_view = if index % 2 == 0 { a_view } else { b_view };
            let pipeline = match op {
                BlurOp::Be { .. } => &*blur_be_pipeline,
                BlurOp::Gauss { .. } => &*blur_gauss_pipeline,
                BlurOp::Box { .. } => &*blur_box_pipeline,
            };
            record_fullscreen_pass(
                encoder,
                "subrs-gpu-effect-blur-pass",
                target_view,
                pipeline,
                &cur.blur_bind_groups[index],
            );
        }

        let aux_owner_gen = if aux_owner_slot != usize::MAX {
            slots[aux_owner_slot].aux_gen
        } else {
            0
        };
        let cutout_owner_gen = if cutout_owner_slot != usize::MAX {
            slots[cutout_owner_slot].cutout_gen
        } else {
            0
        };
        let clip_owner_gen = if clip_owner_slot != usize::MAX {
            slots[clip_owner_slot].clip_gen
        } else {
            0
        };
        let finalize_key = (
            ops.len(),
            aux_owner_slot,
            aux_owner_gen,
            source_owner_slot,
            source_owner_gen,
            cutout_owner_slot,
            cutout_owner_gen,
            clip_owner_slot,
            clip_owner_gen,
        );
        if slots[slot_index].finalize_bind_key != Some(finalize_key)
            || slots[slot_index].finalize_bind_group.is_none()
        {
            let (head, tail) = slots.split_at_mut(slot_index);
            let cur = &tail[0];
            let final_source_view = if ops.is_empty() {
                if source_owner_slot != slot_index {
                    &head[source_owner_slot]
                        .source
                        .as_ref()
                        .expect("owner source texture")
                        .view
                } else {
                    &cur.source.as_ref().expect("source texture").view
                }
            } else if ops.len() % 2 == 1 {
                &cur.ping_a.as_ref().expect("ping a texture").view
            } else {
                &cur.ping_b.as_ref().expect("ping b texture").view
            };
            let aux_binding: &wgpu::TextureView =
                if aux_owner_slot != usize::MAX && aux_owner_slot != slot_index {
                    &head[aux_owner_slot].aux.as_ref().expect("owner aux").view
                } else if has_aux {
                    &cur.aux.as_ref().expect("aux texture").view
                } else {
                    dummy_aux_view
                };
            let cutout_binding: &wgpu::TextureView =
                if cutout_owner_slot != usize::MAX && cutout_owner_slot != slot_index {
                    &head[cutout_owner_slot]
                        .cutout_tex
                        .as_ref()
                        .expect("owner cutout")
                        .view
                } else if has_gpu_cutout {
                    &cur.cutout_tex.as_ref().expect("cutout texture").view
                } else {
                    dummy_aux_view
                };
            let clip_binding: &wgpu::TextureView =
                if clip_owner_slot != usize::MAX && clip_owner_slot != slot_index {
                    &head[clip_owner_slot]
                        .clip_tex
                        .as_ref()
                        .expect("owner clip")
                        .view
                } else if has_gpu_clip {
                    &cur.clip_tex.as_ref().expect("clip texture").view
                } else {
                    dummy_aux_view
                };
            let uniform_buffer = cur.uniform_buffer.as_ref().expect("uniform buffer");
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("subrs-gpu-effect-finalize-bind-group"),
                layout: finalize_layout,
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
                            buffer: uniform_buffer,
                            offset: ops.len() as u64 * uniform_stride,
                            size: wgpu::BufferSize::new(
                                std::mem::size_of::<FinalizeUniform>() as u64
                            ),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(cutout_binding),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(clip_binding),
                    },
                ],
            });
            slots[slot_index].finalize_bind_group = Some(bind_group);
            slots[slot_index].finalize_bind_key = Some(finalize_key);
        }
        let final_view = &slots[slot_index]
            .final_tex
            .as_ref()
            .expect("final texture")
            .view;
        record_fullscreen_pass(
            encoder,
            "subrs-gpu-effect-finalize-pass",
            final_view,
            finalize_pipeline,
            slots[slot_index]
                .finalize_bind_group
                .as_ref()
                .expect("finalize bind group"),
        );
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

fn ensure_slot_texture(
    device: &wgpu::Device,
    slot: &mut Option<SlotTexture>,
    label: &'static str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> bool {
    if let Some(existing) = slot.as_ref()
        && existing.width == width
        && existing.height == height
    {
        return false;
    }
    let texture = create_effect_texture(device, label, width, height, format, usage);
    let view = texture.create_view(&composite_view_desc(label));
    *slot = Some(SlotTexture {
        width,
        height,
        texture,
        view,
    });
    true
}

fn ensure_uniform_buffer(device: &wgpu::Device, slot: &mut EffectSlot, needed: u64) -> bool {
    if slot.uniform_buffer.is_some() && slot.uniform_capacity >= needed {
        return false;
    }
    let capacity = needed
        .checked_next_power_of_two()
        .unwrap_or(needed)
        .max(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("subrs-gpu-effect-uniforms"),
        size: capacity,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    slot.uniform_buffer = Some(buffer);
    slot.uniform_capacity = capacity;
    true
}

fn write_r8_into(
    queue: &wgpu::Queue,
    data: &mut Vec<u8>,
    texture: &wgpu::Texture,
    layer: &GpuEffectLayer,
) {
    let padded_width = align_up_u32(layer.w, super::COPY_BYTES_PER_ROW_ALIGNMENT);
    let src_width = layer.w as usize;
    let total = padded_width as usize * layer.h as usize;
    let bytes: &[u8] = if layer.stride == padded_width as usize && layer.alpha.len() >= total {
        &layer.alpha[..total]
    } else {
        if data.len() < total {
            data.resize(total, 0);
        }
        for row in 0..layer.h as usize {
            let src = row * layer.stride;
            let dst = row * padded_width as usize;
            data[dst..dst + src_width].copy_from_slice(&layer.alpha[src..src + src_width]);
        }
        &data[..total]
    };
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytes,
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

fn write_aux_into(
    queue: &wgpu::Queue,
    data: &mut Vec<u8>,
    texture: &wgpu::Texture,
    layer: &GpuEffectLayer,
) {
    let w = layer.w as usize;
    let h = layer.h as usize;
    let row_bytes = layer.w * 2;
    let padded_bytes = align_up_u32(row_bytes, super::COPY_BYTES_PER_ROW_ALIGNMENT);
    let padded_u = padded_bytes as usize;
    let total = padded_u * h;
    if data.len() < total {
        data.resize(total, 0);
    }
    match (layer.cutout.as_deref(), layer.clip.as_deref()) {
        (Some(cutout), Some(clip)) => {
            for row in 0..h {
                let src_row = row * layer.stride;
                let dst_row = row * padded_u;
                let c_row = &cutout[src_row..src_row + w];
                let l_row = &clip[src_row..src_row + w];
                let out = &mut data[dst_row..dst_row + w * 2];
                for ((dst, &cut), &clp) in out.as_chunks_mut::<2>().0.iter_mut().zip(c_row).zip(l_row) {
                    dst[0] = cut;
                    dst[1] = clp;
                }
            }
        }
        (Some(cutout), None) => {
            for row in 0..h {
                let src_row = row * layer.stride;
                let dst_row = row * padded_u;
                let c_row = &cutout[src_row..src_row + w];
                let out = &mut data[dst_row..dst_row + w * 2];
                for (dst, &cut) in out.as_chunks_mut::<2>().0.iter_mut().zip(c_row) {
                    dst[0] = cut;
                    dst[1] = 0;
                }
            }
        }
        (None, Some(clip)) => {
            for row in 0..h {
                let src_row = row * layer.stride;
                let dst_row = row * padded_u;
                let l_row = &clip[src_row..src_row + w];
                let out = &mut data[dst_row..dst_row + w * 2];
                for (dst, &clp) in out.as_chunks_mut::<2>().0.iter_mut().zip(l_row) {
                    dst[0] = 0;
                    dst[1] = clp;
                }
            }
        }
        (None, None) => return,
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &data[..total],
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
