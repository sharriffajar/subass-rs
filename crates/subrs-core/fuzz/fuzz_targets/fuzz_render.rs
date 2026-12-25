#![no_main]

use std::sync::OnceLock;

use subrs_core::{AspectMode, Library, LibraryConfig, Margins, RenderConfig, Renderer, parser};
use libfuzzer_sys::fuzz_target;

const FONT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../fixtures/fonts/LiberationSans-Regular.ttf"
));
const HEADER_LEN: usize = 20;
const MAX_SCRIPT_BYTES: usize = 64 * 1024;

static LIB: OnceLock<Library> = OnceLock::new();

fn library() -> &'static Library {
    LIB.get_or_init(|| {
        let mut lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            ..Default::default()
        });
        assert!(lib.add_memory_font("Liberation Sans", FONT.to_vec()));
        lib
    })
}

fn byte(data: &[u8], idx: usize) -> u8 {
    data.get(idx).copied().unwrap_or(0)
}

fn u16_at(data: &[u8], idx: usize) -> u16 {
    u16::from_le_bytes([byte(data, idx), byte(data, idx + 1)])
}

fn u32_at(data: &[u8], idx: usize) -> u32 {
    u32::from_le_bytes([
        byte(data, idx),
        byte(data, idx + 1),
        byte(data, idx + 2),
        byte(data, idx + 3),
    ])
}

fn synthetic_script(payload: &[u8]) -> Vec<u8> {
    // Long single-line synthetic text is disproportionately slow to shape/raster
    // and does not improve tag/parser coverage, so bound the embedded text.
    let text = String::from_utf8_lossy(&payload[..payload.len().min(192)]);
    let mut script = String::with_capacity(text.len() + 640);
    script.push_str(
        "[Script Info]\n\
         ScriptType: v4.00+\n\
         PlayResX: 320\n\
         PlayResY: 180\n\
         WrapStyle: 0\n\
         ScaledBorderAndShadow: yes\n\
         \n\
         [V4+ Styles]\n\
         Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
         Style: Default,Liberation Sans,24,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,12,12,12,1\n\
         \n\
         [Events]\n\
         Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
         Dialogue: 0,0:00:00.00,0:05:00.00,Default,,0,0,0,,",
    );
    for ch in text.chars() {
        match ch {
            '\r' | '\n' => script.push_str("\\N"),
            '\0' => script.push(' '),
            _ => script.push(ch),
        }
    }
    script.push('\n');
    script.into_bytes()
}

fuzz_target!(|data: &[u8]| {
    if data.len() > MAX_SCRIPT_BYTES {
        return;
    }
    if data.is_empty() {
        return;
    }

    let payload = if data.len() > HEADER_LEN {
        &data[HEADER_LEN..]
    } else {
        &[][..]
    };
    let track = if byte(data, 0) % 3 == 0 {
        parser::parse_script(payload)
    } else {
        let script = synthetic_script(payload);
        parser::parse_script(&script)
    };

    let frame_w = 32 + (u32::from(u16_at(data, 1)) % 224);
    let frame_h = 32 + (u32::from(u16_at(data, 3)) % 144);
    let (storage_w, storage_h) = match byte(data, 5) % 4 {
        0 => (frame_w, frame_h),
        1 => (0, 0),
        2 => (
            16 + (u32::from(u16_at(data, 6)) % 640),
            16 + (u32::from(u16_at(data, 8)) % 480),
        ),
        _ => (frame_w * 2, frame_h * 2),
    };
    let aspect_mode = match byte(data, 5) % 3 {
        0 => AspectMode::Default,
        1 => AspectMode::PixelAspect,
        _ => AspectMode::Ratio,
    };
    let par = 0.25 + (byte(data, 7) as f32 / 255.0) * 4.0;
    let dar = 0.5 + (byte(data, 8) as f32 / 255.0) * 3.5;
    let sar = 0.5 + (byte(data, 9) as f32 / 255.0) * 3.5;
    let margins = Margins {
        top: i32::from(byte(data, 10)) - 32,
        bottom: i32::from(byte(data, 11)) - 32,
        left: i32::from(byte(data, 12)) - 32,
        right: i32::from(byte(data, 13)) - 32,
    };
    let cache_enabled = byte(data, 14) & 1 != 0;
    let selective_style_override = if byte(data, 15) & 1 != 0 {
        track.styles.first().cloned()
    } else {
        None
    };

    let cfg = RenderConfig {
        frame_w,
        frame_h,
        storage_w,
        storage_h,
        par,
        dar,
        sar,
        aspect_mode,
        font_scale: 0.5 + (byte(data, 16) as f32 / 255.0) * 2.5,
        line_spacing: (i32::from(byte(data, 17)) - 64) as f32 / 4.0,
        line_position: (i32::from(byte(data, 18)) - 64) as f64,
        margins,
        use_margins: byte(data, 19) & 1 != 0,
        cache_enabled,
        selective_style_override,
        selective_override_bits: i32::from(byte(data, 16)) & 0x1f,
        default_family: if byte(data, 17) & 1 != 0 {
            Some("Liberation Sans".into())
        } else {
            None
        },
        ..Default::default()
    };

    let lib = library();
    let mut renderer = Renderer::new(cfg.clone());
    let now = i64::from(u32_at(data, 0) % 300_001);

    let mut render_times = vec![now, now + 250];
    if byte(data, 18) & 1 != 0 {
        // Repeat the timestamp to exercise the unchanged-frame cache path.
        render_times.push(now);
    }
    for t in render_times {
        let (images, _) = renderer.render_frame(lib, &track, t);
        for img in images {
            assert!(img.w > 0 && img.h > 0);
            assert!(img.stride >= img.w as usize);
            assert_eq!(img.alpha.len(), img.stride * img.h as usize);
            assert!(img.x >= 0 && img.y >= 0);
            assert!(img.x as i64 + img.w as i64 <= cfg.frame_w as i64);
            assert!(img.y as i64 + img.h as i64 <= cfg.frame_h as i64);
        }
    }

    if byte(data, 19) & 3 == 0 {
        // Also exercise a config update and cache invalidation path.
        let mut toggled = cfg.clone();
        toggled.cache_enabled = !cfg.cache_enabled;
        toggled.font_scale = cfg.font_scale + 0.25;
        renderer.set_config(toggled);
        let (images, _) = renderer.render_frame(lib, &track, now + 500);
        assert!(images.len() < 100_000);
    }
});
