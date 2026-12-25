use ass_core::{
    Library, LibraryConfig, RenderConfig, Renderer, parser::parse_script,
};
use ass_gpu::{GpuCompositeError, VectorFillRasterizer};

struct GpuContext {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn gpu() -> Option<GpuContext> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok();
    let Some(adapter) = adapter else {
        if std::env::var_os("ASS_GPU_REQUIRE_DEVICE").is_some() {
            panic!("ASS_GPU_REQUIRE_DEVICE is set, but no wgpu adapter was found");
        }
        return None;
    };
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("request device");
    Some(GpuContext { device, queue })
}

fn align_up(value: u32, alignment: u32) -> u32 {
    (value + (alignment - 1)) & !(alignment - 1)
}

fn read_r8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let padded = align_up(width, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("vector-fill-readback"),
        size: padded as u64 * height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("vector-fill-readback-encoder"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().expect("map recv").expect("map ok");
    let data = slice.get_mapped_range().expect("mapped range");
    let mut out = Vec::with_capacity((width * height) as usize);
    for row in 0..height as usize {
        let start = row * padded as usize;
        out.extend_from_slice(&data[start..start + width as usize]);
    }
    drop(data);
    buffer.unmap();
    out
}

fn rect_segs(x0: f32, y0: f32, x1: f32, y1: f32, cw: bool) -> Vec<[f32; 4]> {
    if cw {
        vec![
            [x0, y0, x1, y0],
            [x1, y0, x1, y1],
            [x1, y1, x0, y1],
            [x0, y1, x0, y0],
        ]
    } else {
        vec![
            [x0, y0, x0, y1],
            [x0, y1, x1, y1],
            [x1, y1, x1, y0],
            [x1, y0, x0, y0],
        ]
    }
}

#[test]
fn axis_aligned_rect_exact_coverage() {
    let Some(gpu) = gpu() else { return };
    let mut rast = VectorFillRasterizer::new(&gpu.device);
    let segs = rect_segs(4.0, 6.0, 20.0, 18.0, true);
    let tex = rast
        .rasterize_to_texture(&gpu.device, &gpu.queue, 32, 24, &segs)
        .expect("rasterize");
    let pixels = read_r8(&gpu.device, &gpu.queue, &tex, 32, 24);
    for y in 0..24u32 {
        for x in 0..32u32 {
            let expected = if (4..20).contains(&x) && (6..18).contains(&y) {
                255
            } else {
                0
            };
            assert_eq!(pixels[(y * 32 + x) as usize], expected, "at ({x}, {y})");
        }
    }
}

#[test]
fn nonzero_winding_overlap_and_hole() {
    let Some(gpu) = gpu() else { return };
    let mut rast = VectorFillRasterizer::new(&gpu.device);
    // Outer CW square + overlapping CW square -> interior stays solid (winding = 2 != 0).
    let mut overlap = rect_segs(4.0, 4.0, 20.0, 20.0, true);
    overlap.extend(rect_segs(10.0, 10.0, 26.0, 26.0, true));
    let tex = rast
        .rasterize_to_texture(&gpu.device, &gpu.queue, 32, 32, &overlap)
        .expect("overlap");
    let px = read_r8(&gpu.device, &gpu.queue, &tex, 32, 32);
    assert_eq!(px[15 * 32 + 15], 255, "overlapping CW interior must be filled");
    assert_eq!(px[2 * 32 + 2], 0);

    // Outer CW square + inner CCW square -> inner hole stays empty (winding = 0).
    let mut hole = rect_segs(4.0, 4.0, 28.0, 28.0, true);
    hole.extend(rect_segs(10.0, 10.0, 22.0, 22.0, false));
    let tex_h = rast
        .rasterize_to_texture(&gpu.device, &gpu.queue, 32, 32, &hole)
        .expect("hole");
    let px_h = read_r8(&gpu.device, &gpu.queue, &tex_h, 32, 32);
    assert_eq!(px_h[6 * 32 + 6], 255, "outer ring must be filled");
    assert_eq!(px_h[16 * 32 + 16], 0, "inner CCW hole must be empty");
}

#[test]
fn curved_circle_matches_analytic_coverage() {
    let Some(gpu) = gpu() else { return };
    let mut rast = VectorFillRasterizer::new(&gpu.device);
    let (w, h) = (64u32, 64u32);
    let (cx, cy, r) = (32.0f32, 32.0f32, 20.0f32);
    let n = 64;
    let mut segs = Vec::with_capacity(n);
    for i in 0..n {
        let a0 = std::f32::consts::TAU * (i as f32) / (n as f32);
        let a1 = std::f32::consts::TAU * ((i + 1) as f32) / (n as f32);
        segs.push([
            cx + r * a0.cos(),
            cy + r * a0.sin(),
            cx + r * a1.cos(),
            cy + r * a1.sin(),
        ]);
    }
    let tex = rast
        .rasterize_to_texture(&gpu.device, &gpu.queue, w, h, &segs)
        .expect("circle");
    let px = read_r8(&gpu.device, &gpu.queue, &tex, w, h);

    // Compare against 16x16 supersampled analytic disk.
    let mut sum_abs = 0u64;
    let mut max_abs = 0u8;
    for y in 0..h {
        for x in 0..w {
            let mut inside = 0u32;
            for sy in 0..16 {
                for sx in 0..16 {
                    let fx = x as f32 + (sx as f32 + 0.5) / 16.0 - cx;
                    let fy = y as f32 + (sy as f32 + 0.5) / 16.0 - cy;
                    if fx * fx + fy * fy <= r * r {
                        inside += 1;
                    }
                }
            }
            let expected = ((inside as f32 / 256.0) * 255.0).round() as u8;
            let got = px[(y * w + x) as usize];
            let d = got.abs_diff(expected);
            sum_abs += d as u64;
            max_abs = max_abs.max(d);
        }
    }
    let mean_abs = sum_abs as f64 / (w * h) as f64;
    assert!(mean_abs < 0.5, "mean_abs={mean_abs} too high");
    assert!(max_abs <= 16, "max_abs={max_abs} too high");
}

#[test]
fn empty_and_invalid_sizes() {
    let Some(gpu) = gpu() else { return };
    let mut rast = VectorFillRasterizer::new(&gpu.device);
    let tex = rast
        .rasterize_to_texture(&gpu.device, &gpu.queue, 16, 16, &[])
        .expect("empty");
    let px = read_r8(&gpu.device, &gpu.queue, &tex, 16, 16);
    assert!(px.iter().all(|&b| b == 0));

    let err = rast
        .rasterize_to_texture(&gpu.device, &gpu.queue, 0, 16, &[])
        .unwrap_err();
    assert!(matches!(
        err,
        GpuCompositeError::InvalidTargetSize { width: 0, height: 16 }
    ));

    // Also verify flatten_bezpath_to_segments works against a real ass-core track layout.
    let lib = Library::new(LibraryConfig {
        scan_system_fonts: false,
        extra_font_dirs: vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fonts")],
        ..Default::default()
    });
    let track = parse_script(b"[Script Info]\nPlayResX: 320\nPlayResY: 180\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,40,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,0,0,5,10,10,10,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an7\\pos(10,10)\\p1}m 0 0 l 40 0 40 20 0 20{\\p0}\n");
    let mut r = Renderer::new(RenderConfig {
        frame_w: 320,
        frame_h: 180,
        ..Default::default()
    });
    let (imgs, _) = r.render_frame(&lib, &track, 1000);
    assert!(!imgs.is_empty());
}
