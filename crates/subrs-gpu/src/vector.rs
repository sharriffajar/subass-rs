//! GPU row-binned non-zero winding vector fill rasterizer (`R8Unorm` coverage output).
//!
//! Stores flattened line segments `[x0, y0, x1, y1]` and per-8px-band metadata in
//! `Rgba32Float` data textures so the shader runs across Vulkan, GL, Metal, and DX12
//! without requiring fragment storage buffers.

use bytemuck::{Pod, Zeroable};

use crate::GpuCompositeError;

const BAND_HEIGHT: u32 = 8;
const FILL_TILE_WIDTH: u32 = 16;
const STROKE_TILE_SIZE: u32 = 16;
const DATA_TEX_WIDTH: u32 = 256;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct VectorUniform {
    dims: [u32; 4],
    band_info: [u32; 4],
    stroke: [f32; 4],
}

#[derive(Default)]
struct VectorSlot {
    seg_tex: Option<(u32, u32, wgpu::Texture, wgpu::TextureView)>,
    band_tex: Option<(u32, u32, wgpu::Texture, wgpu::TextureView)>,
}

/// Reusable GPU rasterizer that fills flattened closed paths and strokes anisotropic
/// round-cap/round-join outlines into `R8Unorm` coverage masks.
pub struct VectorFillRasterizer {
    layout: wgpu::BindGroupLayout,
    fill_pipeline: wgpu::RenderPipeline,
    stroke_pipeline: wgpu::RenderPipeline,
    slots: Vec<VectorSlot>,
    uniform_buffers: Vec<wgpu::Buffer>,
    scratch_segs: Vec<[f32; 4]>,
    scratch_bands: Vec<[f32; 4]>,
    scratch_counts: Vec<usize>,
    scratch_cursors: Vec<usize>,
    scratch_base_diff: Vec<i32>,
}

impl VectorFillRasterizer {
    /// Create a new vector fill/stroke rasterizer targeting `R8Unorm` coverage textures.
    pub fn new(device: &wgpu::Device) -> Self {
        let fill_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("subrs-gpu-vector-fill-shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "vector_fill.wgsl"
            ))),
        });
        let stroke_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("subrs-gpu-vector-stroke-shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "vector_stroke.wgsl"
            ))),
        });

        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("subrs-gpu-vector-fill-layout"),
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
                        min_binding_size: std::num::NonZeroU64::new(
                            std::mem::size_of::<VectorUniform>() as u64,
                        ),
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("subrs-gpu-vector-fill-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });

        let fill_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("subrs-gpu-vector-fill-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &fill_shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &fill_shader,
                entry_point: Some("fs_fill"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let stroke_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("subrs-gpu-vector-stroke-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &stroke_shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &stroke_shader,
                entry_point: Some("fs_stroke"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        Self {
            layout,
            fill_pipeline,
            stroke_pipeline,
            slots: Vec::new(),
            uniform_buffers: Vec::new(),
            scratch_segs: Vec::new(),
            scratch_bands: Vec::new(),
            scratch_counts: Vec::new(),
            scratch_cursors: Vec::new(),
            scratch_base_diff: Vec::new(),
        }
    }

    /// Rasterize flattened closed segments `[x0, y0, x1, y1]` (in local pixel coords)
    /// into a newly allocated `R8Unorm` texture of size `width x height`.
    pub fn rasterize_to_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        segments: &[[f32; 4]],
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
            label: Some("subrs-gpu-vector-fill-output"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("subrs-gpu-vector-fill-output-view"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("subrs-gpu-vector-fill-encoder"),
        });
        self.record_into_view(device, queue, &mut encoder, &view, width, height, segments)?;
        queue.submit(Some(encoder.finish()));
        Ok(texture)
    }

    /// Rasterize flattened segments as an anisotropic round-cap/round-join stroke with
    /// radii `(rx, ry)` into a newly allocated `R8Unorm` texture of size `width x height`.
    pub fn rasterize_stroke_to_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        segments: &[[f32; 4]],
        radii: [f32; 2],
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
            label: Some("subrs-gpu-vector-stroke-output"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("subrs-gpu-vector-stroke-output-view"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("subrs-gpu-vector-stroke-encoder"),
        });
        self.record_into_view_slot(
            device,
            queue,
            &mut encoder,
            0,
            &view,
            width,
            height,
            segments,
            Some(radii),
        )?;
        queue.submit(Some(encoder.finish()));
        Ok(texture)
    }

    /// Record a GPU non-zero winding fill pass into an existing `R8Unorm` render target view
    /// using slot `0` (convenience wrapper for single-fill frames).
    #[allow(clippy::too_many_arguments)]
    pub fn record_into_view(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        segments: &[[f32; 4]],
    ) -> Result<(), GpuCompositeError> {
        self.record_into_view_slot(
            device,
            queue,
            encoder,
            0,
            target_view,
            width,
            height,
            segments,
            None,
        )
    }

    /// Record a GPU fill or anisotropic stroke pass using a dedicated per-`slot_index`
    /// resource set so multiple vector passes inside a single submitted command encoder
    /// do not overwrite each other's `queue.write_texture` / `queue.write_buffer` uploads.
    #[allow(clippy::too_many_arguments)]
    pub fn record_into_view_slot(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        slot_index: usize,
        target_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        segments: &[[f32; 4]],
        stroke_radii: Option<[f32; 2]>,
    ) -> Result<(), GpuCompositeError> {
        if width == 0 || height == 0 {
            return Err(GpuCompositeError::InvalidTargetSize { width, height });
        }
        let max_dim = device.limits().max_texture_dimension_2d;
        let seg_tw = DATA_TEX_WIDTH.min(max_dim).max(1);
        let band_tw = DATA_TEX_WIDTH.min(max_dim).max(1);
        let is_stroke = stroke_radii.is_some();
        let (rx, ry) = stroke_radii
            .map(|[x, y]| (x.max(1e-4), y.max(1e-4)))
            .unwrap_or((0.0, 0.0));
        let (inv_rx, inv_ry) = if is_stroke {
            (1.0 / rx, 1.0 / ry)
        } else {
            (0.0, 0.0)
        };

        // 2D 16x16 tile binning for strokes; 16x8 2D tile binning with base-winding folding for fills.
        let (bin_size, rows, cols) = if is_stroke {
            (
                STROKE_TILE_SIZE,
                height.div_ceil(STROKE_TILE_SIZE).max(1),
                width.div_ceil(STROKE_TILE_SIZE).max(1),
            )
        } else {
            (
                BAND_HEIGHT,
                height.div_ceil(BAND_HEIGHT).max(1),
                width.div_ceil(FILL_TILE_WIDTH).max(1),
            )
        };
        let num_bins = rows as usize * cols as usize;
        self.scratch_counts.clear();
        self.scratch_counts.resize(num_bins, 0);
        self.scratch_base_diff.clear();
        if !is_stroke {
            self.scratch_base_diff.resize(num_bins, 0);
        }

        let inv_bin = 1.0 / bin_size as f32;
        let inv_fill_tw = 1.0 / FILL_TILE_WIDTH as f32;
        let max_y = height as f32 - f32::EPSILON;
        let max_x = width as f32 - f32::EPSILON;
        for seg in segments {
            let ymin = seg[1].min(seg[3]) - ry;
            let ymax = seg[1].max(seg[3]) + ry;
            if ymax <= 0.0 || ymin >= height as f32 {
                continue;
            }
            if is_stroke {
                let xmin = seg[0].min(seg[2]) - rx;
                let xmax = seg[0].max(seg[2]) + rx;
                if xmax <= 0.0 || xmin >= width as f32 {
                    continue;
                }
                let r0 = ((ymin.max(0.0) * inv_bin).floor() as usize).min(rows as usize - 1);
                let r1 = ((ymax.min(max_y) * inv_bin).floor() as usize).min(rows as usize - 1);
                let c0 = ((xmin.max(0.0) * inv_bin).floor() as usize).min(cols as usize - 1);
                let c1 = ((xmax.min(max_x) * inv_bin).floor() as usize).min(cols as usize - 1);
                for r in r0..=r1 {
                    let row_off = r * cols as usize;
                    for c in c0..=c1 {
                        self.scratch_counts[row_off + c] += 1;
                    }
                }
            } else {
                if (seg[3] - seg[1]).abs() < 1e-6 {
                    continue;
                }
                let xmin = seg[0].min(seg[2]);
                let xmax = seg[0].max(seg[2]);
                let c_start = if xmin < 0.0 {
                    0
                } else {
                    (xmin * inv_fill_tw).floor() as usize
                };
                if c_start >= cols as usize {
                    continue;
                }
                let dir = if seg[3] > seg[1] { 1i32 } else { -1i32 };
                let r0 = ((ymin.max(0.0) * inv_bin).floor() as usize).min(rows as usize - 1);
                let r1 = ((ymax.min(max_y) * inv_bin).floor() as usize).min(rows as usize - 1);
                for r in r0..=r1 {
                    let row_off = r * cols as usize;
                    let ry0 = (r * BAND_HEIGHT as usize) as f32;
                    let ry1 = ry0 + BAND_HEIGHT as f32;
                    if ymin <= ry0 && ymax >= ry1 {
                        let c_full = if xmax < 0.0 {
                            0
                        } else {
                            (xmax * inv_fill_tw).floor() as usize + 1
                        };
                        let c_end = c_full.min(cols as usize);
                        for cnt in &mut self.scratch_counts[row_off + c_start..row_off + c_end] {
                            *cnt += 1;
                        }
                        if c_full < cols as usize {
                            self.scratch_base_diff[row_off + c_full] += dir;
                        }
                    } else {
                        for cnt in &mut self.scratch_counts[row_off + c_start..row_off + cols as usize]
                        {
                            *cnt += 1;
                        }
                    }
                }
            }
        }

        let mut total_binned = 0usize;
        self.scratch_bands.clear();
        self.scratch_bands.reserve(num_bins);
        self.scratch_cursors.clear();
        self.scratch_cursors.reserve(num_bins);
        for r in 0..rows as usize {
            let row_off = r * cols as usize;
            let mut running_base = 0i32;
            for c in 0..cols as usize {
                let idx = row_off + c;
                if !is_stroke {
                    running_base += self.scratch_base_diff[idx];
                }
                let cnt = self.scratch_counts[idx];
                self.scratch_bands
                    .push([total_binned as f32, cnt as f32, running_base as f32, 0.0]);
                self.scratch_cursors.push(total_binned);
                total_binned += cnt;
            }
        }

        self.scratch_segs.clear();
        self.scratch_segs.resize(total_binned.max(1), [0.0; 4]);
        if total_binned > 0 {
            for seg in segments {
                let ymin = seg[1].min(seg[3]) - ry;
                let ymax = seg[1].max(seg[3]) + ry;
                if ymax <= 0.0 || ymin >= height as f32 {
                    continue;
                }
                if is_stroke {
                    let xmin = seg[0].min(seg[2]) - rx;
                    let xmax = seg[0].max(seg[2]) + rx;
                    if xmax <= 0.0 || xmin >= width as f32 {
                        continue;
                    }
                    let packed = [
                        seg[0] * inv_rx,
                        seg[1] * inv_ry,
                        seg[2] * inv_rx,
                        seg[3] * inv_ry,
                    ];
                    let r0 = ((ymin.max(0.0) * inv_bin).floor() as usize).min(rows as usize - 1);
                    let r1 = ((ymax.min(max_y) * inv_bin).floor() as usize).min(rows as usize - 1);
                    let c0 = ((xmin.max(0.0) * inv_bin).floor() as usize).min(cols as usize - 1);
                    let c1 = ((xmax.min(max_x) * inv_bin).floor() as usize).min(cols as usize - 1);
                    for r in r0..=r1 {
                        let row_off = r * cols as usize;
                        for c in c0..=c1 {
                            let idx = row_off + c;
                            let cursor = self.scratch_cursors[idx];
                            self.scratch_segs[cursor] = packed;
                            self.scratch_cursors[idx] = cursor + 1;
                        }
                    }
                } else {
                    let dy = seg[3] - seg[1];
                    if dy.abs() < 1e-6 {
                        continue;
                    }
                    let xmin = seg[0].min(seg[2]);
                    let xmax = seg[0].max(seg[2]);
                    let c_start = if xmin < 0.0 {
                        0
                    } else {
                        (xmin * inv_fill_tw).floor() as usize
                    };
                    if c_start >= cols as usize {
                        continue;
                    }
                    let packed = [seg[0], seg[1], seg[3], (seg[2] - seg[0]) / dy];
                    let r0 = ((ymin.max(0.0) * inv_bin).floor() as usize).min(rows as usize - 1);
                    let r1 = ((ymax.min(max_y) * inv_bin).floor() as usize).min(rows as usize - 1);
                    for r in r0..=r1 {
                        let row_off = r * cols as usize;
                        let ry0 = (r * BAND_HEIGHT as usize) as f32;
                        let ry1 = ry0 + BAND_HEIGHT as f32;
                        let c_end = if ymin <= ry0 && ymax >= ry1 {
                            let c_full = if xmax < 0.0 {
                                0
                            } else {
                                (xmax * inv_fill_tw).floor() as usize + 1
                            };
                            c_full.min(cols as usize)
                        } else {
                            cols as usize
                        };
                        for cursor in &mut self.scratch_cursors[row_off + c_start..row_off + c_end]
                        {
                            self.scratch_segs[*cursor] = packed;
                            *cursor += 1;
                        }
                    }
                }
            }
        }

        let seg_rows = (self.scratch_segs.len() as u32).div_ceil(seg_tw).max(1);
        let band_rows = (self.scratch_bands.len() as u32).div_ceil(band_tw).max(1);
        if seg_rows > max_dim || band_rows > max_dim {
            return Err(GpuCompositeError::TargetTooLarge {
                width: seg_tw,
                height: seg_rows.max(band_rows),
                max_dimension: max_dim,
            });
        }

        let seg_padded_len = seg_tw as usize * seg_rows as usize;
        if self.scratch_segs.len() < seg_padded_len {
            self.scratch_segs.resize(seg_padded_len, [0.0; 4]);
        }
        let band_padded_len = band_tw as usize * band_rows as usize;
        if self.scratch_bands.len() < band_padded_len {
            self.scratch_bands.resize(band_padded_len, [0.0; 4]);
        }

        while self.slots.len() <= slot_index {
            self.slots.push(VectorSlot::default());
        }
        while self.uniform_buffers.len() <= slot_index {
            self.uniform_buffers
                .push(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("subrs-gpu-vector-fill-uniform"),
                    size: std::mem::size_of::<VectorUniform>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
        }
        let slot = &mut self.slots[slot_index];
        let uniform_buffer = &self.uniform_buffers[slot_index];

        ensure_rgba32f_tex(
            device,
            &mut slot.seg_tex,
            "subrs-gpu-vector-segs",
            seg_tw,
            seg_rows,
        );
        ensure_rgba32f_tex(
            device,
            &mut slot.band_tex,
            "subrs-gpu-vector-bands",
            band_tw,
            band_rows,
        );

        write_rgba32f_tex(
            queue,
            &slot.seg_tex.as_ref().expect("seg tex").2,
            seg_tw,
            seg_rows,
            &self.scratch_segs,
        );
        write_rgba32f_tex(
            queue,
            &slot.band_tex.as_ref().expect("band tex").2,
            band_tw,
            band_rows,
            &self.scratch_bands,
        );

        let stroke_vec = if is_stroke {
            [rx, ry, inv_rx, inv_ry]
        } else {
            [0.0; 4]
        };
        let uniform = VectorUniform {
            dims: [width, height, seg_tw, band_tw],
            band_info: [bin_size, rows, u32::from(is_stroke), cols],
            stroke: stroke_vec,
        };
        queue.write_buffer(uniform_buffer, 0, bytemuck::bytes_of(&uniform));

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("subrs-gpu-vector-fill-bind-group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &slot.seg_tex.as_ref().expect("seg tex").3,
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &slot.band_tex.as_ref().expect("band tex").3,
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform_buffer.as_entire_binding(),
                },
            ],
        });

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("subrs-gpu-vector-fill-pass"),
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
        pass.set_pipeline(if is_stroke {
            &self.stroke_pipeline
        } else {
            &self.fill_pipeline
        });
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

fn ensure_rgba32f_tex(
    device: &wgpu::Device,
    slot: &mut Option<(u32, u32, wgpu::Texture, wgpu::TextureView)>,
    label: &'static str,
    width: u32,
    height: u32,
) {
    if let Some((w, h, _, _)) = slot.as_ref()
        && *w == width
        && *h >= height
    {
        return;
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(label),
        dimension: Some(wgpu::TextureViewDimension::D2),
        ..Default::default()
    });
    *slot = Some((width, height, texture, view));
}

fn write_rgba32f_tex(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
    data: &[[f32; 4]],
) {
    let bytes: &[u8] = bytemuck::cast_slice(&data[..width as usize * height as usize]);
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
            bytes_per_row: Some(width * 16),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}
