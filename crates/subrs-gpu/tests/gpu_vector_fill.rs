use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use subrs_core::{
    GpuLayer, Library, LibraryConfig, RenderConfig, RenderedImage, Renderer, parser::parse_script,
};
use subrs_gpu::{GpuCompositeError, GpuCompositor, VectorFillRasterizer};

struct GpuContext {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn create_gpu() -> Option<GpuContext> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok();
    let Some(adapter) = adapter else {
        assert!(
            std::env::var_os("ASS_GPU_REQUIRE_DEVICE").is_none(),
            "ASS_GPU_REQUIRE_DEVICE is set, but no wgpu adapter was found"
        );
        return None;
    };
    let info = adapter.get_info();
    eprintln!(
        "gpu_vector_fill adapter: {:?} {} ({})",
        info.backend, info.name, info.driver
    );
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("request device");
    Some(GpuContext { device, queue })
}

fn with_gpu(body: impl FnOnce(&GpuContext)) {
    static LOCK: OnceLock<Mutex<Option<Option<GpuContext>>>> = OnceLock::new();
    let lock = LOCK.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().expect("gpu test lock");
    if guard.is_none() {
        *guard = Some(create_gpu());
    }
    if let Some(gpu) = guard.as_ref().expect("gpu initialized").as_ref() {
        body(gpu);
    }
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

fn read_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let unpadded = width * 4;
    let padded = align_up(unpadded, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("vector-fill-rgba-readback"),
        size: padded as u64 * height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("vector-fill-rgba-readback-encoder"),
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
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height as usize {
        let start = row * padded as usize;
        out.extend_from_slice(&data[start..start + unpadded as usize]);
    }
    drop(data);
    buffer.unmap();
    out
}

fn cpu_premultiplied(layers: &[RenderedImage], width: u32, height: u32) -> Vec<u8> {
    let mut out = vec![0u8; (width * height * 4) as usize];
    for layer in layers {
        let sa_base = (255 - (layer.color & 0xFF)) as f32 / 255.0;
        if sa_base <= 0.0 {
            continue;
        }
        let sr = ((layer.color >> 24) & 0xFF) as f32 / 255.0;
        let sg = ((layer.color >> 16) & 0xFF) as f32 / 255.0;
        let sb = ((layer.color >> 8) & 0xFF) as f32 / 255.0;
        for row in 0..layer.h {
            let dy = layer.y as i64 + row as i64;
            if dy < 0 || dy >= height as i64 {
                continue;
            }
            for col in 0..layer.w {
                let dx = layer.x as i64 + col as i64;
                if dx < 0 || dx >= width as i64 {
                    continue;
                }
                let mask = layer.alpha[row as usize * layer.stride + col as usize] as f32 / 255.0;
                let sa = mask * sa_base;
                if sa <= 0.0 {
                    continue;
                }
                let idx = (dy as usize * width as usize + dx as usize) * 4;
                for (c, sc) in [sr, sg, sb].into_iter().enumerate() {
                    let quantized = out[idx + c] as f32 / 255.0;
                    let value = sc * sa + quantized * (1.0 - sa);
                    out[idx + c] = (value * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                let da = out[idx + 3] as f32 / 255.0;
                out[idx + 3] = ((sa + da * (1.0 - sa)) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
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

fn assert_frame_close(label: &str, expected: &[u8], actual: &[u8]) {
    assert_eq!(expected.len(), actual.len());
    let mut sum_abs = 0u64;
    let mut max_delta = 0u8;
    for (&e, &a) in expected.iter().zip(actual) {
        let d = e.abs_diff(a);
        sum_abs += d as u64;
        max_delta = max_delta.max(d);
    }
    let mean_abs = sum_abs as f64 / expected.len() as f64;
    eprintln!("vector-fill fixture {label}: mean_abs={mean_abs:.4}, max_delta={max_delta}");
    // Analytic CPU scanline vs 8x8/4x4 GPU supersampling can differ slightly across
    // drivers (e.g. 0.0494 on llvmpipe vs 0.0501 on NVIDIA Vulkan T4 for heavy_layered_combo).
    assert!(
        mean_abs < 0.08,
        "{label}: mean_abs={mean_abs:.4} too high (max_delta={max_delta})"
    );
    assert!(
        max_delta <= 128,
        "{label}: max_delta={max_delta} too high (mean_abs={mean_abs:.4})"
    );
}

#[test]
fn axis_aligned_rect_exact_coverage() {
    with_gpu(|gpu| {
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
    });
}

#[test]
fn nonzero_winding_overlap_and_hole() {
    with_gpu(|gpu| {
        let mut rast = VectorFillRasterizer::new(&gpu.device);
        let mut overlap = rect_segs(4.0, 4.0, 20.0, 20.0, true);
        overlap.extend(rect_segs(10.0, 10.0, 26.0, 26.0, true));
        let tex = rast
            .rasterize_to_texture(&gpu.device, &gpu.queue, 32, 32, &overlap)
            .expect("overlap");
        let px = read_r8(&gpu.device, &gpu.queue, &tex, 32, 32);
        assert_eq!(
            px[15 * 32 + 15],
            255,
            "overlapping CW interior must be filled"
        );
        assert_eq!(px[2 * 32 + 2], 0);

        let mut hole = rect_segs(4.0, 4.0, 28.0, 28.0, true);
        hole.extend(rect_segs(10.0, 10.0, 22.0, 22.0, false));
        let tex_h = rast
            .rasterize_to_texture(&gpu.device, &gpu.queue, 32, 32, &hole)
            .expect("hole");
        let px_h = read_r8(&gpu.device, &gpu.queue, &tex_h, 32, 32);
        assert_eq!(px_h[6 * 32 + 6], 255, "outer ring must be filled");
        assert_eq!(px_h[16 * 32 + 16], 0, "inner CCW hole must be empty");
    });
}

#[test]
fn curved_circle_matches_analytic_coverage() {
    with_gpu(|gpu| {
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
    });
}

#[test]
fn anisotropic_stroke_matches_analytic_ellipse_distance() {
    with_gpu(|gpu| {
        let mut rast = VectorFillRasterizer::new(&gpu.device);
        let (w, h) = (64u32, 48u32);
        let segs = vec![[16.0f32, 24.0, 48.0, 24.0]]; // Horizontal segment with round caps!
        let (rx, ry) = (6.0f32, 3.0f32);
        let tex = rast
            .rasterize_stroke_to_texture(&gpu.device, &gpu.queue, w, h, &segs, [rx, ry])
            .expect("anisotropic stroke");
        let px = read_r8(&gpu.device, &gpu.queue, &tex, w, h);

        let mut sum_abs = 0u64;
        let mut max_abs = 0u8;
        for y in 0..h {
            for x in 0..w {
                let mut inside = 0u32;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let fx = x as f32 + (sx as f32 + 0.5) * 0.25;
                        let fy = y as f32 + (sy as f32 + 0.5) * 0.25;
                        let cx = fx.clamp(16.0, 48.0);
                        let dx = (fx - cx) / rx;
                        let dy = (fy - 24.0) / ry;
                        if dx * dx + dy * dy <= 1.0 {
                            inside += 1;
                        }
                    }
                }
                let expected = ((inside as f32 / 16.0) * 255.0).round() as u8;
                let got = px[(y * w + x) as usize];
                let d = got.abs_diff(expected);
                sum_abs += d as u64;
                max_abs = max_abs.max(d);
            }
        }
        let mean_abs = sum_abs as f64 / (w * h) as f64;
        eprintln!("anisotropic stroke parity: mean_abs={mean_abs:.4}, max_abs={max_abs}");
        assert!(mean_abs < 0.05, "mean_abs={mean_abs} too high");
        assert!(max_abs <= 1, "max_abs={max_abs} too high");

        // Verify horizontal cap extends by rx=6 (x=11..15) and vertical by ry=3 (y=21..26).
        assert_eq!(px[24 * 64 + 12], 255, "left elliptical cap must be filled");
        assert_eq!(px[24 * 64 + 52], 255, "right elliptical cap must be filled");
        assert_eq!(px[24 * 64 + 8], 0, "outside left cap must be empty");
        assert_eq!(px[19 * 64 + 32], 0, "above stroke must be empty");
        assert_eq!(px[29 * 64 + 32], 0, "below stroke must be empty");
    });
}

#[test]
fn empty_and_invalid_sizes() {
    with_gpu(|gpu| {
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
            GpuCompositeError::InvalidTargetSize {
                width: 0,
                height: 16
            }
        ));

        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fonts"),
            ],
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
    });
}

#[test]
fn render_gpu_frame_vector_fixtures_match_cpu_reference() {
    with_gpu(|gpu| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![root.join("fixtures/fonts")],
            ..Default::default()
        });
        let (w, h) = (1280u32, 720u32);
        let cfg = RenderConfig {
            frame_w: w,
            frame_h: h,
            storage_w: w,
            storage_h: h,
            cache_enabled: false,
            default_family: Some("Liberation Sans".into()),
            ..Default::default()
        };
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();

        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vector-fill-fixture-target"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());

        let fixtures: [(&str, i64); 3] = [
            ("12_blur_be_large_sigma.ass", 1000),
            ("16_heavy_typeset_combo.ass", 1800),
            ("100_heavy_layered_combo.ass", 1000),
        ];
        let mut total_vector_layers = 0usize;
        for (fixture, t) in fixtures {
            let bytes = std::fs::read(root.join("fixtures").join(fixture)).unwrap();
            let track = parse_script(&bytes);
            let mut cpu = Renderer::new(cfg.clone());
            let (images, _) = cpu.render_frame(&lib, &track, t);
            let expected = cpu_premultiplied(images, w, h);

            let mut gpu_renderer = Renderer::new(cfg.clone());
            let layers = gpu_renderer.render_gpu_frame_vector(&lib, &track, t);
            let vector_count = layers
                .iter()
                .filter(|layer| {
                    matches!(layer, GpuLayer::Effect(e) if e.source_segments.is_some())
                })
                .count();
            total_vector_layers += vector_count;
            compositor
                .composite_frame_to_view(
                    &gpu.device,
                    &gpu.queue,
                    &view,
                    w,
                    h,
                    &layers,
                    wgpu::Color::TRANSPARENT,
                )
                .expect("composite vector fixture");
            let actual = read_rgba8(&gpu.device, &gpu.queue, &target, w, h);
            assert_frame_close(&format!("{fixture} (vec={vector_count})"), &expected, &actual);
        }
        assert!(
            total_vector_layers > 0,
            "real fixtures should emit at least one vector-filled GPU effect layer"
        );

        // Synthetic drawing with blur + clip + opacity, karaoke sweep (\kf),
        // and vector \clip / \iclip shapes.
        let synthetics: [(&str, &[u8], i64); 4] = [
            (
                "drawing_blur_clip_opacity",
                b"[Script Info]\nPlayResX: 1280\nPlayResY: 720\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,48,&H33FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,3,5,10,10,10,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\an7\\pos(100,100)\\blur2.5\\clip(80,80,420,260)\\alpha&H20&\\p1}m 0 0 l 240 0 280 80 120 140 0 100{\\p0}\n",
                1000,
            ),
            (
                "karaoke_kf_sweep_blur",
                b"[Script Info]\nPlayResX: 1280\nPlayResY: 720\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,64,&H0020D0FF,&H00FFFFFF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,2,5,10,10,10,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\blur1.5}{\\kf100}Hello {\\kf100}World!\n",
                1200,
            ),
            (
                "vector_clip_diamond",
                b"[Script Info]\nPlayResX: 1280\nPlayResY: 720\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,72,&H00FFFFFF,&H000000FF,&H000000FF,&H80000000,1,0,0,0,100,100,0,0,1,3,2,5,10,10,10,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,360)\\blur1.0\\clip(m 640 280 l 760 360 640 440 520 360)}CLIP ME\n",
                1000,
            ),
            (
                "vector_iclip_diamond",
                b"[Script Info]\nPlayResX: 1280\nPlayResY: 720\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,72,&H00FFFFFF,&H000000FF,&H000000FF,&H80000000,1,0,0,0,100,100,0,0,1,3,2,5,10,10,10,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\pos(640,360)\\blur1.0\\iclip(m 640 310 l 720 360 640 410 560 360)}ICLIP ME\n",
                1000,
            ),
        ];
        for (name, bytes, t) in synthetics {
            let track = parse_script(bytes);
            let mut cpu = Renderer::new(cfg.clone());
            let (images, _) = cpu.render_frame(&lib, &track, t);
            let expected = cpu_premultiplied(images, w, h);

            let mut gpu_renderer = Renderer::new(cfg.clone());
            let layers = gpu_renderer.render_gpu_frame_vector(&lib, &track, t);
            let vector_count = layers
                .iter()
                .filter(|layer| {
                    matches!(layer, GpuLayer::Effect(e) if e.source_segments.is_some())
                })
                .count();
            assert!(
                vector_count > 0,
                "{name} should emit at least one vector-filled GPU effect layer"
            );
            compositor
                .composite_frame_to_view(
                    &gpu.device,
                    &gpu.queue,
                    &view,
                    w,
                    h,
                    &layers,
                    wgpu::Color::TRANSPARENT,
                )
                .expect("composite synthetic vector");
            let actual = read_rgba8(&gpu.device, &gpu.queue, &target, w, h);
            assert_frame_close(&format!("{name} (vec={vector_count})"), &expected, &actual);
        }
    });
}
