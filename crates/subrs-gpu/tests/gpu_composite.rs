use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use subrs_core::parser::parse_script;
use subrs_core::raster::blur::{apply_be, apply_blur};
use subrs_core::{
    GpuEffectLayer, GpuLayer, GpuSweep, ImageKind, Library, LibraryConfig, RenderConfig,
    RenderedImage, Renderer,
};
use subrs_gpu::{GpuCompositeError, GpuCompositor};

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
            eprintln!("skipping subrs-gpu test: no wgpu adapter ({err:?})");
            return None;
        }
    };
    let info = adapter.get_info();
    eprintln!(
        "subrs-gpu test adapter: {:?} {} ({})",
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
        label: Some("subrs-gpu-test-readback"),
        size: (padded as u64) * (height as u64),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("subrs-gpu-test-readback-encoder"),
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
        alpha: std::sync::Arc::new(alpha),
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
        "subrs-gpu parity: max_delta={max_seen}, differing_bytes={differing}/{}",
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

fn synthetic_effect_alpha(w: u32, h: u32) -> Vec<u8> {
    let mut alpha = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            if x >= 3 && x + 3 < w && y >= 3 && y + 3 < h {
                alpha[idx] = ((x * 13 + y * 17 + 41) % 200 + 30) as u8;
            }
            if (x == w / 2 && y >= 4 && y + 4 < h) || (y == h / 2 && x >= 2 && x + 2 < w) {
                alpha[idx] = 255;
            }
        }
    }
    alpha
}

fn effect_layer(x: i32, y: i32, w: u32, h: u32, alpha: Vec<u8>, color: u32) -> GpuEffectLayer {
    GpuEffectLayer {
        x,
        y,
        w,
        h,
        stride: w as usize,
        alpha: std::sync::Arc::new(alpha),
        cutout: None,
        clip: None,
        source_segments: None,
        source_stroke: None,
        cutout_segments: None,
        clip_rect: None,
        clip_segments: None,
        clip_inverse: false,
        color,
        kind: ImageKind::Shadow,
        blur_be: 0,
        blur_sigma: 0.0,
        offset_x: 0,
        offset_y: 0,
        opacity: 1.0,
        sweep: None,
    }
}

fn cpu_finalized_effect_layer(layer: &GpuEffectLayer) -> RenderedImage {
    let w = layer.w as usize;
    let h = layer.h as usize;
    let mut blurred = vec![0u8; w * h];
    for row in 0..h {
        let src = row * layer.stride;
        blurred[row * w..(row + 1) * w].copy_from_slice(&layer.alpha[src..src + w]);
    }
    if layer.blur_be > 0 {
        apply_be(&mut blurred, w, h, layer.blur_be);
    }
    if layer.blur_sigma > 0.0 {
        apply_blur(&mut blurred, w, h, layer.blur_sigma as f64);
    }
    let mut alpha = vec![0u8; w * h];
    for row in 0..h {
        for col in 0..w {
            let src_x = col as i32 - layer.offset_x;
            let src_y = row as i32 - layer.offset_y;
            let mut a = if src_x >= 0 && src_y >= 0 && (src_x as usize) < w && (src_y as usize) < h
            {
                blurred[src_y as usize * w + src_x as usize] as f32
            } else {
                0.0
            };
            if let Some(sweep) = layer.sweep {
                let px = layer.x as f32 + col as f32;
                let f = (sweep.split_x - px).clamp(0.0, 1.0);
                let lit_frac = if sweep.rtl { 1.0 - f } else { f };
                let lit = (a * lit_frac).round();
                a = if sweep.primary {
                    lit
                } else {
                    (a - lit).max(0.0)
                };
            }
            let local = row * layer.stride + col;
            if let Some(cutout) = &layer.cutout {
                a = (a - cutout[local] as f32).max(0.0);
            }
            if let Some(clip) = &layer.clip {
                a = ((a * clip[local] as f32) + 127.0).floor() / 255.0;
            }
            if layer.opacity < 0.9999 {
                a = (a * layer.opacity.clamp(0.0, 1.0) + 0.5).floor();
            }
            alpha[row * w + col] = a.clamp(0.0, 255.0) as u8;
        }
    }
    RenderedImage {
        x: layer.x,
        y: layer.y,
        w: layer.w,
        h: layer.h,
        stride: w,
        alpha: std::sync::Arc::new(alpha),
        color: layer.color,
        kind: layer.kind,
    }
}

fn render_effect_layers(
    gpu: &Gpu,
    compositor: &mut GpuCompositor,
    width: u32,
    height: u32,
    layers: &[GpuEffectLayer],
) -> Vec<u8> {
    let wrapped: Vec<GpuLayer> = layers.iter().cloned().map(GpuLayer::Effect).collect();
    let texture = compositor
        .render_frame_to_texture(
            &gpu.device,
            &gpu.queue,
            width,
            height,
            &wrapped,
            wgpu::Color::TRANSPARENT,
        )
        .unwrap();
    readback(&gpu.device, &gpu.queue, &texture, width, height)
}

#[test]
fn effect_fixtures_match_cpu_reference() {
    with_gpu(|gpu| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![root.join("fixtures/fonts")],
            ..Default::default()
        });
        let cases = [
            ("12_blur_be_large_sigma.ass", 1000),
            ("53_tween_border_blur.ass", 1000),
            ("60_blur_mix.ass", 1000),
            ("89_layoutres_blur.ass", 1000),
            ("90_shadow_neg_alpha.ass", 1000),
            ("16_heavy_typeset_combo.ass", 1800),
            ("100_heavy_layered_combo.ass", 1000),
        ];
        let (w, h) = (1280u32, 720u32);
        let cfg = RenderConfig {
            frame_w: w,
            frame_h: h,
            storage_w: w,
            storage_h: h,
            default_family: Some("Liberation Sans".into()),
            ..Default::default()
        };
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        for (fixture, t) in cases {
            let bytes = std::fs::read(root.join("fixtures").join(fixture)).unwrap();
            let track = parse_script(&bytes);
            let mut cpu = Renderer::new(cfg.clone());
            let (images, _) = cpu.render_frame(&lib, &track, t);
            let expected = cpu_premultiplied(images, w, h);
            let mut gpu_renderer = Renderer::new(cfg.clone());
            let layers = gpu_renderer.render_gpu_frame(&lib, &track, t);
            assert!(
                layers
                    .iter()
                    .any(|layer| matches!(layer, GpuLayer::Effect(_))),
                "{fixture} should emit GPU effect layers"
            );
            let texture = compositor
                .render_frame_to_texture(
                    &gpu.device,
                    &gpu.queue,
                    w,
                    h,
                    &layers,
                    wgpu::Color::TRANSPARENT,
                )
                .unwrap();
            let actual = readback(&gpu.device, &gpu.queue, &texture, w, h);
            eprintln!("{fixture}: layers={}", layers.len());
            assert_pixels_close(&expected, &actual, 2);
        }
    });
}

#[test]
fn synthetic_effect_blur_modes_match_cpu_reference() {
    with_gpu(|gpu| {
        let (width, height) = (40u32, 32u32);
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        let cases = [
            ("be", 2, 0.0f32),
            ("gaussian", 0, 1.4),
            ("box", 0, 5.5),
            ("be_gaussian", 1, 2.5),
        ];
        for (name, be, sigma) in cases {
            let w = 24u32;
            let h = 20u32;
            let mut layer = effect_layer(
                5,
                4,
                w,
                h,
                synthetic_effect_alpha(w, h),
                color(255, 255, 255, 255),
            );
            layer.blur_be = be;
            layer.blur_sigma = sigma;
            let actual =
                render_effect_layers(gpu, &mut compositor, width, height, &[layer.clone()]);
            let expected_image = cpu_finalized_effect_layer(&layer);
            let expected = cpu_premultiplied(&[expected_image], width, height);
            eprintln!("blur mode {name}");
            assert_pixels_close(&expected, &actual, 2);
        }
    });
}

#[test]
fn synthetic_effect_shadow_offset_matches_cpu_reference() {
    with_gpu(|gpu| {
        let (width, height) = (32u32, 28u32);
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        for (offset_x, offset_y) in [(3, -2), (-4, 5)] {
            let w = 20u32;
            let h = 18u32;
            let mut layer = effect_layer(
                6,
                5,
                w,
                h,
                synthetic_effect_alpha(w, h),
                color(20, 140, 220, 220),
            );
            layer.offset_x = offset_x;
            layer.offset_y = offset_y;
            let actual =
                render_effect_layers(gpu, &mut compositor, width, height, &[layer.clone()]);
            let expected_image = cpu_finalized_effect_layer(&layer);
            let expected = cpu_premultiplied(&[expected_image], width, height);
            eprintln!("shadow offset ({offset_x}, {offset_y})");
            assert_pixels_close(&expected, &actual, 2);
        }
    });
}

#[test]
fn synthetic_effect_cutout_clip_opacity_match_cpu_reference() {
    with_gpu(|gpu| {
        let (width, height) = (36u32, 30u32);
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        let w = 28u32;
        let h = 22u32;
        let alpha = synthetic_effect_alpha(w, h);
        let cutout: Vec<u8> = (0..w * h).map(|i| ((i * 7 + 3) % 160) as u8).collect();
        let clip: Vec<u8> = (0..w * h)
            .map(|i| {
                let x = i % w;
                let y = i / w;
                if (x + y) % 3 == 0 { 128 } else { 255 }
            })
            .collect();
        let mut layer = effect_layer(4, 3, w, h, alpha, color(200, 90, 40, 170));
        layer.blur_be = 1;
        layer.blur_sigma = 1.2;
        layer.offset_x = 2;
        layer.offset_y = -1;
        layer.cutout = Some(std::sync::Arc::new(cutout));
        layer.clip = Some(std::sync::Arc::new(clip));
        layer.opacity = 0.6;
        let actual = render_effect_layers(gpu, &mut compositor, width, height, &[layer.clone()]);
        let expected_image = cpu_finalized_effect_layer(&layer);
        let expected = cpu_premultiplied(&[expected_image], width, height);
        assert_pixels_close(&expected, &actual, 2);
    });
}

#[test]
fn line_box_effects_match_cpu_reference() {
    with_gpu(|gpu| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![root.join("fixtures/fonts")],
            ..Default::default()
        });
        let cases = [
            ("03_bord_shad_box3.ass", 1000),
            ("59_borderstyle3_multiline.ass", 1000),
            ("98_border_box_scale.ass", 800),
            ("98_border_box_scale.ass", 1800),
        ];
        let (w, h) = (1280u32, 720u32);
        let cfg = RenderConfig {
            frame_w: w,
            frame_h: h,
            storage_w: w,
            storage_h: h,
            default_family: Some("Liberation Sans".into()),
            ..Default::default()
        };
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        for (fixture, t) in cases {
            let bytes = std::fs::read(root.join("fixtures").join(fixture)).unwrap();
            let track = parse_script(&bytes);
            let mut cpu = Renderer::new(cfg.clone());
            let (images, _) = cpu.render_frame(&lib, &track, t);
            let expected = cpu_premultiplied(images, w, h);
            let mut gpu_renderer = Renderer::new(cfg.clone());
            let layers = gpu_renderer.render_gpu_frame(&lib, &track, t);
            assert!(
                layers.iter().any(|layer| matches!(
                    layer,
                    GpuLayer::Effect(effect)
                        if matches!(effect.kind, ImageKind::Outline | ImageKind::Shadow)
                )),
                "{fixture} should emit line-box GPU effect layers"
            );
            let texture = compositor
                .render_frame_to_texture(
                    &gpu.device,
                    &gpu.queue,
                    w,
                    h,
                    &layers,
                    wgpu::Color::TRANSPARENT,
                )
                .unwrap();
            let actual = readback(&gpu.device, &gpu.queue, &texture, w, h);
            eprintln!("{fixture}@{t}: layers={}", layers.len());
            assert_pixels_close(&expected, &actual, 2);
        }

        let script = r#"[Script Info]
ScriptType: v4.00+
PlayResX: 640
PlayResY: 360
ScaledBorderAndShadow: yes

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Box,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H40008020,&H80000020,0,0,0,0,100,100,0,0,3,5,3,5,24,24,24,1

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:00.00,0:00:05.00,Box,,0,0,0,,{\pos(320,150)\blur1.7\be1\shad6\4a&H40&\clip(30,20,610,330)}Blurred box\Nsecond line
"#;
        let track = parse_script(script.as_bytes());
        let (w, h) = (640u32, 360u32);
        let cfg = RenderConfig {
            frame_w: w,
            frame_h: h,
            storage_w: w,
            storage_h: h,
            default_family: Some("Liberation Sans".into()),
            ..Default::default()
        };
        let mut cpu = Renderer::new(cfg.clone());
        let (images, _) = cpu.render_frame(&lib, &track, 1000);
        let expected = cpu_premultiplied(images, w, h);
        let mut gpu_renderer = Renderer::new(cfg);
        let layers = gpu_renderer.render_gpu_frame(&lib, &track, 1000);
        let box_effects: Vec<&GpuEffectLayer> = layers
            .iter()
            .filter_map(|layer| match layer {
                GpuLayer::Effect(effect)
                    if matches!(effect.kind, ImageKind::Outline | ImageKind::Shadow) =>
                {
                    Some(effect)
                }
                _ => None,
            })
            .collect();
        assert!(
            box_effects
                .iter()
                .any(|effect| effect.blur_be == 1 && effect.blur_sigma > 1.6),
            "box effects should carry deferred be/blur parameters"
        );
        assert!(
            box_effects
                .iter()
                .any(|effect| effect.kind == ImageKind::Shadow && effect.offset_x == 6),
            "box shadow should carry deferred offset"
        );
        let texture = compositor
            .render_frame_to_texture(
                &gpu.device,
                &gpu.queue,
                w,
                h,
                &layers,
                wgpu::Color::TRANSPARENT,
            )
            .unwrap();
        let actual = readback(&gpu.device, &gpu.queue, &texture, w, h);
        assert_pixels_close(&expected, &actual, 2);
    });
}

#[test]
fn karaoke_sweep_with_blur_matches_cpu_reference() {
    with_gpu(|gpu| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![root.join("fixtures/fonts")],
            ..Default::default()
        });
        let cases = [
            ("16_heavy_typeset_combo.ass", 800),
            ("16_heavy_typeset_combo.ass", 2200),
            ("100_heavy_layered_combo.ass", 800),
            ("100_heavy_layered_combo.ass", 2200),
            ("14_karaoke_k_kf_rtl.ass", 1000),
            ("55_karaoke_variants.ass", 1800),
            ("79_karaoke_colors.ass", 1800),
        ];
        let (w, h) = (1280u32, 720u32);
        let base_cfg = RenderConfig {
            frame_w: w,
            frame_h: h,
            storage_w: w,
            storage_h: h,
            default_family: Some("Liberation Sans".into()),
            ..Default::default()
        };
        let mut uncached_cfg = base_cfg.clone();
        uncached_cfg.cache_enabled = false;
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        for (fixture, t) in cases {
            let bytes = std::fs::read(root.join("fixtures").join(fixture)).unwrap();
            let track = parse_script(&bytes);
            for (label, cfg) in [
                ("cached", base_cfg.clone()),
                ("uncached", uncached_cfg.clone()),
            ] {
                let mut cpu = Renderer::new(cfg.clone());
                let (images, _) = cpu.render_frame(&lib, &track, t);
                let expected = cpu_premultiplied(images, w, h);
                let mut gpu_renderer = Renderer::new(cfg);
                let layers = gpu_renderer.render_gpu_frame(&lib, &track, t);
                let sweep_effects = layers
                    .iter()
                    .filter(
                        |layer| matches!(layer, GpuLayer::Effect(effect) if effect.sweep.is_some()),
                    )
                    .count();
                assert!(
                    sweep_effects > 0,
                    "{fixture}@{t} ({label}) should emit GPU sweep effect layers"
                );
                let texture = compositor
                    .render_frame_to_texture(
                        &gpu.device,
                        &gpu.queue,
                        w,
                        h,
                        &layers,
                        wgpu::Color::TRANSPARENT,
                    )
                    .unwrap();
                let actual = readback(&gpu.device, &gpu.queue, &texture, w, h);
                eprintln!(
                    "{fixture}@{t} ({label}): layers={}, sweep_effects={sweep_effects}",
                    layers.len()
                );
                assert_pixels_close(&expected, &actual, 2);
            }
        }
    });
}

#[test]
fn synthetic_effect_sweep_matches_cpu_reference() {
    with_gpu(|gpu| {
        let (width, height) = (40u32, 32u32);
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        let w = 28u32;
        let h = 22u32;
        let alpha = synthetic_effect_alpha(w, h);
        let clip: Vec<u8> = (0..w * h)
            .map(|i| if (i % w) > 2 { 255 } else { 96 })
            .collect();
        for (rtl, primary) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut layer = effect_layer(5, 4, w, h, alpha.clone(), color(240, 120, 40, 200));
            layer.blur_be = 1;
            layer.blur_sigma = 1.5;
            layer.clip = Some(std::sync::Arc::new(clip.clone()));
            layer.opacity = 0.8;
            layer.sweep = Some(GpuSweep {
                split_x: 5.0 + 13.5,
                rtl,
                primary,
            });
            let actual =
                render_effect_layers(gpu, &mut compositor, width, height, &[layer.clone()]);
            let expected_image = cpu_finalized_effect_layer(&layer);
            let expected = cpu_premultiplied(&[expected_image], width, height);
            eprintln!("sweep rtl={rtl} primary={primary}");
            assert_pixels_close(&expected, &actual, 2);
        }
    });
}

#[test]
fn effect_pool_reuses_slots_across_frames() {
    with_gpu(|gpu| {
        let (width, height) = (48u32, 40u32);
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        for iteration in 0..8usize {
            let shapes = [(22u32, 18u32), (26, 14), (18, 22), (28, 20)];
            let (w, h) = shapes[iteration % shapes.len()];
            let alpha = synthetic_effect_alpha(w, h);
            let mut first = effect_layer(4, 5, w, h, alpha.clone(), color(220, 60, 40, 190));
            first.blur_be = match iteration % 4 {
                0 => 0,
                1 => 1,
                2 => 2,
                _ => 0,
            };
            first.blur_sigma = match iteration % 3 {
                0 => 0.0,
                1 => 1.3,
                _ => 4.5,
            };
            first.offset_x = (iteration as i32 % 3) - 1;
            first.offset_y = 1;

            let mut second = effect_layer(12, 8, w, h, alpha.clone(), color(40, 180, 240, 210));
            second.blur_sigma = if iteration % 2 == 0 { 1.8 } else { 0.0 };
            second.opacity = 0.7;
            second.sweep = Some(GpuSweep {
                split_x: 12.0 + w as f32 * 0.6,
                rtl: iteration % 2 == 1,
                primary: iteration % 3 == 0,
            });
            if iteration % 3 != 0 {
                second.cutout = Some(std::sync::Arc::new(
                    (0..w * h)
                        .map(|i| ((i * 5 + iteration as u32) % 96) as u8)
                        .collect(),
                ));
            }
            if iteration % 2 == 1 {
                second.clip = Some(std::sync::Arc::new(
                    (0..w * h)
                        .map(|i| if i % 5 == 0 { 128 } else { 255 })
                        .collect(),
                ));
            }
            let layers = [first, second];
            let wrapped: Vec<GpuLayer> = layers.iter().cloned().map(GpuLayer::Effect).collect();
            let expected_layers: Vec<RenderedImage> =
                layers.iter().map(cpu_finalized_effect_layer).collect();
            let expected = cpu_premultiplied(&expected_layers, width, height);
            for repeat in 0..2 {
                let texture = compositor
                    .render_frame_to_texture(
                        &gpu.device,
                        &gpu.queue,
                        width,
                        height,
                        &wrapped,
                        wgpu::Color::TRANSPARENT,
                    )
                    .unwrap();
                let actual = readback(&gpu.device, &gpu.queue, &texture, width, height);
                eprintln!("pool iteration={iteration} repeat={repeat}");
                assert_pixels_close(&expected, &actual, 2);
            }
        }

        // Queue two distinct frames that reuse the same effect slots before waiting
        // for either result; queue ordering must preserve each frame's uploads.
        let make_frame = |seed: u8, shift: i32| {
            let (w, h) = (24u32, 20u32);
            let mut alpha = synthetic_effect_alpha(w, h);
            for (i, a) in alpha.iter_mut().enumerate() {
                *a = a.saturating_sub(seed.wrapping_mul((i as u8) & 3));
            }
            let mut layer = effect_layer(3 + shift, 4, w, h, alpha, color(250, 80, 30, 180));
            layer.blur_be = 1;
            layer.blur_sigma = 1.1;
            layer.offset_x = shift;
            let expected_image = cpu_finalized_effect_layer(&layer);
            let expected = cpu_premultiplied(&[expected_image], width, height);
            let wrapped = [GpuLayer::Effect(layer)];
            (wrapped, expected)
        };
        let (frame_a, expected_a) = make_frame(17, -2);
        let (frame_b, expected_b) = make_frame(91, 2);
        let tex_a = compositor
            .render_frame_to_texture(
                &gpu.device,
                &gpu.queue,
                width,
                height,
                &frame_a,
                wgpu::Color::TRANSPARENT,
            )
            .unwrap();
        let tex_b = compositor
            .render_frame_to_texture(
                &gpu.device,
                &gpu.queue,
                width,
                height,
                &frame_b,
                wgpu::Color::TRANSPARENT,
            )
            .unwrap();
        let actual_a = readback(&gpu.device, &gpu.queue, &tex_a, width, height);
        let actual_b = readback(&gpu.device, &gpu.queue, &tex_b, width, height);
        eprintln!("pool queued frames");
        assert_pixels_close(&expected_a, &actual_a, 2);
        assert_pixels_close(&expected_b, &actual_b, 2);
    });
}

#[test]
fn validates_effect_layer_buffers() {
    with_gpu(|gpu| {
        let mut compositor =
            GpuCompositor::new(&gpu.device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
        let base = effect_layer(0, 0, 4, 2, vec![255; 8], color(255, 255, 255, 255));

        let mut bad_stride = base.clone();
        bad_stride.stride = 3;
        bad_stride.alpha = std::sync::Arc::new(vec![255; 6]);
        let mut short_alpha = base.clone();
        short_alpha.alpha = std::sync::Arc::new(vec![255; 7]);
        let mut short_cutout = base.clone();
        short_cutout.cutout = Some(std::sync::Arc::new(vec![0; 7]));
        let mut short_clip = base.clone();
        short_clip.clip = Some(std::sync::Arc::new(vec![0; 7]));
        let mut too_wide = base.clone();
        let max_dim = gpu.device.limits().max_texture_dimension_2d;
        too_wide.w = max_dim + 1;
        too_wide.stride = too_wide.w as usize;
        too_wide.alpha = std::sync::Arc::new(vec![0; too_wide.stride * too_wide.h as usize]);

        for (name, layer) in [
            ("stride", bad_stride),
            ("alpha", short_alpha),
            ("cutout", short_cutout),
            ("clip", short_clip),
        ] {
            let wrapped = [GpuLayer::Effect(layer)];
            let err = compositor
                .render_frame_to_texture(
                    &gpu.device,
                    &gpu.queue,
                    8,
                    8,
                    &wrapped,
                    wgpu::Color::TRANSPARENT,
                )
                .unwrap_err();
            assert!(
                matches!(err, GpuCompositeError::InvalidLayer { index: 0, .. }),
                "{name} case returned {err:?}"
            );
        }

        let wrapped = [GpuLayer::Effect(too_wide.clone())];
        let err = compositor
            .render_frame_to_texture(
                &gpu.device,
                &gpu.queue,
                8,
                8,
                &wrapped,
                wgpu::Color::TRANSPARENT,
            )
            .unwrap_err();
        assert!(matches!(
            err,
            GpuCompositeError::LayerTooLarge { index: 0, .. }
        ));
    });
}
