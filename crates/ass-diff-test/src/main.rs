mod metrics;
mod ref_libass;

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use ass_core::{parser, Library, LibraryConfig, RenderConfig, Renderer};
use serde::{Deserialize, Serialize};

use crate::metrics::{
    alpha_bbox, bbox_delta_px, composite_layers, ssim_rgb_union_bbox, write_side_by_side_png,
    RgbaLayer,
};

#[derive(Debug, Deserialize)]
struct Manifest {
    fixture: Vec<FixtureEntry>,
}

#[derive(Debug, Deserialize)]
struct FixtureEntry {
    name: String,
    file: String,
    category: String,
    width: u32,
    height: u32,
    timestamps_ms: Vec<i64>,
}

#[derive(Debug, Serialize)]
struct ReportRow {
    fixture: String,
    category: String,
    t_ms: i64,
    ssim_rgb: f64,
    bbox_delta_px: Option<i32>,
    ref_bbox: Option<(i32, i32, i32, i32)>,
    rust_bbox: Option<(i32, i32, i32, i32)>,
    passed: bool,
}

fn parse_args() -> (PathBuf, PathBuf, bool, bool) {
    let mut fixtures = PathBuf::from("fixtures");
    let mut out = PathBuf::from("target/diff");
    let mut save_all = false;
    let mut report_only = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fixtures" => {
                if let Some(v) = args.next() {
                    fixtures = PathBuf::from(v);
                }
            }
            "--out" => {
                if let Some(v) = args.next() {
                    out = PathBuf::from(v);
                }
            }
            "--save-all" => save_all = true,
            "--report-only" => report_only = true,
            _ => {}
        }
    }
    (fixtures, out, save_all, report_only)
}

fn main() -> ExitCode {
    let (fixtures_dir, out_dir, save_all, report_only) = parse_args();
    if let Err(e) = fs::create_dir_all(&out_dir) {
        eprintln!("failed to create {}: {e}", out_dir.display());
        return ExitCode::FAILURE;
    }

    let manifest_path = fixtures_dir.join("manifest.toml");
    let manifest_str = match fs::read_to_string(&manifest_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to read {}: {e}", manifest_path.display());
            return ExitCode::FAILURE;
        }
    };
    let manifest: Manifest = match toml::from_str(&manifest_str) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("failed to parse manifest: {e}");
            return ExitCode::FAILURE;
        }
    };

    let fonts_dir = fixtures_dir.join("fonts");
    let lib = Library::new(LibraryConfig {
        scan_system_fonts: false,
        extra_font_dirs: vec![fonts_dir.clone()],
        ..Default::default()
    });

    let mut rows = Vec::new();
    let mut any_failed = false;

    for fx in &manifest.fixture {
        let ass_path = fixtures_dir.join(&fx.file);
        let bytes = match fs::read(&ass_path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("failed to read {}: {e}", ass_path.display());
                return ExitCode::FAILURE;
            }
        };
        let track = parser::parse_script(&bytes);
        let mut renderer = Renderer::new(RenderConfig {
            frame_w: fx.width,
            frame_h: fx.height,
            storage_w: fx.width,
            storage_h: fx.height,
            ..Default::default()
        });

        for &t_ms in &fx.timestamps_ms {
            let ref_layers = match ref_libass::render_with_libass(
                &ass_path, &fonts_dir, fx.width, fx.height, t_ms,
            ) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("libass reference error on {}: {e}", fx.name);
                    return ExitCode::FAILURE;
                }
            };
            let (rust_imgs, _) = renderer.render_frame(&lib, &track, t_ms);
            let rust_layers: Vec<RgbaLayer> = rust_imgs
                .iter()
                .map(|img| RgbaLayer {
                    x: img.x,
                    y: img.y,
                    w: img.w,
                    h: img.h,
                    stride: img.stride,
                    alpha: img.alpha.clone(),
                    color: img.color,
                })
                .collect();

            let ref_rgba = composite_layers(fx.width, fx.height, &ref_layers);
            let rust_rgba = composite_layers(fx.width, fx.height, &rust_layers);
            let ref_bbox = alpha_bbox(fx.width, fx.height, &ref_rgba, 8);
            let rust_bbox = alpha_bbox(fx.width, fx.height, &rust_rgba, 8);
            let delta = bbox_delta_px(ref_bbox, rust_bbox);
            let ssim = ssim_rgb_union_bbox(fx.width, fx.height, &ref_rgba, &rust_rgba);

            let (min_ssim, max_delta) = if fx.category == "dialogue" {
                (0.96, 2)
            } else {
                (0.95, 4)
            };
            let passed = ssim >= min_ssim && delta.is_some_and(|d| d <= max_delta);
            if !passed {
                any_failed = true;
            }
            if !passed || save_all {
                let png_path = out_dir.join(format!("{}_{}ms_diff.png", fx.name, t_ms));
                if let Err(e) =
                    write_side_by_side_png(&png_path, fx.width, fx.height, &ref_rgba, &rust_rgba)
                {
                    eprintln!("failed to write {}: {e}", png_path.display());
                }
            }
            println!(
                "[{}] {} @ {}ms: SSIM_RGB={:.4}, bbox_delta={:?}, ref_bbox={:?}, rust_bbox={:?}",
                if passed { "PASS" } else { "DIFF" },
                fx.name,
                t_ms,
                ssim,
                delta,
                ref_bbox,
                rust_bbox
            );
            rows.push(ReportRow {
                fixture: fx.name.clone(),
                category: fx.category.clone(),
                t_ms,
                ssim_rgb: ssim,
                bbox_delta_px: delta,
                ref_bbox,
                rust_bbox,
                passed,
            });
        }
    }

    let report_path: PathBuf = out_dir.join("report.json");
    if let Ok(json) = serde_json::to_string_pretty(&rows) {
        let _ = fs::write(&report_path, json);
        println!("wrote {}", report_path.display());
    }
    if any_failed && !report_only {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
