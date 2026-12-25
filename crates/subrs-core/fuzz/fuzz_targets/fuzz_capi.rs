#![no_main]

use std::ffi::{CString, c_char, c_int};
use std::ptr;

use subrs_capi::exports::*;
use subrs_capi::types::{ASS_Image, ASS_Track};
use libfuzzer_sys::fuzz_target;

const FONT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../fixtures/fonts/LiberationSans-Regular.ttf"
));
const HEADER_LEN: usize = 20;
const MAX_SCRIPT_BYTES: usize = 64 * 1024;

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

fn cstring(bytes: &[u8]) -> CString {
    let cleaned: Vec<u8> = bytes
        .iter()
        .copied()
        .map(|b| if b == 0 { b' ' } else { b })
        .take(128)
        .collect();
    CString::new(cleaned).unwrap_or_else(|_| CString::new("Default").unwrap())
}

fn synthetic_script(payload: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(&payload[..payload.len().min(192)]);
    let mut script = String::with_capacity(text.len() + 700);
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

unsafe fn inspect_images(mut img: *mut ASS_Image) {
    let mut n = 0usize;
    while !img.is_null() && n < 4096 {
        let im = unsafe { &*img };
        assert!(im.w >= 0 && im.h >= 0);
        assert!(im.stride >= im.w);
        if im.w > 0 && im.h > 0 {
            assert!(!im.bitmap.is_null());
            let last = (im.h as usize - 1) * im.stride as usize + (im.w as usize - 1);
            let _ = unsafe { *im.bitmap };
            let _ = unsafe { *im.bitmap.add(last) };
        }
        assert!(im.next != img);
        img = im.next;
        n += 1;
    }
    assert!(n < 4096);
}

unsafe fn render_at(renderer: *mut subrs_capi::types::ASS_Renderer, track: *mut ASS_Track, now: i64) {
    let mut detect_change = 0 as c_int;
    let images = unsafe { ass_render_frame(renderer, track, now, &mut detect_change) };
    unsafe { inspect_images(images) };
    assert!(detect_change == 0 || detect_change == 2);
    let images = unsafe { ass_render_frame(renderer, track, now, ptr::null_mut()) };
    unsafe { inspect_images(images) };
}

unsafe fn null_safety_checks() {
    unsafe {
        let mut change = 0;
        ass_library_done(ptr::null_mut());
        ass_set_fonts_dir(ptr::null_mut(), ptr::null());
        ass_set_extract_fonts(ptr::null_mut(), 1);
        ass_set_style_overrides(ptr::null_mut(), ptr::null_mut());
        ass_set_message_cb(ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        ass_add_font(ptr::null_mut(), ptr::null(), ptr::null(), 0);
        ass_clear_fonts(ptr::null_mut());
        ass_renderer_done(ptr::null_mut());
        ass_set_frame_size(ptr::null_mut(), 320, 180);
        ass_set_storage_size(ptr::null_mut(), 320, 180);
        ass_set_shaper(ptr::null_mut(), 0);
        ass_set_margins(ptr::null_mut(), 0, 0, 0, 0);
        ass_set_use_margins(ptr::null_mut(), 1);
        ass_set_aspect_ratio(ptr::null_mut(), 16.0, 9.0);
        ass_set_pixel_aspect(ptr::null_mut(), 1.0);
        ass_set_font_scale(ptr::null_mut(), 1.0);
        ass_set_hinting(ptr::null_mut(), 0);
        ass_set_line_spacing(ptr::null_mut(), 0.0);
        ass_set_line_position(ptr::null_mut(), 0.0);
        ass_set_cache_limits(ptr::null_mut(), 1, 1);
        assert_eq!(ass_fonts_update(ptr::null_mut()), 0);
        ass_set_fonts(ptr::null_mut(), ptr::null(), ptr::null(), 0, ptr::null(), 1);
        ass_set_selective_style_override(ptr::null_mut(), ptr::null_mut());
        ass_set_selective_style_override_enabled(ptr::null_mut(), 0);
        // Matches libass 0.17.x: ass_new_track does not dereference its library
        // argument, so a null library still yields a track that can be freed.
        let null_lib_track = ass_new_track(ptr::null_mut());
        assert!(!null_lib_track.is_null());
        ass_free_track(null_lib_track);
        assert_eq!(ass_alloc_style(ptr::null_mut()), -1);
        assert_eq!(ass_alloc_event(ptr::null_mut()), -1);
        ass_free_style(ptr::null_mut(), 0);
        ass_free_event(ptr::null_mut(), 0);
        ass_flush_events(ptr::null_mut());
        ass_set_check_readorder(ptr::null_mut(), 1);
        assert_eq!(ass_track_set_feature(ptr::null_mut(), 0, 1), -1);
        ass_process_data(ptr::null_mut(), ptr::null_mut(), 0);
        ass_process_codec_private(ptr::null_mut(), ptr::null_mut(), 0);
        ass_process_chunk(ptr::null_mut(), ptr::null_mut(), 0, 0, 1);
        ass_process_force_style(ptr::null_mut());
        assert_eq!(
            ass_read_styles(ptr::null_mut(), ptr::null_mut(), ptr::null_mut()),
            1
        );
        assert!(ass_read_memory(ptr::null_mut(), ptr::null_mut(), 0, ptr::null_mut()).is_null());
        assert!(ass_read_file(ptr::null_mut(), ptr::null_mut(), ptr::null_mut()).is_null());
        assert_eq!(ass_step_sub(ptr::null_mut(), 0, 1), 0);
        let p = ass_malloc(16);
        assert!(!p.is_null());
        ass_free(p);
        ass_free(ptr::null_mut());
        assert!(ass_render_frame(ptr::null_mut(), ptr::null_mut(), 0, &mut change).is_null());
        assert_eq!(change, 0);
        let _ = ass_library_version();
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() > MAX_SCRIPT_BYTES || data.is_empty() {
        return;
    }
    let mode = byte(data, 0) % 4;
    if mode == 3 {
        unsafe {
            null_safety_checks();
            let lib = ass_library_init();
            assert!(!lib.is_null());
            let nonexistent = CString::new("/nonexistent/subass-fuzz/fonts").unwrap();
            ass_set_fonts_dir(lib, nonexistent.as_ptr());
            ass_set_extract_fonts(lib, c_int::from(byte(data, 1) & 1 != 0));
            ass_set_message_cb(lib, ptr::null_mut(), ptr::null_mut());
            ass_set_style_overrides(lib, ptr::null_mut());
            let family = CString::new("Liberation Sans").unwrap();
            let cp = CString::new("BOGUS-CODEPAGE").unwrap();
            let bad_path = CString::new("/nonexistent/subass-fuzz/script.ass").unwrap();
            let mut buf = [0u8; 1];
            let track = ass_read_memory(
                lib,
                buf.as_mut_ptr() as *mut c_char,
                0,
                cp.as_ptr() as *mut c_char,
            );
            assert!(track.is_null());
            let track = ass_read_file(
                lib,
                bad_path.as_ptr() as *mut c_char,
                cp.as_ptr() as *mut c_char,
            );
            assert!(track.is_null());
            let renderer = ass_renderer_init(lib);
            assert!(!renderer.is_null());
            ass_set_fonts(renderer, ptr::null(), family.as_ptr(), 0, ptr::null(), 1);
            ass_set_shaper(renderer, c_int::from(byte(data, 2) % 3));
            ass_set_hinting(renderer, c_int::from(byte(data, 3) % 3));
            assert_eq!(ass_fonts_update(renderer), 1);
            ass_set_selective_style_override_enabled(renderer, 0);
            ass_renderer_done(renderer);
            ass_clear_fonts(lib);
            ass_library_done(lib);
            return;
        }
    }

    let payload = if data.len() > HEADER_LEN {
        &data[HEADER_LEN..]
    } else {
        &[][..]
    };
    let wrap = byte(data, 1) & 1 != 0;
    let script = if wrap {
        synthetic_script(payload)
    } else {
        payload.to_vec()
    };
    let codepage_names = [
        "UTF-8",
        "WINDOWS-1252",
        "SHIFT_JIS",
        "GBK",
        "BIG5",
        "EUC-KR",
        "BOGUS-CODEPAGE",
    ];
    let cp = CString::new(codepage_names[byte(data, 2) as usize % codepage_names.len()]).unwrap();
    let family = CString::new("Liberation Sans").unwrap();
    let font_name = CString::new("Liberation Sans").unwrap();
    let override_entry = cstring(payload);
    let override_key = match byte(data, 3) % 6 {
        0 => "Default.FontSize=",
        1 => "Default.FontName=",
        2 => "Default.WrapStyle=",
        3 => "Default.Alignment=",
        4 => "Default.PrimaryColour=",
        _ => "PlayResX=",
    };
    let override_text = cstring(
        format!(
            "{override_key}{}",
            override_entry.to_string_lossy().replace('=', "_")
        )
        .as_bytes(),
    );

    unsafe {
        let lib = ass_library_init();
        assert!(!lib.is_null());
        ass_add_font(
            lib,
            font_name.as_ptr() as *const c_char,
            FONT.as_ptr() as *const c_char,
            FONT.len() as c_int,
        );
        ass_set_extract_fonts(lib, c_int::from(byte(data, 4) & 1 != 0));

        let mut override_ptrs = [override_text.as_ptr() as *mut c_char, ptr::null_mut()];
        ass_set_style_overrides(lib, override_ptrs.as_mut_ptr());

        let renderer = ass_renderer_init(lib);
        assert!(!renderer.is_null());

        let frame_w = c_int::from(u16_at(data, 5) % 512);
        let frame_h = c_int::from(u16_at(data, 7) % 384);
        ass_set_frame_size(renderer, frame_w, frame_h);
        ass_set_storage_size(
            renderer,
            c_int::from(u16_at(data, 9) % 640),
            c_int::from(u16_at(data, 11) % 480),
        );
        ass_set_margins(
            renderer,
            c_int::from(byte(data, 13)) - 32,
            c_int::from(byte(data, 14)) - 32,
            c_int::from(byte(data, 15)) - 32,
            c_int::from(byte(data, 16)) - 32,
        );
        ass_set_use_margins(renderer, c_int::from(byte(data, 17) & 1 != 0));
        if byte(data, 18) & 1 != 0 {
            let par = 0.25 + f64::from(byte(data, 19)) / 255.0 * 4.0;
            ass_set_pixel_aspect(renderer, par);
        } else {
            let dar = 0.5 + f64::from(byte(data, 6)) / 255.0 * 3.0;
            let sar = 0.5 + f64::from(byte(data, 8)) / 255.0 * 3.0;
            ass_set_aspect_ratio(renderer, dar, sar);
        }
        ass_set_font_scale(renderer, 0.5 + f64::from(byte(data, 10)) / 255.0 * 2.5);
        ass_set_line_spacing(renderer, (f64::from(byte(data, 12)) - 64.0) / 4.0);
        ass_set_line_position(renderer, f64::from(byte(data, 14)) - 64.0);
        ass_set_cache_limits(
            renderer,
            c_int::from(byte(data, 13) % 64),
            c_int::from(byte(data, 15) % 8),
        );
        ass_set_fonts(renderer, ptr::null(), family.as_ptr(), 0, ptr::null(), 0);
        let mut change = 0;
        assert!(ass_render_frame(renderer, ptr::null_mut(), 0, &mut change).is_null());

        let now = i64::from(u32_at(data, 0) % 300_001);
        if mode == 0 {
            let mut script_buf = script;
            let track = ass_read_memory(
                lib,
                script_buf.as_mut_ptr() as *mut c_char,
                script_buf.len(),
                cp.as_ptr() as *mut c_char,
            );
            if !track.is_null() {
                render_at(renderer, track, now);
                let _ = ass_step_sub(
                    track,
                    now,
                    match byte(data, 19) % 3 {
                        0 => -1,
                        1 => 0,
                        _ => 1,
                    },
                );
                if byte(data, 18) & 2 != 0 {
                    ass_set_selective_style_override_enabled(renderer, 0x1f);
                    if !(*track).styles.is_null() && (*track).n_styles > 0 {
                        ass_set_selective_style_override(renderer, (*track).styles);
                    }
                    render_at(renderer, track, now + 500);
                }
                if byte(data, 17) & 2 != 0 {
                    ass_flush_events(track);
                    render_at(renderer, track, now);
                }
                ass_free_track(track);
            }
        } else if mode == 1 {
            let track = ass_new_track(lib);
            assert!(!track.is_null());
            ass_set_check_readorder(track, c_int::from(byte(data, 1) & 1 != 0));
            ass_track_set_feature(track, c_int::from(byte(data, 2) % 8), 1);
            ass_track_set_feature(track, c_int::from(byte(data, 3) % 8), 0);
            let mut script_buf = script;
            ass_process_codec_private(
                track,
                script_buf.as_mut_ptr() as *mut c_char,
                script_buf.len().min(16 * 1024) as c_int,
            );
            let chunk_source = if payload.is_empty() {
                b"1,0,Default,,0,0,0,,chunk".as_slice()
            } else {
                payload
            };
            let chunk_text = String::from_utf8_lossy(&chunk_source[..chunk_source.len().min(128)])
                .replace(['\r', '\n'], " ")
                .replace(',', " ");
            let chunk = cstring(format!("1,0,Default,,0,0,0,,{chunk_text}").as_bytes());
            let mut chunk_bytes = chunk.as_bytes().to_vec();
            let chunk_len = chunk_bytes.len().min(2048) as c_int;
            ass_process_chunk(
                track,
                chunk_bytes.as_mut_ptr() as *mut c_char,
                chunk_len,
                i64::from(byte(data, 16)) * 100,
                i64::from(byte(data, 17)) * 50 + 1,
            );
            if byte(data, 18) & 1 != 0 {
                ass_process_force_style(track);
            }
            if byte(data, 19) & 1 != 0 {
                let _ = ass_step_sub(track, now, 1);
            }
            render_at(renderer, track, now);
            ass_free_track(track);
        } else {
            // Mode 2: parse a track and mutate its public ABI fields before rendering.
            let mut script_buf = script;
            let track = ass_read_memory(
                lib,
                script_buf.as_mut_ptr() as *mut c_char,
                script_buf.len(),
                ptr::null_mut(),
            );
            if !track.is_null() {
                let t = &mut *track;
                t.PlayResX = i32::from(u16_at(data, 2)) % 2048;
                t.PlayResY = i32::from(u16_at(data, 4)) % 1152;
                t.LayoutResX = i32::from(u16_at(data, 6)) % 2048;
                t.LayoutResY = i32::from(u16_at(data, 8)) % 1152;
                t.WrapStyle = i32::from(byte(data, 10) % 5);
                t.ScaledBorderAndShadow = i32::from(byte(data, 11) & 1 != 0);
                t.Kerning = i32::from(byte(data, 12) & 1 != 0);
                t.YCbCrMatrix = i32::from(byte(data, 13) % 12);
                if !t.styles.is_null() && t.n_styles > 0 {
                    let count = t.n_styles as usize;
                    let brand_new = &mut *t.styles.add(usize::from(byte(data, 14)) % count);
                    brand_new.FontSize = f64::from(8 + byte(data, 15) % 96);
                    brand_new.PrimaryColour = u32_at(data, 2);
                    brand_new.SecondaryColour = u32_at(data, 4);
                    brand_new.OutlineColour = u32_at(data, 6);
                    brand_new.BackColour = u32_at(data, 8);
                    brand_new.Bold = i32::from(byte(data, 10) % 4);
                    brand_new.Italic = i32::from(byte(data, 11) & 1);
                    brand_new.Underline = i32::from(byte(data, 12) & 1);
                    brand_new.StrikeOut = i32::from(byte(data, 13) & 1);
                    brand_new.ScaleX = 0.25 + f64::from(byte(data, 15)) / 100.0;
                    brand_new.ScaleY = 0.25 + f64::from(byte(data, 16)) / 100.0;
                    brand_new.Spacing = (f64::from(byte(data, 17)) - 20.0) / 4.0;
                    brand_new.Angle = (f64::from(byte(data, 18)) - 128.0) * 1.5;
                    brand_new.BorderStyle = i32::from(byte(data, 19) % 4 + 1);
                    brand_new.Outline = f64::from(byte(data, 5) % 12);
                    brand_new.Shadow = f64::from(byte(data, 6) % 12);
                    brand_new.Alignment = i32::from(byte(data, 7) % 9 + 1);
                    brand_new.MarginL = i32::from(byte(data, 8));
                    brand_new.MarginR = i32::from(byte(data, 9));
                    brand_new.MarginV = i32::from(byte(data, 10));
                    brand_new.Encoding = i32::from(byte(data, 11)) * 10;
                    brand_new.Blur = f64::from(byte(data, 12) % 6);
                    brand_new.Justify = i32::from(byte(data, 13) % 4);
                }
                if !t.events.is_null() && t.n_events > 0 {
                    let count = t.n_events as usize;
                    let ev = &mut *t.events.add(usize::from(byte(data, 15)) % count);
                    ev.Start = i64::from(byte(data, 16)) * 200;
                    ev.Duration = i64::from(u16_at(data, 17)) * 10;
                    ev.Layer = i32::from(byte(data, 18)) - 128;
                    ev.Style = i32::from(byte(data, 19)) % (t.n_styles.max(1) + 1);
                    ev.MarginL = i32::from(byte(data, 5)) - 16;
                    ev.MarginR = i32::from(byte(data, 6)) - 16;
                    ev.MarginV = i32::from(byte(data, 7)) - 16;
                }
                ass_process_force_style(track);
                render_at(renderer, track, now);
                ass_free_track(track);
            }
        }

        ass_renderer_done(renderer);
        ass_library_done(lib);
    }
});
