use std::path::PathBuf;
use std::time::Instant;

use subrs_core::parser::parse_script;
use subrs_core::{GpuLayer, Library, LibraryConfig, RenderConfig, RenderedImage, Renderer};
use subrs_gpu::GpuCompositor;

struct Case {
    name: &'static str,
    fixture: &'static str,
    timestamp_ms: i64,
    width: u32,
    height: u32,
    iterations: usize,
}

fn align_up(value: u32, alignment: u32) -> u32 {
    (value + (alignment - 1)) & !(alignment - 1)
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

fn readback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let unpadded = width * 4;
    let padded = align_up(unpadded, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("vector-bench-readback"),
        size: (padded as u64) * (height as u64),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("vector-bench-readback-encoder"),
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
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().expect("map callback").expect("map readback");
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

fn percentile(times: &mut [f64], percentile: f64) -> f64 {
    times.sort_by(|a, b| a.total_cmp(b));
    let idx = ((times.len() - 1) as f64 * percentile).round() as usize;
    times[idx]
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fonts_dir = root.join("fixtures/fonts");
    let lib = Library::new(LibraryConfig {
        scan_system_fonts: false,
        extra_font_dirs: vec![fonts_dir],
        ..Default::default()
    });

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("wgpu adapter");
    let info = adapter.get_info();
    println!(
        "adapter: {:?} {} ({})",
        info.backend, info.name, info.driver
    );
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("wgpu device");

    let cases = [
        Case {
            name: "blur_1080p",
            fixture: "12_blur_be_large_sigma.ass",
            timestamp_ms: 1000,
            width: 1920,
            height: 1080,
            iterations: 10,
        },
        Case {
            name: "shadow_1080p",
            fixture: "90_shadow_neg_alpha.ass",
            timestamp_ms: 1000,
            width: 1920,
            height: 1080,
            iterations: 10,
        },
        Case {
            name: "heavy_1080p",
            fixture: "16_heavy_typeset_combo.ass",
            timestamp_ms: 1800,
            width: 1920,
            height: 1080,
            iterations: 10,
        },
        Case {
            name: "layered_1080p",
            fixture: "100_heavy_layered_combo.ass",
            timestamp_ms: 1000,
            width: 1920,
            height: 1080,
            iterations: 10,
        },
        Case {
            name: "heavy_4k",
            fixture: "16_heavy_typeset_combo.ass",
            timestamp_ms: 1800,
            width: 3840,
            height: 2160,
            iterations: 5,
        },
    ];

    let cached = std::env::args().any(|a| a == "--cached");
    println!(
        "{} end-to-end (cache_enabled={}): CPU vs render_gpu_frame vs render_gpu_frame_vector (fill+anisotropic stroke+cutout+rect-clip on GPU)",
        if cached { "cached" } else { "uncached" },
        cached,
    );
    for case in cases {
        let bytes = std::fs::read(root.join("fixtures").join(case.fixture)).expect("read fixture");
        let track = parse_script(&bytes);
        let cfg = RenderConfig {
            frame_w: case.width,
            frame_h: case.height,
            storage_w: case.width,
            storage_h: case.height,
            default_family: Some("Liberation Sans".into()),
            cache_enabled: cached,
            ..Default::default()
        };
        let mut cpu_renderer = Renderer::new(cfg.clone());
        let mut gpu_renderer = Renderer::new(cfg.clone());
        let mut vec_renderer = Renderer::new(cfg);
        let mut compositor =
            GpuCompositor::new(&device, wgpu::TextureFormat::Rgba8Unorm).expect("compositor");
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("vector-bench-target"),
            size: wgpu::Extent3d {
                width: case.width,
                height: case.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor {
            label: Some("vector-bench-target-view"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            ..Default::default()
        });

        // Warmup all three paths.
        for _ in 0..2 {
            let (images, _) = cpu_renderer.render_frame(&lib, &track, case.timestamp_ms);
            let out = cpu_premultiplied(images, case.width, case.height);
            std::hint::black_box(&out);

            let layers = gpu_renderer.render_gpu_frame(&lib, &track, case.timestamp_ms);
            compositor
                .composite_frame_to_view(
                    &device,
                    &queue,
                    &view,
                    case.width,
                    case.height,
                    &layers,
                    wgpu::Color::TRANSPARENT,
                )
                .expect("warmup gpu");
            let _ = device.poll(wgpu::PollType::wait_indefinitely());

            let vlayers = vec_renderer.render_gpu_frame_vector(&lib, &track, case.timestamp_ms);
            compositor
                .composite_frame_to_view(
                    &device,
                    &queue,
                    &view,
                    case.width,
                    case.height,
                    &vlayers,
                    wgpu::Color::TRANSPARENT,
                )
                .expect("warmup vec");
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }

        let mut cpu_totals = Vec::with_capacity(case.iterations);
        for _ in 0..case.iterations {
            let start = Instant::now();
            let (images, _) = cpu_renderer.render_frame(&lib, &track, case.timestamp_ms);
            let out = cpu_premultiplied(images, case.width, case.height);
            std::hint::black_box(&out);
            cpu_totals.push(start.elapsed().as_secs_f64() * 1000.0);
        }

        let mut gpu_totals = Vec::with_capacity(case.iterations);
        let mut gpu_cpu_part = Vec::with_capacity(case.iterations);
        for _ in 0..case.iterations {
            let start = Instant::now();
            let layers = gpu_renderer.render_gpu_frame(&lib, &track, case.timestamp_ms);
            let cpu_ms = start.elapsed().as_secs_f64() * 1000.0;
            compositor
                .composite_frame_to_view(
                    &device,
                    &queue,
                    &view,
                    case.width,
                    case.height,
                    &layers,
                    wgpu::Color::TRANSPARENT,
                )
                .expect("gpu composite");
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            gpu_totals.push(start.elapsed().as_secs_f64() * 1000.0);
            gpu_cpu_part.push(cpu_ms);
        }

        let mut vec_totals = Vec::with_capacity(case.iterations);
        let mut vec_cpu_part = Vec::with_capacity(case.iterations);
        for _ in 0..case.iterations {
            let start = Instant::now();
            let layers = vec_renderer.render_gpu_frame_vector(&lib, &track, case.timestamp_ms);
            let cpu_ms = start.elapsed().as_secs_f64() * 1000.0;
            compositor
                .composite_frame_to_view(
                    &device,
                    &queue,
                    &view,
                    case.width,
                    case.height,
                    &layers,
                    wgpu::Color::TRANSPARENT,
                )
                .expect("vec composite");
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            vec_totals.push(start.elapsed().as_secs_f64() * 1000.0);
            vec_cpu_part.push(cpu_ms);
        }

        let (cpu_images, _) = cpu_renderer.render_frame(&lib, &track, case.timestamp_ms);
        let expected = cpu_premultiplied(cpu_images, case.width, case.height);
        let vlayers = vec_renderer.render_gpu_frame_vector(&lib, &track, case.timestamp_ms);
        let vec_fills = vlayers
            .iter()
            .filter(|l| matches!(l, GpuLayer::Effect(e) if e.source_segments.is_some() && e.source_stroke.is_none()))
            .count();
        let vec_strokes = vlayers
            .iter()
            .filter(|l| matches!(l, GpuLayer::Effect(e) if e.source_stroke.is_some()))
            .count();
        compositor
            .composite_frame_to_view(
                &device,
                &queue,
                &view,
                case.width,
                case.height,
                &vlayers,
                wgpu::Color::TRANSPARENT,
            )
            .expect("parity vec");
        let actual = readback(&device, &queue, &target, case.width, case.height);
        let mut sum_abs = 0u64;
        let mut max_delta = 0u8;
        for (&e, &a) in expected.iter().zip(&actual) {
            let d = e.abs_diff(a);
            sum_abs += d as u64;
            max_delta = max_delta.max(d);
        }
        let mean_abs = sum_abs as f64 / expected.len() as f64;

        println!(
            "{:<14} vec(fill={:>2},stroke={:>2}) | cpu={:>6.2} | m4={:>6.2} (prep={:>5.2}) | vec={:>6.2} (prep={:>5.2}) ms | mean={:.4} max={}",
            case.name,
            vec_fills,
            vec_strokes,
            percentile(&mut cpu_totals, 0.5),
            percentile(&mut gpu_totals, 0.5),
            percentile(&mut gpu_cpu_part, 0.5),
            percentile(&mut vec_totals, 0.5),
            percentile(&mut vec_cpu_part, 0.5),
            mean_abs,
            max_delta,
        );
    }
}
