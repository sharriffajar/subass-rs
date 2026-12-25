use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use ass_core::parser::parse_script;
use ass_core::{ImageKind, Library, LibraryConfig, RenderConfig, RenderedImage, Renderer};
use ass_gpu::{GpuCompositeError, GpuCompositor};

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn create_gpu() -> Option<Gpu> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }));
    let adapter = match adapter {
        Ok(adapter) => adapter,
        Err(err) => {
            assert!(
                std::env::var_os("ASS_GPU_REQUIRE_DEVICE").is_none(),
                "ASS_GPU_REQUIRE_DEVICE is set but no wgpu adapter was found: {err:?}"
            );
            eprintln!("skipping ass-gpu test: no wgpu adapter ({err:?})");
            return None;
        }
    };
    let info = adapter.get_info();
    eprintln!(
        "ass-gpu test adapter: {:?} {} ({})",
        info.backend, info.name, info.driver
    );
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("request wgpu device");
    Some(Gpu { device, queue })
}

fn with_gpu(body: impl FnOnce(&Gpu)) {
    // Colab's NVIDIA Vulkan driver can segfault when tests concurrently create
    // and tear down multiple devices, so serialize tests and reuse one device.
    static LOCK: OnceLock<Mutex<Option<Option<Gpu>>>> = OnceLock::new();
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
        label: Some("ass-gpu-test-readback"),
        size: (padded as u64) * (height as u64),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("ass-gpu-test-readback-encoder"),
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

fn color(r: u8, g: u8, b: u8, alpha: u8) -> u32 {
    ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (255 - alpha as u32)
}

#[allow(clippy::too_many_arguments)]
fn layer(
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    stride: usize,
    alpha: Vec<u8>,
    color: u32,
    kind: ImageKind,
) -> RenderedImage {
    RenderedImage {
        x,
        y,
        w,
        h,
        stride,
        alpha,
        color,
        kind,
    }
}

fn pattern_alpha(w: u32, h: u32, stride: usize, seed: u32) -> Vec<u8> {
    let mut data = vec![0u8; stride * h as usize];
    for row in 0..h {
        for col in 0..w {
            let v = (col * 13 + row * 29 + seed) % 256;
            data[row as usize * stride + col as usize] = v as u8;
        }
    }
    data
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

fn assert_pixels_close(expected: &[u8], actual: &[u8], max_delta: u8) {
    assert_eq!(expected.len(), actual.len());
    let mut max_seen = 0u8;
    let mut differing = 0usize;
    for (i, (&e, &a)) in expected.iter().zip(actual).enumerate() {
        let d = e.abs_diff(a);
        if d > 0 {
            differing += 1;
        }
        if d > max_seen {
            max_seen = d;
        }
        assert!(
            d <= max_delta,
            "pixel byte {i} differs: expected {e}, got {a}, delta {d} > {max_delta}"
        );
    }
    eprintln!(
        "ass-gpu parity: max_delta={max_seen}, differing_bytes={differing}/{}",
        expected.len()
    );
}

#[test]
fn synthetic_layers_match_cpu_reference() {
    with_gpu(|gpu| {
        let width = 64;
        let height = 48;
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();

        let stride = 30usize;
        let layers = vec![
            layer(
                4,
                5,
                20,
                12,
                20,
                pattern_alpha(20, 12, 20, 1),
                color(255, 32, 16, 255),
                ImageKind::Character,
            ),
            layer(
                14,
                10,
                24,
                20,
                stride,
                pattern_alpha(24, 20, stride, 7),
                color(20, 90, 255, 180),
                ImageKind::Outline,
            ),
            layer(
                -8,
                -6,
                30,
                20,
                32,
                pattern_alpha(30, 20, 32, 19),
                color(10, 220, 40, 90),
                ImageKind::Shadow,
            ),
            layer(
                70,
                50,
                8,
                8,
                8,
                pattern_alpha(8, 8, 8, 3),
                color(255, 255, 0, 255),
                ImageKind::Outline,
            ),
        ];

        let texture = compositor
            .render_to_texture(
                &gpu.device,
                &gpu.queue,
                width,
                height,
                &layers,
                wgpu::Color::TRANSPARENT,
            )
            .unwrap();
        let actual = readback(&gpu.device, &gpu.queue, &texture, width, height);
        let expected = cpu_premultiplied(&layers, width, height);
        assert!(actual.iter().any(|&v| v != 0));
        assert_pixels_close(&expected, &actual, 2);
    });
}

#[test]
fn bgra_output_swaps_channels() {
    with_gpu(|gpu| {
        let width = 32;
        let height = 24;
        let layers = vec![layer(
            3,
            2,
            20,
            16,
            20,
            pattern_alpha(20, 16, 20, 5),
            color(200, 50, 10, 255),
            ImageKind::Character,
        )];
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Bgra8Unorm).unwrap();
        let texture = compositor
            .render_to_texture(
                &gpu.device,
                &gpu.queue,
                width,
                height,
                &layers,
                wgpu::Color::TRANSPARENT,
            )
            .unwrap();
        let mut actual = readback(&gpu.device, &gpu.queue, &texture, width, height);
        let expected = cpu_premultiplied(&layers, width, height);
        for pixel in actual.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        assert_pixels_close(&expected, &actual, 2);
    });
}

#[test]
fn fixture_frame_matches_cpu_reference() {
    with_gpu(|gpu| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ass_path = root.join("fixtures/01_dialogue_latin.ass");
        let fonts_dir = root.join("fixtures/fonts");
        let bytes = std::fs::read(&ass_path).expect("read fixture");
        let track = parse_script(&bytes);
        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![fonts_dir],
            ..Default::default()
        });
        let (width, height) = (1280u32, 720u32);
        let mut renderer = Renderer::new(RenderConfig {
            frame_w: width,
            frame_h: height,
            storage_w: width,
            storage_h: height,
            default_family: Some("Liberation Sans".into()),
            ..Default::default()
        });
        let (layers, _) = renderer.render_frame(&lib, &track, 1000);
        assert!(!layers.is_empty(), "fixture should produce subtitle layers");

        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        let texture = compositor
            .render_to_texture(
                &gpu.device,
                &gpu.queue,
                width,
                height,
                layers,
                wgpu::Color::TRANSPARENT,
            )
            .unwrap();
        let actual = readback(&gpu.device, &gpu.queue, &texture, width, height);
        let expected = cpu_premultiplied(layers, width, height);
        assert!(actual.iter().any(|&v| v != 0));
        assert_pixels_close(&expected, &actual, 2);
    });
}

#[test]
fn empty_layers_clear_target() {
    with_gpu(|gpu| {
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        let texture = compositor
            .render_to_texture(
                &gpu.device,
                &gpu.queue,
                8,
                8,
                &[],
                wgpu::Color {
                    r: 0.25,
                    g: 0.5,
                    b: 0.75,
                    a: 1.0,
                },
            )
            .unwrap();
        let pixels = readback(&gpu.device, &gpu.queue, &texture, 8, 8);
        for px in pixels.as_chunks::<4>().0 {
            assert!(px[0].abs_diff(64) <= 1);
            assert!(px[1].abs_diff(127) <= 1 || px[1].abs_diff(128) <= 1);
            assert!(px[2].abs_diff(191) <= 1);
            assert_eq!(px[3], 255);
        }
    });
}

#[test]
fn validates_format_target_and_layers() {
    with_gpu(|gpu| {
        assert!(matches!(
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8UnormSrgb),
            Err(GpuCompositeError::UnsupportedFormat(
                wgpu::TextureFormat::Rgba8UnormSrgb
            ))
        ));

        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        assert!(matches!(
            compositor.render_to_texture(
                &gpu.device,
                &gpu.queue,
                0,
                4,
                &[],
                wgpu::Color::TRANSPARENT
            ),
            Err(GpuCompositeError::InvalidTargetSize {
                width: 0,
                height: 4
            })
        ));

        let bad_stride = layer(
            0,
            0,
            4,
            2,
            3,
            vec![0; 6],
            color(255, 255, 255, 255),
            ImageKind::Character,
        );
        assert!(matches!(
            compositor.render_to_texture(
                &gpu.device,
                &gpu.queue,
                8,
                8,
                &[bad_stride],
                wgpu::Color::TRANSPARENT
            ),
            Err(GpuCompositeError::InvalidLayer { index: 0, .. })
        ));

        let short_alpha = layer(
            0,
            0,
            4,
            2,
            4,
            vec![0; 4],
            color(255, 255, 255, 255),
            ImageKind::Character,
        );
        assert!(matches!(
            compositor.render_to_texture(
                &gpu.device,
                &gpu.queue,
                8,
                8,
                &[short_alpha],
                wgpu::Color::TRANSPARENT
            ),
            Err(GpuCompositeError::InvalidLayer { index: 0, .. })
        ));

        let max_dim = gpu.device.limits().max_texture_dimension_2d;
        let too_wide = layer(
            0,
            0,
            max_dim + 1,
            1,
            (max_dim + 1) as usize,
            vec![255; (max_dim + 1) as usize],
            color(255, 255, 255, 255),
            ImageKind::Character,
        );
        assert!(matches!(
            compositor.render_to_texture(
                &gpu.device,
                &gpu.queue,
                8,
                8,
                &[too_wide],
                wgpu::Color::TRANSPARENT
            ),
            Err(GpuCompositeError::LayerTooLarge { index: 0, .. })
        ));
    });
}
