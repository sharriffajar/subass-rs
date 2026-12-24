//! Exported `libass.so.9` C ABI functions (all 38 audited `mpv` + `ffmpeg` symbols).
//!
//! Every function catches Rust panics at the ABI boundary (`panic = "unwind"`).

#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_double, c_int, c_longlong, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, RwLock};

use ass_core::parser::{EventData, ParsedTrack, ScriptInfo, StyleData, TrackPriv};
use ass_core::{AspectMode, Library, LibraryConfig, Margins, RenderConfig, Renderer};

use crate::types::{
    ASS_Event, ASS_Image, ASS_Library, ASS_Renderer, ASS_Style, ASS_Track, LIBASS_VERSION,
    TRACK_TYPE_ASS,
};

unsafe fn c_strdup(s: &str) -> *mut c_char {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let p = unsafe { libc::malloc(len + 1) as *mut u8 };
    if p.is_null() {
        return ptr::null_mut();
    }
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), p, len);
        *p.add(len) = 0;
    }
    p as *mut c_char
}

unsafe fn c_str_to_string(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

unsafe fn free_style_fields(s: &mut ASS_Style) {
    unsafe {
        if !s.Name.is_null() {
            libc::free(s.Name as *mut c_void);
            s.Name = ptr::null_mut();
        }
        if !s.FontName.is_null() {
            libc::free(s.FontName as *mut c_void);
            s.FontName = ptr::null_mut();
        }
    }
}

unsafe fn free_event_fields(e: &mut ASS_Event) {
    unsafe {
        if !e.Name.is_null() {
            libc::free(e.Name as *mut c_void);
            e.Name = ptr::null_mut();
        }
        if !e.Effect.is_null() {
            libc::free(e.Effect as *mut c_void);
            e.Effect = ptr::null_mut();
        }
        if !e.Text.is_null() {
            libc::free(e.Text as *mut c_void);
            e.Text = ptr::null_mut();
        }
    }
}

unsafe fn track_to_parsed(track: &ASS_Track) -> ParsedTrack {
    let ycbcr_matrix = ass_core::parser::YCbCrMatrix::from_abi(track.YCbCrMatrix);
    let info = ScriptInfo {
        play_res_x: track.PlayResX,
        play_res_y: track.PlayResY,
        layout_res_x: track.LayoutResX,
        layout_res_y: track.LayoutResY,
        wrap_style: track.WrapStyle,
        scaled_border_and_shadow: track.ScaledBorderAndShadow != 0,
        collisions_reverse: false,
        kerning: track.Kerning != 0,
        ycbcr_matrix,
    };
    let mut styles = Vec::new();
    if !track.styles.is_null() && track.n_styles > 0 {
        let slice = unsafe { std::slice::from_raw_parts(track.styles, track.n_styles as usize) };
        styles.reserve(slice.len());
        for s in slice {
            styles.push(StyleData {
                name: unsafe { c_str_to_string(s.Name) },
                font_name: unsafe { c_str_to_string(s.FontName) },
                font_size: s.FontSize,
                primary_colour: s.PrimaryColour,
                secondary_colour: s.SecondaryColour,
                outline_colour: s.OutlineColour,
                back_colour: s.BackColour,
                bold: s.Bold,
                italic: s.Italic != 0,
                underline: s.Underline != 0,
                strike_out: s.StrikeOut != 0,
                scale_x: s.ScaleX * 100.0,
                scale_y: s.ScaleY * 100.0,
                spacing: s.Spacing,
                angle: s.Angle,
                border_style: s.BorderStyle,
                outline: s.Outline,
                shadow: s.Shadow,
                alignment: s.Alignment,
                margin_l: s.MarginL,
                margin_r: s.MarginR,
                margin_v: s.MarginV,
                encoding: s.Encoding,
            });
        }
    }
    let mut events = Vec::new();
    if !track.events.is_null() && track.n_events > 0 {
        let slice = unsafe { std::slice::from_raw_parts(track.events, track.n_events as usize) };
        events.reserve(slice.len());
        for e in slice {
            events.push(EventData {
                read_order: e.ReadOrder as i64,
                layer: e.Layer,
                start_ms: e.Start,
                duration_ms: e.Duration,
                style_idx: e.Style.max(0) as usize,
                name: unsafe { c_str_to_string(e.Name) },
                margin_l: e.MarginL,
                margin_r: e.MarginR,
                margin_v: e.MarginV,
                effect: unsafe { c_str_to_string(e.Effect) },
                text: unsafe { c_str_to_string(e.Text) },
            });
        }
    }
    let fonts = if !track.parser_priv.is_null() {
        let p = unsafe { &*(track.parser_priv as *const TrackPriv) };
        p.fonts.clone()
    } else {
        Vec::new()
    };
    ParsedTrack {
        info,
        styles,
        events,
        fonts,
    }
}

unsafe fn populate_track_from_parsed(track: &mut ASS_Track, parsed: ParsedTrack) {
    if !track.parser_priv.is_null() && !parsed.fonts.is_empty() {
        let p = unsafe { &mut *(track.parser_priv as *mut TrackPriv) };
        p.fonts.extend(parsed.fonts);
    }
    track.PlayResX = parsed.info.play_res_x;
    track.PlayResY = parsed.info.play_res_y;
    track.LayoutResX = parsed.info.layout_res_x;
    track.LayoutResY = parsed.info.layout_res_y;
    track.WrapStyle = parsed.info.wrap_style;
    track.ScaledBorderAndShadow = i32::from(parsed.info.scaled_border_and_shadow);
    track.Kerning = i32::from(parsed.info.kerning);
    track.YCbCrMatrix = parsed.info.ycbcr_matrix.as_abi();
    track.track_type = TRACK_TYPE_ASS;
    for st in parsed.styles {
        let sid = unsafe { ass_alloc_style(track) };
        if sid < 0 {
            break;
        }
        let dst = unsafe { &mut *track.styles.add(sid as usize) };
        unsafe {
            dst.Name = c_strdup(&st.name);
            dst.FontName = c_strdup(&st.font_name);
        }
        dst.FontSize = st.font_size;
        dst.PrimaryColour = st.primary_colour;
        dst.SecondaryColour = st.secondary_colour;
        dst.OutlineColour = st.outline_colour;
        dst.BackColour = st.back_colour;
        dst.Bold = st.bold;
        dst.Italic = i32::from(st.italic);
        dst.Underline = i32::from(st.underline);
        dst.StrikeOut = i32::from(st.strike_out);
        dst.ScaleX = st.scale_x / 100.0;
        dst.ScaleY = st.scale_y / 100.0;
        dst.Spacing = st.spacing;
        dst.Angle = st.angle;
        dst.BorderStyle = st.border_style;
        dst.Outline = st.outline;
        dst.Shadow = st.shadow;
        dst.Alignment = st.alignment;
        dst.MarginL = st.margin_l;
        dst.MarginR = st.margin_r;
        dst.MarginV = st.margin_v;
        dst.Encoding = st.encoding;
    }
    for ev in parsed.events {
        let eid = unsafe { ass_alloc_event(track) };
        if eid < 0 {
            break;
        }
        let dst = unsafe { &mut *track.events.add(eid as usize) };
        dst.Start = ev.start_ms;
        dst.Duration = ev.duration_ms;
        dst.ReadOrder = ev.read_order as c_int;
        dst.Layer = ev.layer;
        dst.Style = ev.style_idx as c_int;
        dst.MarginL = ev.margin_l;
        dst.MarginR = ev.margin_r;
        dst.MarginV = ev.margin_v;
        unsafe {
            dst.Name = c_strdup(&ev.name);
            dst.Effect = c_strdup(&ev.effect);
            dst.Text = c_strdup(&ev.text);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_library_version() -> c_int {
    LIBASS_VERSION
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_library_init() -> *mut ASS_Library {
    catch_unwind(|| {
        let lib = Library::new(LibraryConfig::default());
        Box::into_raw(Box::new(ASS_Library {
            inner: Arc::new(RwLock::new(lib)),
        }))
    })
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_library_done(priv_: *mut ASS_Library) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !priv_.is_null() {
            drop(unsafe { Box::from_raw(priv_) });
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_fonts_dir(priv_: *mut ASS_Library, fonts_dir: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() || fonts_dir.is_null() {
            return;
        }
        let dir = unsafe { c_str_to_string(fonts_dir) };
        let lib = unsafe { &*priv_ };
        if let Ok(mut guard) = lib.inner.write() {
            guard.set_extra_font_dirs(vec![PathBuf::from(dir)]);
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_extract_fonts(_priv: *mut ASS_Library, _extract: c_int) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_style_overrides(_priv: *mut ASS_Library, _list: *mut *mut c_char) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_message_cb(
    _priv: *mut ASS_Library,
    _msg_cb: *mut c_void,
    _data: *mut c_void,
) {
    // Deliberate no-op in v1.0: forwarding C va_list is unstable in Rust.
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_add_font(
    library: *mut ASS_Library,
    name: *const c_char,
    data: *const c_char,
    data_size: c_int,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if library.is_null() || data.is_null() || data_size <= 0 {
            return;
        }
        let lib = unsafe { &*library };
        let fname = unsafe { c_str_to_string(name) };
        let slice = unsafe { std::slice::from_raw_parts(data as *const u8, data_size as usize) };
        if let Ok(mut guard) = lib.inner.write() {
            guard.add_memory_font(&fname, slice.to_vec());
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_renderer_init(library: *mut ASS_Library) -> *mut ASS_Renderer {
    catch_unwind(AssertUnwindSafe(|| {
        if library.is_null() {
            return ptr::null_mut();
        }
        let lib = unsafe { &*library };
        let cfg = RenderConfig::default();
        let renderer = Renderer::new(cfg.clone());
        Box::into_raw(Box::new(ASS_Renderer {
            lib: Arc::clone(&lib.inner),
            cfg,
            renderer,
            images: Vec::new(),
        }))
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_renderer_done(priv_: *mut ASS_Renderer) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !priv_.is_null() {
            drop(unsafe { Box::from_raw(priv_) });
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_frame_size(priv_: *mut ASS_Renderer, w: c_int, h: c_int) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() || w < 0 || h < 0 {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.frame_w = w as u32;
        r.cfg.frame_h = h as u32;
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_storage_size(priv_: *mut ASS_Renderer, w: c_int, h: c_int) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() || w < 0 || h < 0 {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.storage_w = w as u32;
        r.cfg.storage_h = h as u32;
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_shaper(_priv: *mut ASS_Renderer, _level: c_int) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_margins(
    priv_: *mut ASS_Renderer,
    t: c_int,
    b: c_int,
    l: c_int,
    r_m: c_int,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.margins = Margins {
            top: t,
            bottom: b,
            left: l,
            right: r_m,
        };
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_use_margins(priv_: *mut ASS_Renderer, use_m: c_int) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.use_margins = use_m != 0;
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_aspect_ratio(
    priv_: *mut ASS_Renderer,
    dar: c_double,
    sar: c_double,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        if dar > 0.0 && sar > 0.0 {
            r.cfg.dar = dar as f32;
            r.cfg.sar = sar as f32;
            r.cfg.aspect_mode = AspectMode::Ratio;
        } else {
            r.cfg.aspect_mode = AspectMode::Default;
        }
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_pixel_aspect(priv_: *mut ASS_Renderer, par: c_double) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        if par > 0.0 {
            r.cfg.par = par as f32;
            r.cfg.aspect_mode = AspectMode::PixelAspect;
        } else {
            r.cfg.aspect_mode = AspectMode::Default;
        }
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_font_scale(priv_: *mut ASS_Renderer, font_scale: c_double) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() || font_scale <= 0.0 {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.font_scale = font_scale as f32;
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_hinting(_priv: *mut ASS_Renderer, _ht: c_int) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_line_spacing(priv_: *mut ASS_Renderer, line_spacing: c_double) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.line_spacing = line_spacing as f32;
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_line_position(priv_: *mut ASS_Renderer, line_position: c_double) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.line_position = line_position;
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_cache_limits(
    priv_: *mut ASS_Renderer,
    glyph_max: c_int,
    bitmap_max_size: c_int,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.glyph_cache_max_entries = if glyph_max > 0 { glyph_max as usize } else { 0 };
        r.cfg.glyph_cache_bytes = if bitmap_max_size > 0 {
            (bitmap_max_size as usize).saturating_mul(1024 * 1024)
        } else {
            RenderConfig::default().glyph_cache_bytes
        };
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_fonts_update(priv_: *mut ASS_Renderer) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            0
        } else {
            1
        }
    }))
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_fonts(
    _priv: *mut ASS_Renderer,
    _default_font: *const c_char,
    _default_family: *const c_char,
    _dfp: c_int,
    _config: *const c_char,
    _update: c_int,
) {
    // Pure-Rust FontIndex is initialized in ass_library_init / ass_set_fonts_dir.
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_selective_style_override(
    _priv: *mut ASS_Renderer,
    _style: *mut ASS_Style,
) {
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_selective_style_override_enabled(
    _priv: *mut ASS_Renderer,
    _bits: c_int,
) {
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_new_track(library: *mut ASS_Library) -> *mut ASS_Track {
    catch_unwind(AssertUnwindSafe(|| {
        let track = unsafe { libc::calloc(1, std::mem::size_of::<ASS_Track>()) as *mut ASS_Track };
        if track.is_null() {
            return ptr::null_mut();
        }
        let priv_state = Box::into_raw(Box::new(TrackPriv::new())) as *mut c_void;
        unsafe {
            (*track).library = library;
            (*track).parser_priv = priv_state;
            (*track).ScaledBorderAndShadow = 1;
            (*track).track_type = TRACK_TYPE_ASS;
        }
        track
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_free_track(track: *mut ASS_Track) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() {
            return;
        }
        let t = unsafe { &mut *track };
        unsafe {
            ass_flush_events(track);
            if !t.events.is_null() {
                libc::free(t.events as *mut c_void);
            }
            if !t.styles.is_null() {
                for i in 0..t.n_styles.max(0) as usize {
                    free_style_fields(&mut *t.styles.add(i));
                }
                libc::free(t.styles as *mut c_void);
            }
            for ptr_field in [t.style_format, t.event_format, t.Language, t.name] {
                if !ptr_field.is_null() {
                    libc::free(ptr_field as *mut c_void);
                }
            }
            if !t.parser_priv.is_null() {
                drop(Box::from_raw(t.parser_priv as *mut TrackPriv));
            }
            libc::free(track as *mut c_void);
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_alloc_style(track: *mut ASS_Track) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() {
            return -1;
        }
        let t = unsafe { &mut *track };
        if t.n_styles >= t.max_styles {
            let new_cap = if t.max_styles <= 0 {
                8
            } else {
                t.max_styles.saturating_mul(2)
            };
            let new_size = (new_cap as usize) * std::mem::size_of::<ASS_Style>();
            let p = unsafe { libc::realloc(t.styles as *mut c_void, new_size) as *mut ASS_Style };
            if p.is_null() {
                return -1;
            }
            t.styles = p;
            t.max_styles = new_cap;
        }
        let idx = t.n_styles;
        unsafe {
            ptr::write_bytes(t.styles.add(idx as usize), 0, 1);
            let s = &mut *t.styles.add(idx as usize);
            s.ScaleX = 1.0;
            s.ScaleY = 1.0;
            s.Alignment = 2;
        }
        t.n_styles += 1;
        idx
    }))
    .unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_alloc_event(track: *mut ASS_Track) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() {
            return -1;
        }
        let t = unsafe { &mut *track };
        if t.n_events >= t.max_events {
            let new_cap = if t.max_events <= 0 {
                16
            } else {
                t.max_events.saturating_mul(2)
            };
            let new_size = (new_cap as usize) * std::mem::size_of::<ASS_Event>();
            let p = unsafe { libc::realloc(t.events as *mut c_void, new_size) as *mut ASS_Event };
            if p.is_null() {
                return -1;
            }
            t.events = p;
            t.max_events = new_cap;
        }
        let idx = t.n_events;
        unsafe {
            ptr::write_bytes(t.events.add(idx as usize), 0, 1);
        }
        t.n_events += 1;
        idx
    }))
    .unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_free_style(track: *mut ASS_Track, sid: c_int) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() || sid < 0 {
            return;
        }
        let t = unsafe { &mut *track };
        if sid < t.n_styles && !t.styles.is_null() {
            unsafe { free_style_fields(&mut *t.styles.add(sid as usize)) };
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_free_event(track: *mut ASS_Track, eid: c_int) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() || eid < 0 {
            return;
        }
        let t = unsafe { &mut *track };
        if eid < t.n_events && !t.events.is_null() {
            unsafe { free_event_fields(&mut *t.events.add(eid as usize)) };
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_flush_events(track: *mut ASS_Track) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() {
            return;
        }
        let t = unsafe { &mut *track };
        if !t.events.is_null() {
            for i in 0..t.n_events.max(0) as usize {
                unsafe { free_event_fields(&mut *t.events.add(i)) };
            }
        }
        t.n_events = 0;
        if !t.parser_priv.is_null() {
            let p = unsafe { &mut *(t.parser_priv as *mut TrackPriv) };
            p.seen_order_ring.clear();
            p.seen_order_set.clear();
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_check_readorder(track: *mut ASS_Track, check_readorder: c_int) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() {
            return;
        }
        let t = unsafe { &mut *track };
        if !t.parser_priv.is_null() {
            let p = unsafe { &mut *(t.parser_priv as *mut TrackPriv) };
            p.check_readorder = check_readorder != 0;
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_track_set_feature(
    _track: *mut ASS_Track,
    _feature: c_int,
    _enable: c_int,
) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_process_codec_private(
    track: *mut ASS_Track,
    data: *mut c_char,
    size: c_int,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() || data.is_null() || size <= 0 {
            return;
        }
        let slice = unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) };
        let parsed = ass_core::parser::parse_script(slice);
        unsafe { populate_track_from_parsed(&mut *track, parsed) };
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_process_chunk(
    track: *mut ASS_Track,
    data: *mut c_char,
    size: c_int,
    timecode: c_longlong,
    duration: c_longlong,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() || data.is_null() || size <= 0 || duration <= 0 {
            return;
        }
        let slice = unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) };
        let t = unsafe { &mut *track };
        if t.parser_priv.is_null() {
            return;
        }
        let style_datas: Vec<StyleData> = if !t.styles.is_null() && t.n_styles > 0 {
            let ss = unsafe { std::slice::from_raw_parts(t.styles, t.n_styles as usize) };
            ss.iter()
                .map(|s| StyleData {
                    name: unsafe { c_str_to_string(s.Name) },
                    ..Default::default()
                })
                .collect()
        } else {
            Vec::new()
        };
        let p = unsafe { &mut *(t.parser_priv as *mut TrackPriv) };
        let Some(ev_data) = ass_core::parser::parse_chunk(
            p,
            slice,
            timecode,
            duration,
            &style_datas,
            t.n_events.max(0) as usize,
        ) else {
            return;
        };
        let eid = unsafe { ass_alloc_event(track) };
        if eid < 0 {
            return;
        }
        let ev = unsafe { &mut *t.events.add(eid as usize) };
        ev.Start = ev_data.start_ms;
        ev.Duration = ev_data.duration_ms;
        ev.ReadOrder = ev_data.read_order as c_int;
        ev.Layer = ev_data.layer;
        ev.Style = ev_data.style_idx as c_int;
        ev.MarginL = ev_data.margin_l;
        ev.MarginR = ev_data.margin_r;
        ev.MarginV = ev_data.margin_v;
        unsafe {
            ev.Name = c_strdup(&ev_data.name);
            ev.Effect = c_strdup(&ev_data.effect);
            ev.Text = c_strdup(&ev_data.text);
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_process_force_style(_track: *mut ASS_Track) {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_read_styles(
    _track: *mut ASS_Track,
    _fname: *mut c_char,
    _codepage: *mut c_char,
) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_read_file(
    library: *mut ASS_Library,
    fname: *mut c_char,
    _codepage: *mut c_char,
) -> *mut ASS_Track {
    catch_unwind(AssertUnwindSafe(|| {
        if library.is_null() || fname.is_null() {
            return ptr::null_mut();
        }
        let path = unsafe { c_str_to_string(fname) };
        let Ok(meta) = std::fs::metadata(&path) else {
            return ptr::null_mut();
        };
        if meta.len() > 256 * 1024 * 1024 {
            return ptr::null_mut();
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return ptr::null_mut();
        };
        let track = unsafe { ass_new_track(library) };
        if track.is_null() {
            return ptr::null_mut();
        }
        let parsed = ass_core::parser::parse_script(&bytes);
        unsafe { populate_track_from_parsed(&mut *track, parsed) };
        track
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_step_sub(
    _track: *mut ASS_Track,
    now: c_longlong,
    _movement: c_int,
) -> c_longlong {
    now
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_render_frame(
    priv_: *mut ASS_Renderer,
    track: *mut ASS_Track,
    now: c_longlong,
    detect_change: *mut c_int,
) -> *mut ASS_Image {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() || track.is_null() {
            if !detect_change.is_null() {
                unsafe { *detect_change = 0 };
            }
            return ptr::null_mut();
        }
        let r = unsafe { &mut *priv_ };
        let parsed = unsafe { track_to_parsed(&*track) };
        let Ok(lib_guard) = r.lib.read() else {
            if !detect_change.is_null() {
                unsafe { *detect_change = 0 };
            }
            return ptr::null_mut();
        };
        let (imgs, change) = r.renderer.render_frame(&lib_guard, &parsed, now);
        if !detect_change.is_null() {
            unsafe { *detect_change = change as c_int };
        }
        r.images.clear();
        r.images.reserve(imgs.len());
        for img in imgs {
            r.images.push(ASS_Image {
                w: img.w as c_int,
                h: img.h as c_int,
                stride: img.stride as c_int,
                bitmap: img.alpha.as_ptr() as *mut u8,
                color: img.color,
                dst_x: img.x,
                dst_y: img.y,
                next: ptr::null_mut(),
                type_: img.kind as c_int,
            });
        }
        let n = r.images.len();
        if n == 0 {
            return ptr::null_mut();
        }
        let base = r.images.as_mut_ptr();
        for i in 0..n - 1 {
            unsafe { (*base.add(i)).next = base.add(i + 1) };
        }
        base
    }));
    result.unwrap_or_else(|_| {
        if !detect_change.is_null() {
            unsafe { *detect_change = 0 };
        }
        ptr::null_mut()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn cache_limits_aspect_ratio_and_fonts_update() {
        unsafe {
            let lib = ass_library_init();
            assert!(!lib.is_null());
            let renderer = ass_renderer_init(lib);
            assert!(!renderer.is_null());

            ass_set_cache_limits(renderer, 128, 4);
            assert_eq!((*renderer).cfg.glyph_cache_max_entries, 128);
            assert_eq!((*renderer).cfg.glyph_cache_bytes, 4 * 1024 * 1024);
            ass_set_cache_limits(renderer, 0, 0);
            assert_eq!((*renderer).cfg.glyph_cache_max_entries, 0);
            assert_eq!(
                (*renderer).cfg.glyph_cache_bytes,
                RenderConfig::default().glyph_cache_bytes
            );
            ass_set_cache_limits(ptr::null_mut(), 10, 10);

            ass_set_aspect_ratio(renderer, 16.0, 9.0);
            assert_eq!((*renderer).cfg.aspect_mode, AspectMode::Ratio);
            assert!(((*renderer).cfg.dar - 16.0).abs() < 1e-6);
            assert!(((*renderer).cfg.sar - 9.0).abs() < 1e-6);
            ass_set_aspect_ratio(renderer, 0.0, 0.0);
            assert_eq!((*renderer).cfg.aspect_mode, AspectMode::Default);
            ass_set_aspect_ratio(ptr::null_mut(), 16.0, 9.0);

            assert_eq!(ass_fonts_update(renderer), 1);
            assert_eq!(ass_fonts_update(ptr::null_mut()), 0);

            ass_renderer_done(renderer);
            ass_library_done(lib);
        }
    }

    #[test]
    fn streaming_chunk_and_render_roundtrip() {
        let fonts_dir = CString::new(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/fonts")
                .to_string_lossy()
                .into_owned(),
        )
        .unwrap();
        let header = b"[Script Info]\nScriptType: v4.00+\nPlayResX: 1280\nPlayResY: 720\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\n[Events]\nFormat: ReadOrder, Layer, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
        let valid_chunk = b"1,0,Default,,0,0,0,,Streamed line!";
        let neg_chunk = b"-5,0,Default,,0,0,0,,Should reject";
        let dup_chunk = b"1,0,Default,,0,0,0,,Duplicate";

        unsafe {
            let lib = ass_library_init();
            assert!(!lib.is_null());
            ass_set_fonts_dir(lib, fonts_dir.as_ptr());
            let renderer = ass_renderer_init(lib);
            assert!(!renderer.is_null());
            ass_set_frame_size(renderer, 1280, 720);
            ass_set_fonts(renderer, ptr::null(), ptr::null(), 0, ptr::null(), 1);

            let track = ass_new_track(lib);
            assert!(!track.is_null());
            ass_process_codec_private(track, header.as_ptr() as *mut c_char, header.len() as c_int);
            // Buffers are passed without NUL terminators.
            ass_process_chunk(
                track,
                neg_chunk.as_ptr() as *mut c_char,
                neg_chunk.len() as c_int,
                0,
                2000,
            );
            ass_process_chunk(
                track,
                valid_chunk.as_ptr() as *mut c_char,
                valid_chunk.len() as c_int,
                0,
                2000,
            );
            ass_process_chunk(
                track,
                dup_chunk.as_ptr() as *mut c_char,
                dup_chunk.len() as c_int,
                0,
                2000,
            );
            assert_eq!((*track).n_events, 1);

            let mut change = 0;
            let img = ass_render_frame(renderer, track, 1000, &mut change);
            assert!(!img.is_null());
            assert_ne!(change, 0);

            ass_free_track(track);
            ass_renderer_done(renderer);
            ass_library_done(lib);
        }
    }

    #[test]
    fn ycbcr_matrix_header_roundtrips_abi_values() {
        let headers = [
            ("", 0),
            ("YCbCr Matrix: Bogus\n", 1),
            ("YCbCr Matrix: None\n", 2),
            ("YCbCr Matrix: TV.601\n", 3),
            ("YCbCr Matrix: PC.601\n", 4),
            ("YCbCr Matrix: TV.709\n", 5),
            ("YCbCr Matrix: PC.709\n", 6),
            ("YCbCr Matrix: TV.240M\n", 7),
            ("YCbCr Matrix: PC.240M\n", 8),
            ("YCbCr Matrix: TV.FCC\n", 9),
            ("YCbCr Matrix: PC.FCC\n", 10),
        ];
        unsafe {
            let lib = ass_library_init();
            assert!(!lib.is_null());
            for (header, expected) in headers {
                let data = format!(
                    "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n{header}[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,Hi\n"
                );
                let mut bytes = data.into_bytes();
                bytes.push(0);
                let track = ass_new_track(lib);
                assert!(!track.is_null());
                ass_process_codec_private(
                    track,
                    bytes.as_mut_ptr() as *mut c_char,
                    (bytes.len() - 1) as c_int,
                );
                assert_eq!((*track).YCbCrMatrix, expected, "header={header:?}");
                ass_free_track(track);
            }
            ass_library_done(lib);
        }
    }
}
