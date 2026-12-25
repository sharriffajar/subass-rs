#![forbid(unsafe_code)]

//! Optional GPU compositing and `wgpu::Texture` export for `subrs-core` layers.
//!
//! The CPU renderer in `subrs-core` remains the source of truth and the default
//! path for `libass.so.9`. This crate is opt-in: it uploads the alpha masks of
//! [`subrs_core::RenderedImage`] layers into an `R8Unorm` atlas, renders them in
//! order with premultiplied alpha blending, and writes to a caller-provided
//! `wgpu::TextureView` or a new `wgpu::Texture`.
//!
//! Supported output formats are [`wgpu::TextureFormat::Rgba8Unorm`] and
//! [`wgpu::TextureFormat::Bgra8Unorm`]. Output pixels are premultiplied RGBA/BGRA
//! in sRGB-encoded byte space, matching the CPU compositor's gamma-space blend.
//! Callers must pass a premultiplied clear color (typically
//! [`wgpu::Color::TRANSPARENT`]).
//!
//! ```no_run
//! use subrs_gpu::GpuCompositor;
//!
//! # fn demo(
//! #     device: &wgpu::Device,
//! #     queue: &wgpu::Queue,
//! #     layers: &[subrs_core::RenderedImage],
//! # ) -> Result<(), subrs_gpu::GpuCompositeError> {
//! let mut compositor = GpuCompositor::new(device, wgpu::TextureFormat::Rgba8Unorm)?;
//! let texture = compositor.render_to_texture(
//!     device,
//!     queue,
//!     1920,
//!     1080,
//!     layers,
//!     wgpu::Color::TRANSPARENT,
//! )?;
//! # let _ = texture;
//! # Ok(())
//! # }
//! ```

mod atlas;
mod effect;
pub mod vector;

pub use vector::VectorFillRasterizer;

use std::borrow::Cow;
use std::fmt;

use subrs_core::{GpuEffectLayer, GpuLayer, RenderedImage};
use bytemuck::{Pod, Zeroable};
use effect::EffectEngine;

const COPY_BYTES_PER_ROW_ALIGNMENT: u32 = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuCompositeError {
    UnsupportedFormat(wgpu::TextureFormat),
    InvalidTargetSize {
        width: u32,
        height: u32,
    },
    TargetTooLarge {
        width: u32,
        height: u32,
        max_dimension: u32,
    },
    InvalidLayer {
        index: usize,
        reason: &'static str,
    },
    LayerTooLarge {
        index: usize,
        width: u32,
        height: u32,
        max_dimension: u32,
    },
}

impl fmt::Display for GpuCompositeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedFormat(format) => {
                write!(f, "unsupported target texture format: {format:?}")
            }
            Self::InvalidTargetSize { width, height } => {
                write!(f, "invalid target size: {width}x{height}")
            }
            Self::TargetTooLarge {
                width,
                height,
                max_dimension,
            } => write!(
                f,
                "target size {width}x{height} exceeds max texture dimension {max_dimension}"
            ),
            Self::InvalidLayer { index, reason } => {
                write!(f, "invalid layer {index}: {reason}")
            }
            Self::LayerTooLarge {
                index,
                width,
                height,
                max_dimension,
            } => write!(
                f,
                "layer {index} ({width}x{height}) exceeds max texture dimension {max_dimension}"
            ),
        }
    }
}

impl std::error::Error for GpuCompositeError {}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Instance {
    rect: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
}

struct PageCache {
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

struct InstanceBuffer {
    buffer: wgpu::Buffer,
    capacity: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceKey {
    Page(usize),
    Effect(usize),
}

struct Batch {
    source: SourceKey,
    start: usize,
    count: u32,
}

enum LayerRef<'a> {
    Image(&'a RenderedImage),
    Effect(&'a GpuEffectLayer),
}

enum ActiveLayer<'a> {
    Image {
        layer: &'a RenderedImage,
        atlas_slot: usize,
    },
    Effect {
        layer: &'a GpuEffectLayer,
    },
}

/// wgpu compositor for `subrs-core` alpha layers.
pub struct GpuCompositor {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pages: Vec<PageCache>,
    instance_buffer: Option<InstanceBuffer>,
    effects: EffectEngine,
}

impl GpuCompositor {
    /// Create a compositor for the given target [`wgpu::TextureFormat`].
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> Result<Self, GpuCompositeError> {
        if !matches!(
            format,
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Bgra8Unorm
        ) {
            return Err(GpuCompositeError::UnsupportedFormat(format));
        }

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("subrs-gpu-composite-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("composite.wgsl"))),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("subrs-gpu-atlas-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("subrs-gpu-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Instance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 0,
                    shader_location: 0,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 16,
                    shader_location: 1,
                },
                wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x4,
                    offset: 32,
                    shader_location: 2,
                },
            ],
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("subrs-gpu-composite-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(vertex_layout)],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("subrs-gpu-atlas-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        Ok(Self {
            format,
            pipeline,
            bind_group_layout,
            sampler,
            pages: Vec::new(),
            instance_buffer: None,
            effects: EffectEngine::new(device),
        })
    }

    /// Target texture format configured at construction time.
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Composite finalized `layers` in order into a caller-provided target view.
    ///
    /// Layers are drawn in slice order, matching `subrs-core`'s
    /// shadow → outline → character ordering. Target pixels are premultiplied
    /// RGBA/BGRA bytes; `clear` is applied before drawing and must therefore
    /// also be premultiplied if non-transparent.
    #[allow(clippy::too_many_arguments)]
    pub fn composite_to_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        layers: &[RenderedImage],
        clear: wgpu::Color,
    ) -> Result<(), GpuCompositeError> {
        let refs: Vec<LayerRef<'_>> = layers.iter().map(LayerRef::Image).collect();
        self.composite_refs_to_view(device, queue, target_view, width, height, &refs, clear)
    }

    /// Composite GPU-ready `layers` (images plus deferred blur/shadow effects) in order.
    ///
    /// `GpuLayer::Effect` layers are processed first by the blur/shadow compute
    /// pipeline, then composited in global layer order with any `GpuLayer::Image`
    /// layers. Target pixels are premultiplied RGBA/BGRA bytes in the same
    /// gamma-encoded space as the CPU compositor.
    #[allow(clippy::too_many_arguments)]
    pub fn composite_frame_to_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        layers: &[GpuLayer],
        clear: wgpu::Color,
    ) -> Result<(), GpuCompositeError> {
        let refs: Vec<LayerRef<'_>> = layers
            .iter()
            .map(|layer| match layer {
                GpuLayer::Image(image) => LayerRef::Image(image),
                GpuLayer::Effect(effect) => LayerRef::Effect(effect),
            })
            .collect();
        self.composite_refs_to_view(device, queue, target_view, width, height, &refs, clear)
    }

    #[allow(clippy::too_many_arguments)]
    fn composite_refs_to_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        layers: &[LayerRef<'_>],
        clear: wgpu::Color,
    ) -> Result<(), GpuCompositeError> {
        if width == 0 || height == 0 {
            return Err(GpuCompositeError::InvalidTargetSize { width, height });
        }
        let max_dimension = device.limits().max_texture_dimension_2d;
        if width > max_dimension || height > max_dimension {
            return Err(GpuCompositeError::TargetTooLarge {
                width,
                height,
                max_dimension,
            });
        }

        let mut active: Vec<ActiveLayer<'_>> = Vec::new();
        let mut image_sizes: Vec<(u32, u32)> = Vec::new();
        let mut image_original_indices: Vec<usize> = Vec::new();
        for (index, layer) in layers.iter().enumerate() {
            match layer {
                LayerRef::Image(image) => {
                    if image.w == 0 || image.h == 0 {
                        continue;
                    }
                    if image.stride < image.w as usize {
                        return Err(GpuCompositeError::InvalidLayer {
                            index,
                            reason: "stride is smaller than width",
                        });
                    }
                    let needed = image.stride.checked_mul(image.h as usize).ok_or(
                        GpuCompositeError::InvalidLayer {
                            index,
                            reason: "alpha buffer size overflows",
                        },
                    )?;
                    if image.alpha.len() < needed {
                        return Err(GpuCompositeError::InvalidLayer {
                            index,
                            reason: "alpha buffer is shorter than stride * height",
                        });
                    }

                    let x0 = image.x as i64;
                    let y0 = image.y as i64;
                    let x1 = x0 + image.w as i64;
                    let y1 = y0 + image.h as i64;
                    if x1 <= 0 || y1 <= 0 || x0 >= width as i64 || y0 >= height as i64 {
                        continue;
                    }
                    if (image.color & 0xFF) >= 0xFF {
                        continue;
                    }
                    let atlas_slot = image_sizes.len();
                    image_sizes.push((image.w, image.h));
                    image_original_indices.push(index);
                    active.push(ActiveLayer::Image {
                        layer: image,
                        atlas_slot,
                    });
                }
                LayerRef::Effect(effect) => {
                    if effect.w == 0 || effect.h == 0 {
                        continue;
                    }
                    if effect.stride < effect.w as usize {
                        return Err(GpuCompositeError::InvalidLayer {
                            index,
                            reason: "stride is smaller than width",
                        });
                    }
                    let needed = effect.stride.checked_mul(effect.h as usize).ok_or(
                        GpuCompositeError::InvalidLayer {
                            index,
                            reason: "alpha buffer size overflows",
                        },
                    )?;
                    if effect.source_segments.is_none() && effect.alpha.len() < needed {
                        return Err(GpuCompositeError::InvalidLayer {
                            index,
                            reason: "alpha buffer is shorter than stride * height",
                        });
                    }
                    if effect
                        .cutout
                        .as_ref()
                        .is_some_and(|cutout| cutout.len() < needed)
                    {
                        return Err(GpuCompositeError::InvalidLayer {
                            index,
                            reason: "cutout buffer is shorter than stride * height",
                        });
                    }
                    if effect.clip.as_ref().is_some_and(|clip| clip.len() < needed) {
                        return Err(GpuCompositeError::InvalidLayer {
                            index,
                            reason: "clip buffer is shorter than stride * height",
                        });
                    }

                    let x0 = effect.x as i64;
                    let y0 = effect.y as i64;
                    let x1 = x0 + effect.w as i64;
                    let y1 = y0 + effect.h as i64;
                    if x1 <= 0 || y1 <= 0 || x0 >= width as i64 || y0 >= height as i64 {
                        continue;
                    }
                    if (effect.color & 0xFF) >= 0xFF {
                        continue;
                    }
                    if effect.w > max_dimension || effect.h > max_dimension {
                        return Err(GpuCompositeError::LayerTooLarge {
                            index,
                            width: effect.w,
                            height: effect.h,
                            max_dimension,
                        });
                    }
                    active.push(ActiveLayer::Effect { layer: effect });
                }
            }
        }

        let plan = atlas::pack_layers(&image_sizes, max_dimension).map_err(|err| match err {
            atlas::PackError::LayerTooLarge {
                index,
                width,
                height,
                max_dimension,
            } => GpuCompositeError::LayerTooLarge {
                index: image_original_indices[index],
                width,
                height,
                max_dimension,
            },
        })?;

        for (page_index, page_plan) in plan.pages.iter().enumerate() {
            let needs_recreate = match self.pages.get(page_index) {
                Some(page) => page.width != page_plan.width || page.height != page_plan.height,
                None => true,
            };
            if needs_recreate {
                let page = create_page(
                    device,
                    &self.bind_group_layout,
                    &self.sampler,
                    page_plan.width,
                    page_plan.height,
                );
                if page_index == self.pages.len() {
                    self.pages.push(page);
                } else {
                    self.pages[page_index] = page;
                }
            }
        }

        for item in &active {
            if let ActiveLayer::Image { layer, atlas_slot } = item {
                let placement = &plan.placements[*atlas_slot];
                let page = &self.pages[placement.page];
                write_layer_alpha(queue, &page.texture, placement, layer);
            }
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("subrs-gpu-composite-encoder"),
        });
        let mut effect_slots: Vec<usize> = Vec::new();
        self.effects.begin_frame();
        for item in &active {
            if let ActiveLayer::Effect { layer } = item {
                let slot_index = effect_slots.len();
                self.effects.process(
                    device,
                    queue,
                    &mut encoder,
                    &self.bind_group_layout,
                    &self.sampler,
                    slot_index,
                    layer,
                );
                effect_slots.push(slot_index);
            }
        }

        let mut instances = Vec::with_capacity(active.len());
        let mut batches = Vec::new();
        let mut current_source: Option<SourceKey> = None;
        let mut batch_start = 0usize;
        let mut effect_slot = 0usize;

        for item in &active {
            let (source, instance) = match item {
                ActiveLayer::Image { layer, atlas_slot } => {
                    let placement = &plan.placements[*atlas_slot];
                    let page_plan = &plan.pages[placement.page];
                    let layer_x0 = layer.x as i64;
                    let layer_y0 = layer.y as i64;
                    let visible_x0 = layer_x0.max(0);
                    let visible_y0 = layer_y0.max(0);
                    let visible_x1 = (layer_x0 + layer.w as i64).min(width as i64);
                    let visible_y1 = (layer_y0 + layer.h as i64).min(height as i64);
                    let vis_w = (visible_x1 - visible_x0) as u32;
                    let vis_h = (visible_y1 - visible_y0) as u32;
                    let local_x0 = (visible_x0 - layer_x0) as u32;
                    let local_y0 = (visible_y0 - layer_y0) as u32;

                    let ndc_x0 = (visible_x0 as f32 / width as f32) * 2.0 - 1.0;
                    let ndc_y0 = 1.0 - (visible_y0 as f32 / height as f32) * 2.0;
                    let ndc_x1 = (visible_x1 as f32 / width as f32) * 2.0 - 1.0;
                    let ndc_y1 = 1.0 - (visible_y1 as f32 / height as f32) * 2.0;

                    let u0 = (placement.x + local_x0) as f32 / page_plan.width as f32;
                    let v0 = (placement.y + local_y0) as f32 / page_plan.height as f32;
                    let u1 = (placement.x + local_x0 + vis_w) as f32 / page_plan.width as f32;
                    let v1 = (placement.y + local_y0 + vis_h) as f32 / page_plan.height as f32;
                    (
                        SourceKey::Page(placement.page),
                        Instance {
                            rect: [ndc_x0, ndc_y0, ndc_x1, ndc_y1],
                            uv: [u0, v0, u1, v1],
                            color: color_components(layer.color),
                        },
                    )
                }
                ActiveLayer::Effect { layer } => {
                    let effect_index = effect_slot;
                    effect_slot += 1;
                    let layer_x0 = layer.x as i64;
                    let layer_y0 = layer.y as i64;
                    let visible_x0 = layer_x0.max(0);
                    let visible_y0 = layer_y0.max(0);
                    let visible_x1 = (layer_x0 + layer.w as i64).min(width as i64);
                    let visible_y1 = (layer_y0 + layer.h as i64).min(height as i64);
                    let vis_w = (visible_x1 - visible_x0) as u32;
                    let vis_h = (visible_y1 - visible_y0) as u32;
                    let local_x0 = (visible_x0 - layer_x0) as u32;
                    let local_y0 = (visible_y0 - layer_y0) as u32;

                    let ndc_x0 = (visible_x0 as f32 / width as f32) * 2.0 - 1.0;
                    let ndc_y0 = 1.0 - (visible_y0 as f32 / height as f32) * 2.0;
                    let ndc_x1 = (visible_x1 as f32 / width as f32) * 2.0 - 1.0;
                    let ndc_y1 = 1.0 - (visible_y1 as f32 / height as f32) * 2.0;

                    let u0 = local_x0 as f32 / layer.w as f32;
                    let v0 = local_y0 as f32 / layer.h as f32;
                    let u1 = (local_x0 + vis_w) as f32 / layer.w as f32;
                    let v1 = (local_y0 + vis_h) as f32 / layer.h as f32;
                    (
                        SourceKey::Effect(effect_index),
                        Instance {
                            rect: [ndc_x0, ndc_y0, ndc_x1, ndc_y1],
                            uv: [u0, v0, u1, v1],
                            color: color_components(layer.color),
                        },
                    )
                }
            };
            if current_source != Some(source) {
                if let Some(prev) = current_source {
                    batches.push(Batch {
                        source: prev,
                        start: batch_start,
                        count: (instances.len() - batch_start) as u32,
                    });
                }
                current_source = Some(source);
                batch_start = instances.len();
            }
            instances.push(instance);
        }
        if let Some(prev) = current_source {
            batches.push(Batch {
                source: prev,
                start: batch_start,
                count: (instances.len() - batch_start) as u32,
            });
        }
        if !instances.is_empty() {
            let bytes: &[u8] = bytemuck::cast_slice(&instances);
            let needed = bytes.len() as u64;
            let needs_buffer = self
                .instance_buffer
                .as_ref()
                .is_none_or(|existing| existing.capacity < needed);
            if needs_buffer {
                let capacity = needed
                    .checked_next_power_of_two()
                    .unwrap_or(needed)
                    .max(256);
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("subrs-gpu-instance-buffer"),
                    size: capacity,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.instance_buffer = Some(InstanceBuffer { buffer, capacity });
            }
            let buffer = &self
                .instance_buffer
                .as_ref()
                .expect("instance buffer created above")
                .buffer;
            queue.write_buffer(buffer, 0, bytes);
        }

        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("subrs-gpu-composite-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            if !batches.is_empty() {
                render_pass.set_pipeline(&self.pipeline);
                let buffer = &self
                    .instance_buffer
                    .as_ref()
                    .expect("instance buffer exists when batches are present")
                    .buffer;
                let instance_size = std::mem::size_of::<Instance>() as u64;
                for batch in &batches {
                    let bind_group = match batch.source {
                        SourceKey::Page(page_index) => &self.pages[page_index].bind_group,
                        SourceKey::Effect(effect_index) => self
                            .effects
                            .composite_bind_group(effect_slots[effect_index]),
                    };
                    render_pass.set_bind_group(0, bind_group, &[]);
                    let start = batch.start as u64 * instance_size;
                    let end = (batch.start + batch.count as usize) as u64 * instance_size;
                    render_pass.set_vertex_buffer(0, buffer.slice(start..end));
                    render_pass.draw(0..6, 0..batch.count);
                }
            }
        }
        queue.submit(Some(encoder.finish()));
        Ok(())
    }

    /// Composite finalized `layers` into a newly allocated texture with export usages.
    ///
    /// The returned texture has `RENDER_ATTACHMENT | COPY_SRC | TEXTURE_BINDING`
    /// usage and uses [`Self::format`]. It can be sampled directly by a native
    /// player or copied for readback.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        layers: &[RenderedImage],
        clear: wgpu::Color,
    ) -> Result<wgpu::Texture, GpuCompositeError> {
        validate_target(device, width, height)?;
        let texture = allocate_output_texture(device, width, height, self.format);
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("subrs-gpu-output-view"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });
        self.composite_to_view(device, queue, &view, width, height, layers, clear)?;
        Ok(texture)
    }

    /// Composite GPU-ready `layers` into a newly allocated export texture.
    #[allow(clippy::too_many_arguments)]
    pub fn render_frame_to_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        layers: &[GpuLayer],
        clear: wgpu::Color,
    ) -> Result<wgpu::Texture, GpuCompositeError> {
        validate_target(device, width, height)?;
        let texture = allocate_output_texture(device, width, height, self.format);
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("subrs-gpu-output-view"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });
        self.composite_frame_to_view(device, queue, &view, width, height, layers, clear)?;
        Ok(texture)
    }
}

fn color_components(color: u32) -> [f32; 4] {
    let r = ((color >> 24) & 0xFF) as f32 / 255.0;
    let g = ((color >> 16) & 0xFF) as f32 / 255.0;
    let b = ((color >> 8) & 0xFF) as f32 / 255.0;
    let a = (255 - (color & 0xFF)) as f32 / 255.0;
    [r, g, b, a]
}

fn validate_target(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> Result<(), GpuCompositeError> {
    if width == 0 || height == 0 {
        return Err(GpuCompositeError::InvalidTargetSize { width, height });
    }
    let max_dimension = device.limits().max_texture_dimension_2d;
    if width > max_dimension || height > max_dimension {
        return Err(GpuCompositeError::TargetTooLarge {
            width,
            height,
            max_dimension,
        });
    }
    Ok(())
}

fn allocate_output_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("subrs-gpu-output"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
    })
}

fn create_page(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    width: u32,
    height: u32,
) -> PageCache {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("subrs-gpu-atlas"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("subrs-gpu-atlas-view"),
        dimension: Some(wgpu::TextureViewDimension::D2),
        ..Default::default()
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("subrs-gpu-atlas-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    PageCache {
        width,
        height,
        texture,
        bind_group,
    }
}

fn align_up(value: u32, alignment: u32) -> u32 {
    debug_assert!(alignment.is_power_of_two());
    (value + (alignment - 1)) & !(alignment - 1)
}

fn write_layer_alpha(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    placement: &atlas::Placement,
    layer: &RenderedImage,
) {
    let padded_width = align_up(placement.w, COPY_BYTES_PER_ROW_ALIGNMENT);
    let row_bytes = padded_width as usize;
    let mut data = vec![0u8; row_bytes * placement.h as usize];
    let src_stride = layer.stride;
    let src_width = placement.w as usize;
    for row in 0..placement.h as usize {
        let src_start = row * src_stride;
        let dst_start = row * row_bytes;
        data[dst_start..dst_start + src_width]
            .copy_from_slice(&layer.alpha[src_start..src_start + src_width]);
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d {
                x: placement.x,
                y: placement.y,
                z: 0,
            },
            aspect: wgpu::TextureAspect::All,
        },
        &data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(padded_width),
            rows_per_image: Some(placement.h),
        },
        wgpu::Extent3d {
            width: placement.w,
            height: placement.h,
            depth_or_array_layers: 1,
        },
    );
}
