#![forbid(unsafe_code)]

//! Optional GPU compositing and `wgpu::Texture` export for `ass-core` layers.
//!
//! The CPU renderer in `ass-core` remains the source of truth and the default
//! path for `libass.so.9`. This crate is opt-in: it uploads the alpha masks of
//! [`ass_core::RenderedImage`] layers into an `R8Unorm` atlas, renders them in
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
//! use ass_gpu::GpuCompositor;
//!
//! # fn demo(
//! #     device: &wgpu::Device,
//! #     queue: &wgpu::Queue,
//! #     layers: &[ass_core::RenderedImage],
//! # ) -> Result<(), ass_gpu::GpuCompositeError> {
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

use std::borrow::Cow;
use std::fmt;

use ass_core::RenderedImage;
use bytemuck::{Pod, Zeroable};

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

struct Batch {
    page: usize,
    start: usize,
    count: u32,
}

/// wgpu compositor for `ass-core` alpha layers.
pub struct GpuCompositor {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pages: Vec<PageCache>,
    instance_buffer: Option<InstanceBuffer>,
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
            label: Some("ass-gpu-composite-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("composite.wgsl"))),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ass-gpu-atlas-layout"),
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
            label: Some("ass-gpu-pipeline-layout"),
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
            label: Some("ass-gpu-composite-pipeline"),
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
            label: Some("ass-gpu-atlas-sampler"),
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
        })
    }

    /// Target texture format configured at construction time.
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Composite `layers` in order into a caller-provided target view.
    ///
    /// Layers are drawn in slice order, matching `ass-core`'s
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

        let mut active: Vec<(&RenderedImage, usize)> = Vec::new();
        let mut sizes: Vec<(u32, u32)> = Vec::new();
        for (index, layer) in layers.iter().enumerate() {
            if layer.w == 0 || layer.h == 0 {
                continue;
            }
            if layer.stride < layer.w as usize {
                return Err(GpuCompositeError::InvalidLayer {
                    index,
                    reason: "stride is smaller than width",
                });
            }
            let needed = layer.stride.checked_mul(layer.h as usize).ok_or(
                GpuCompositeError::InvalidLayer {
                    index,
                    reason: "alpha buffer size overflows",
                },
            )?;
            if layer.alpha.len() < needed {
                return Err(GpuCompositeError::InvalidLayer {
                    index,
                    reason: "alpha buffer is shorter than stride * height",
                });
            }

            let x0 = layer.x as i64;
            let y0 = layer.y as i64;
            let x1 = x0 + layer.w as i64;
            let y1 = y0 + layer.h as i64;
            if x1 <= 0 || y1 <= 0 || x0 >= width as i64 || y0 >= height as i64 {
                continue;
            }
            if (layer.color & 0xFF) >= 0xFF {
                continue;
            }
            active.push((layer, index));
            sizes.push((layer.w, layer.h));
        }

        let plan = atlas::pack_layers(&sizes, max_dimension).map_err(|err| match err {
            atlas::PackError::LayerTooLarge {
                index,
                width,
                height,
                max_dimension,
            } => GpuCompositeError::LayerTooLarge {
                index: active[index].1,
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

        for ((layer, _), placement) in active.iter().zip(&plan.placements) {
            let page = &self.pages[placement.page];
            write_layer_alpha(queue, &page.texture, placement, layer);
        }

        let mut instances = Vec::with_capacity(active.len());
        let mut batches = Vec::new();
        let mut current_page: Option<usize> = None;
        let mut batch_start = 0usize;

        for ((layer, _), placement) in active.iter().zip(&plan.placements) {
            if current_page != Some(placement.page) {
                if let Some(prev) = current_page {
                    batches.push(Batch {
                        page: prev,
                        start: batch_start,
                        count: (instances.len() - batch_start) as u32,
                    });
                }
                current_page = Some(placement.page);
                batch_start = instances.len();
            }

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

            let r = ((layer.color >> 24) & 0xFF) as f32 / 255.0;
            let g = ((layer.color >> 16) & 0xFF) as f32 / 255.0;
            let b = ((layer.color >> 8) & 0xFF) as f32 / 255.0;
            let a = (255 - (layer.color & 0xFF)) as f32 / 255.0;

            instances.push(Instance {
                rect: [ndc_x0, ndc_y0, ndc_x1, ndc_y1],
                uv: [u0, v0, u1, v1],
                color: [r, g, b, a],
            });
        }

        if let Some(prev) = current_page {
            batches.push(Batch {
                page: prev,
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
                    label: Some("ass-gpu-instance-buffer"),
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

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ass-gpu-composite-encoder"),
        });
        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ass-gpu-composite-pass"),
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
                    let page = &self.pages[batch.page];
                    render_pass.set_bind_group(0, &page.bind_group, &[]);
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

    /// Composite `layers` into a newly allocated texture with export usages.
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
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ass-gpu-output"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("ass-gpu-output-view"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });
        self.composite_to_view(device, queue, &view, width, height, layers, clear)?;
        Ok(texture)
    }
}

fn create_page(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    width: u32,
    height: u32,
) -> PageCache {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ass-gpu-atlas"),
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
        label: Some("ass-gpu-atlas-view"),
        dimension: Some(wgpu::TextureViewDimension::D2),
        ..Default::default()
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ass-gpu-atlas-bind-group"),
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
