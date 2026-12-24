//! Single-thread release benchmark harness (`1920x1080`, warmup 20, median 100 iters).

use std::fs;
use std::path::Path;
use std::time::Instant;

use ass_core::{parser, ChangeKind, Library, LibraryConfig, RenderConfig, Renderer};

fn median_ms(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = samples.len() / 2;
    if samples.len().is_multiple_of(2) && mid > 0 {
        (samples[mid - 1] + samples[mid]) * 0.5
    } else {
        samples[mid]
    }
}

pub fn run_bench(fixtures_dir: &Path, cache_enabled: bool, category_filter: Option<&str>) -> bool {
    let fonts_dir = fixtures_dir.join("fonts");
    let lib = Library::new(LibraryConfig {
        scan_system_fonts: false,
        extra_font_dirs: vec![fonts_dir],
        ..Default::default()
    });

    let cases = [
        ("dialogue", "01_dialogue_latin.ass", 1920, 1080, 1000i64, false, 2.0f64),
        ("typesetting", "16_heavy_typeset_combo.ass", 1920, 1080, 1800i64, false, 10.0f64),
        ("static", "01_dialogue_latin.ass", 1920, 1080, 1000i64, true, 0.1f64),
        ("dialogue_4k", "01_dialogue_latin.ass", 3840, 2160, 1000i64, false, 4.0f64),
        ("typeset_4k", "16_heavy_typeset_combo.ass", 3840, 2160, 1800i64, false, 40.0f64),
    ];

    println!(
        "=== subass-rs bench (single-thread release, cache_enabled={cache_enabled}) ==="
    );
    let mut all_ok = true;
    for (cat, file, w, h, t_ms, static_repeat, target_ms) in cases {
        if let Some(f) = category_filter
            && f != cat
        {
            continue;
        }
        let path = fixtures_dir.join(file);
        let Ok(bytes) = fs::read(&path) else {
            eprintln!("bench: missing {}", path.display());
            return false;
        };
        let track = parser::parse_script(&bytes);
        let mut renderer = Renderer::new(RenderConfig {
            frame_w: w,
            frame_h: h,
            storage_w: w,
            storage_h: h,
            cache_enabled,
            ..Default::default()
        });

        // Warmup 20 iterations.
        for i in 0..20 {
            let ts = if static_repeat { t_ms } else { t_ms + i };
            let _ = renderer.render_frame(&lib, &track, ts);
        }

        let mut samples = Vec::with_capacity(100);
        let mut unchanged_hits = 0usize;
        for i in 0..100 {
            let ts = if static_repeat { t_ms } else { t_ms + i + 100 };
            let t0 = Instant::now();
            let (_, kind) = renderer.render_frame(&lib, &track, ts);
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if kind == ChangeKind::Unchanged {
                unchanged_hits += 1;
            }
            samples.push(elapsed_ms);
        }

        let med = median_ms(&mut samples);
        let min = samples[0];
        let p95 = samples[95];
        let ok = if cache_enabled { med <= target_ms } else { true };
        if !ok {
            all_ok = false;
        }
        println!(
            "[{}] {:12} {:4}x{:<4} {:28} median={:.3}ms  min={:.3}ms  p95={:.3}ms  target<={:.2}ms  unchanged={}/100",
            if ok { "OK" } else { "SLOW" },
            cat,
            w,
            h,
            file,
            med,
            min,
            p95,
            target_ms,
            unchanged_hits
        );
    }
    all_ok
}
