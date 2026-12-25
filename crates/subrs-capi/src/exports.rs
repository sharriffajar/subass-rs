//! Exported `libass.so.9` C ABI functions (all 38 audited `mpv` + `ffmpeg` symbols).
//!
//! Every function catches Rust panics at the ABI boundary (`panic = "unwind"`).

#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_double, c_int, c_longlong, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};

use subrs_core::parser::{
    ass_colour_to_rgba_u32, parse_script, parse_script_with_codepage, parse_styles_with_codepage,
    rgba_u32_to_ass_colour, EventData, ParsedTrack, ScriptInfo, StyleData, TrackPriv, YCbCrMatrix,
};
use subrs_core::{AspectMode, Library, LibraryConfig, Margins, RenderConfig, Renderer};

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

unsafe fn style_to_style_data(s: &ASS_Style) -> StyleData {
    StyleData {
        name: unsafe { c_str_to_string(s.Name) },
        font_name: unsafe { c_str_to_string(s.FontName) },
        font_size: s.FontSize,
        primary_colour: rgba_u32_to_ass_colour(s.PrimaryColour),
        secondary_colour: rgba_u32_to_ass_colour(s.SecondaryColour),
        outline_colour: rgba_u32_to_ass_colour(s.OutlineColour),
        back_colour: rgba_u32_to_ass_colour(s.BackColour),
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
        blur: s.Blur,
        justify: s.Justify,
        treat_fontname_as_pattern: s.treat_fontname_as_pattern != 0,
    }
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
    let ycbcr_matrix = subrs_core::parser::YCbCrMatrix::from_abi(track.YCbCrMatrix);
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
            styles.push(unsafe { style_to_style_data(s) });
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
    let (fonts, features) = if !track.parser_priv.is_null() {
        let p = unsafe { &*(track.parser_priv as *const TrackPriv) };
        (p.fonts.clone(), p.feature_flags)
    } else {
        (Vec::new(), 0)
    };
    ParsedTrack {
        info,
        styles,
        events,
        fonts,
        features,
    }
}

unsafe fn append_style(track: &mut ASS_Track, st: &StyleData) -> bool {
    let sid = unsafe { ass_alloc_style(track) };
    if sid < 0 {
        return false;
    }
    let dst = unsafe { &mut *track.styles.add(sid as usize) };
    unsafe {
        dst.Name = c_strdup(&st.name);
        dst.FontName = c_strdup(&st.font_name);
    }
    dst.FontSize = st.font_size;
    dst.PrimaryColour = ass_colour_to_rgba_u32(st.primary_colour);
    dst.SecondaryColour = ass_colour_to_rgba_u32(st.secondary_colour);
    dst.OutlineColour = ass_colour_to_rgba_u32(st.outline_colour);
    dst.BackColour = ass_colour_to_rgba_u32(st.back_colour);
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
    dst.Blur = st.blur;
    dst.Justify = st.justify;
    dst.treat_fontname_as_pattern = i32::from(st.treat_fontname_as_pattern);
    true
}

unsafe fn append_event(track: &mut ASS_Track, ev: &EventData) -> bool {
    let eid = unsafe { ass_alloc_event(track) };
    if eid < 0 {
        return false;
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
    true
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
    for st in &parsed.styles {
        if !unsafe { append_style(track, st) } {
            break;
        }
    }
    for ev in &parsed.events {
        if !unsafe { append_event(track, ev) } {
            break;
        }
    }
}

fn parse_int_header_libass(s: &str) -> i32 {
    let mut t = s.trim_start();
    let mut base: u32 = 10;
    if t.len() >= 2
        && (t.as_bytes()[..2].eq_ignore_ascii_case(b"&h")
            || t.as_bytes()[..2].eq_ignore_ascii_case(b"0x"))
    {
        t = &t[2..];
        base = 16;
    }
    let mut sign: i64 = 1;
    if let Some(rest) = t.strip_prefix('-') {
        sign = -1;
        t = rest;
    } else if let Some(rest) = t.strip_prefix('+') {
        t = rest;
    }
    let mut val: u32 = 0;
    let mut any = false;
    for b in t.bytes() {
        let digit = match b {
            b'0'..=b'9' => u32::from(b - b'0'),
            b'a'..=b'f' => u32::from(b - b'a') + 10,
            b'A'..=b'F' => u32::from(b - b'A') + 10,
            _ => break,
        };
        if digit >= base {
            break;
        }
        val = val.wrapping_mul(base).wrapping_add(digit);
        any = true;
    }
    if !any {
        return 0;
    }
    if sign < 0 {
        val = val.wrapping_neg();
    }
    val as i32
}

fn parse_f64_libass(s: &str) -> f64 {
    let t = s.trim_start();
    let b = t.as_bytes();
    let mut i = 0usize;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let mut digits = 0usize;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return 0.0;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    t[..i].parse::<f64>().unwrap_or(0.0)
}

fn parse_color_header_libass(s: &str) -> u32 {
    (parse_int_header_libass(s) as u32).swap_bytes()
}

fn parse_bool_libass(s: &str) -> bool {
    let t = s.trim_start();
    if t.len() >= 3 && t.as_bytes()[..3].eq_ignore_ascii_case(b"yes") {
        return true;
    }
    let mut i = 0usize;
    let b = t.as_bytes();
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return false;
    }
    t[..i].parse::<i64>().map(|v| v > 0).unwrap_or(false)
}

unsafe fn apply_force_style(track: *mut ASS_Track) {
    if track.is_null() {
        return;
    }
    let t = unsafe { &mut *track };
    if t.library.is_null() {
        return;
    }
    let lib = unsafe { &*t.library };
    let overrides: Vec<String> = match lib.style_overrides.read() {
        Ok(guard) => guard.clone(),
        Err(_) => return,
    };
    for entry in overrides {
        let Some((lhs, token)) = entry.rsplit_once('=') else {
            continue;
        };
        if lhs.eq_ignore_ascii_case("PlayResX") {
            t.PlayResX = parse_int_header_libass(token);
        } else if lhs.eq_ignore_ascii_case("PlayResY") {
            t.PlayResY = parse_int_header_libass(token);
        } else if lhs.eq_ignore_ascii_case("LayoutResX") {
            t.LayoutResX = parse_int_header_libass(token);
        } else if lhs.eq_ignore_ascii_case("LayoutResY") {
            t.LayoutResY = parse_int_header_libass(token);
        } else if lhs.eq_ignore_ascii_case("Timer") {
            t.Timer = parse_f64_libass(token);
        } else if lhs.eq_ignore_ascii_case("WrapStyle") {
            t.WrapStyle = parse_int_header_libass(token);
        } else if lhs.eq_ignore_ascii_case("ScaledBorderAndShadow") {
            t.ScaledBorderAndShadow = i32::from(parse_bool_libass(token));
        } else if lhs.eq_ignore_ascii_case("Kerning") {
            t.Kerning = i32::from(parse_bool_libass(token));
        } else if lhs.eq_ignore_ascii_case("YCbCr Matrix") {
            t.YCbCrMatrix = YCbCrMatrix::parse(token.trim()).as_abi();
        }

        let (style_name, field) = match lhs.rsplit_once('.') {
            Some((style, field)) => (Some(style), field),
            None => (None, lhs),
        };
        let field_lower = field.to_ascii_lowercase();
        if t.styles.is_null() || t.n_styles <= 0 {
            continue;
        }
        for i in 0..t.n_styles as usize {
            let s = unsafe { &mut *t.styles.add(i) };
            if let Some(wanted) = style_name {
                let current = unsafe { c_str_to_string(s.Name) };
                if !current.eq_ignore_ascii_case(wanted) {
                    continue;
                }
            }
            match field_lower.as_str() {
                "fontname" => unsafe {
                    if !s.FontName.is_null() {
                        libc::free(s.FontName as *mut c_void);
                    }
                    s.FontName = c_strdup(token);
                },
                "primarycolour" => s.PrimaryColour = parse_color_header_libass(token),
                "secondarycolour" => s.SecondaryColour = parse_color_header_libass(token),
                "outlinecolour" => s.OutlineColour = parse_color_header_libass(token),
                "backcolour" => s.BackColour = parse_color_header_libass(token),
                "alphalevel" => {
                    let alpha = parse_int_header_libass(token).clamp(0, 255) as u32;
                    s.PrimaryColour = (s.PrimaryColour & 0xFFFF_FF00) | alpha;
                    s.SecondaryColour = (s.SecondaryColour & 0xFFFF_FF00) | alpha;
                    s.OutlineColour = (s.OutlineColour & 0xFFFF_FF00) | alpha;
                    s.BackColour = (s.BackColour & 0xFFFF_FF00) | alpha;
                }
                "fontsize" => s.FontSize = parse_f64_libass(token),
                "bold" => s.Bold = parse_int_header_libass(token),
                "italic" => s.Italic = parse_int_header_libass(token),
                "underline" => s.Underline = parse_int_header_libass(token),
                "strikeout" => s.StrikeOut = parse_int_header_libass(token),
                "spacing" => s.Spacing = parse_f64_libass(token),
                "angle" => s.Angle = parse_f64_libass(token),
                "borderstyle" => s.BorderStyle = parse_int_header_libass(token),
                "alignment" => s.Alignment = parse_int_header_libass(token),
                "justify" => s.Justify = parse_int_header_libass(token),
                "marginl" => s.MarginL = parse_int_header_libass(token),
                "marginr" => s.MarginR = parse_int_header_libass(token),
                "marginv" => s.MarginV = parse_int_header_libass(token),
                "encoding" => s.Encoding = parse_int_header_libass(token),
                "scalex" => s.ScaleX = parse_f64_libass(token),
                "scaley" => s.ScaleY = parse_f64_libass(token),
                "outline" => s.Outline = parse_f64_libass(token),
                "shadow" => s.Shadow = parse_f64_libass(token),
                "blur" => s.Blur = parse_f64_libass(token),
                _ => {}
            }
        }
    }
}

unsafe fn extract_track_fonts_if_enabled(track: &ASS_Track) {
    if track.library.is_null() || track.parser_priv.is_null() {
        return;
    }
    let lib = unsafe { &*track.library };
    if !lib.extract_fonts.load(Ordering::Relaxed) {
        return;
    }
    let fonts = unsafe { &*(track.parser_priv as *const TrackPriv) }
        .fonts
        .clone();
    if fonts.is_empty() {
        return;
    }
    if let Ok(mut guard) = lib.inner.write() {
        for font in fonts {
            guard.add_memory_font(&font.name, font.data.to_vec());
        }
    }
}

unsafe fn process_data_on_track(track: *mut ASS_Track, data: &[u8]) {
    let parsed = parse_script(data);
    unsafe {
        populate_track_from_parsed(&mut *track, parsed);
        extract_track_fonts_if_enabled(&*track);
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
            style_overrides: RwLock::new(Vec::new()),
            extract_fonts: std::sync::atomic::AtomicBool::new(false),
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
        if priv_.is_null() {
            return;
        }
        let dirs = if fonts_dir.is_null() {
            Vec::new()
        } else {
            vec![PathBuf::from(unsafe { c_str_to_string(fonts_dir) })]
        };
        let lib = unsafe { &*priv_ };
        if let Ok(mut guard) = lib.inner.write() {
            guard.set_extra_font_dirs(dirs);
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_extract_fonts(priv_: *mut ASS_Library, extract: c_int) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !priv_.is_null() {
            let lib = unsafe { &*priv_ };
            lib.extract_fonts.store(extract != 0, Ordering::Relaxed);
        }
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_style_overrides(
    priv_: *mut ASS_Library,
    list: *mut *mut c_char,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let lib = unsafe { &*priv_ };
        let mut copied = Vec::new();
        if !list.is_null() {
            for i in 0..4096usize {
                let entry = unsafe { *list.add(i) };
                if entry.is_null() {
                    break;
                }
                copied.push(unsafe { c_str_to_string(entry) });
            }
        }
        if let Ok(mut guard) = lib.style_overrides.write() {
            *guard = copied;
        }
    }));
}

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
pub unsafe extern "C" fn ass_clear_fonts(library: *mut ASS_Library) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if library.is_null() {
            return;
        }
        let lib = unsafe { &*library };
        if let Ok(mut guard) = lib.inner.write() {
            guard.clear_memory_fonts();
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
        // libass 0.17.x initializes this to ASS_OVERRIDE_BIT_SELECTIVE_FONT_SCALE.
        let cfg = RenderConfig {
            selective_override_bits: 1 << 1,
            ..Default::default()
        };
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
    priv_: *mut ASS_Renderer,
    default_font: *const c_char,
    default_family: *const c_char,
    _dfp: c_int,
    _config: *const c_char,
    update: c_int,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.default_font = if default_font.is_null() {
            None
        } else {
            Some(unsafe { c_str_to_string(default_font) })
        };
        r.cfg.default_family = if default_family.is_null() {
            None
        } else {
            Some(unsafe { c_str_to_string(default_family) })
        };
        if update != 0
            && let Some(path) = r.cfg.default_font.clone()
            && !path.is_empty()
            && std::fs::metadata(&path)
                .map(|m| m.is_file() && m.len() <= 64 * 1024 * 1024)
                .unwrap_or(false)
            && let Ok(bytes) = std::fs::read(&path)
        {
            let hint = std::path::Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(path.as_str())
                .to_string();
            if let Ok(mut lib) = r.lib.write() {
                lib.add_memory_font(&hint, bytes);
            }
        }
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_selective_style_override(
    priv_: *mut ASS_Renderer,
    style: *mut ASS_Style,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() || style.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        r.cfg.selective_style_override = Some(unsafe { style_to_style_data(&*style) });
        r.renderer.set_config(r.cfg.clone());
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_set_selective_style_override_enabled(
    priv_: *mut ASS_Renderer,
    bits: c_int,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if priv_.is_null() {
            return;
        }
        let r = unsafe { &mut *priv_ };
        if r.cfg.selective_override_bits != bits {
            r.cfg.selective_override_bits = bits;
            r.renderer.set_config(r.cfg.clone());
        }
    }));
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
    track: *mut ASS_Track,
    feature: c_int,
    enable: c_int,
) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() {
            return -1;
        }
        let t = unsafe { &mut *track };
        if t.parser_priv.is_null() {
            return -1;
        }
        let p = unsafe { &mut *(t.parser_priv as *mut TrackPriv) };
        if p.set_feature(feature, enable != 0) {
            0
        } else {
            -1
        }
    }))
    .unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_process_data(
    track: *mut ASS_Track,
    data: *mut c_char,
    size: c_int,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() || data.is_null() || size <= 0 {
            return;
        }
        let slice = unsafe { std::slice::from_raw_parts(data as *const u8, size as usize) };
        unsafe { process_data_on_track(track, slice) };
    }));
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
        unsafe {
            process_data_on_track(track, slice);
            apply_force_style(track);
        }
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
        let Some(ev_data) = subrs_core::parser::parse_chunk(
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
pub unsafe extern "C" fn ass_process_force_style(track: *mut ASS_Track) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        unsafe { apply_force_style(track) };
    }));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_read_styles(
    track: *mut ASS_Track,
    fname: *mut c_char,
    codepage: *mut c_char,
) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() || fname.is_null() {
            return 1;
        }
        let path = unsafe { c_str_to_string(fname) };
        let Ok(meta) = std::fs::metadata(&path) else {
            return 1;
        };
        if !meta.is_file() || meta.len() > 256 * 1024 * 1024 {
            return 1;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return 1;
        };
        let cp = if codepage.is_null() {
            None
        } else {
            Some(unsafe { c_str_to_string(codepage) })
        };
        let Some(styles) = parse_styles_with_codepage(&bytes, cp.as_deref()) else {
            return 1;
        };
        let t = unsafe { &mut *track };
        for st in &styles {
            if !unsafe { append_style(t, st) } {
                return 1;
            }
        }
        0
    }))
    .unwrap_or(1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_read_memory(
    library: *mut ASS_Library,
    buf: *mut c_char,
    bufsize: usize,
    codepage: *mut c_char,
) -> *mut ASS_Track {
    catch_unwind(AssertUnwindSafe(|| {
        if library.is_null() || buf.is_null() || bufsize > 256 * 1024 * 1024 {
            return ptr::null_mut();
        }
        let bytes = unsafe { std::slice::from_raw_parts(buf as *const u8, bufsize) };
        let cp = if codepage.is_null() {
            None
        } else {
            Some(unsafe { c_str_to_string(codepage) })
        };
        let Some(parsed) = parse_script_with_codepage(bytes, cp.as_deref()) else {
            return ptr::null_mut();
        };
        let track = unsafe { ass_new_track(library) };
        if track.is_null() {
            return ptr::null_mut();
        }
        unsafe {
            populate_track_from_parsed(&mut *track, parsed);
            apply_force_style(track);
            extract_track_fonts_if_enabled(&*track);
        }
        track
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_read_file(
    library: *mut ASS_Library,
    fname: *mut c_char,
    codepage: *mut c_char,
) -> *mut ASS_Track {
    catch_unwind(AssertUnwindSafe(|| {
        if library.is_null() || fname.is_null() {
            return ptr::null_mut();
        }
        let path = unsafe { c_str_to_string(fname) };
        let Ok(meta) = std::fs::metadata(&path) else {
            return ptr::null_mut();
        };
        if !meta.is_file() || meta.len() > 256 * 1024 * 1024 {
            return ptr::null_mut();
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return ptr::null_mut();
        };
        let cp = if codepage.is_null() {
            None
        } else {
            Some(unsafe { c_str_to_string(codepage) })
        };
        let Some(parsed) = parse_script_with_codepage(&bytes, cp.as_deref()) else {
            return ptr::null_mut();
        };
        let track = unsafe { ass_new_track(library) };
        if track.is_null() {
            return ptr::null_mut();
        }
        unsafe {
            populate_track_from_parsed(&mut *track, parsed);
            apply_force_style(track);
            extract_track_fonts_if_enabled(&*track);
            (*track).name = c_strdup(&path);
        }
        track
    }))
    .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_step_sub(
    track: *mut ASS_Track,
    now: c_longlong,
    movement: c_int,
) -> c_longlong {
    catch_unwind(AssertUnwindSafe(|| {
        if track.is_null() {
            return 0;
        }
        let t = unsafe { &*track };
        if t.n_events <= 0 || t.events.is_null() {
            return 0;
        }
        let events = unsafe { std::slice::from_raw_parts(t.events, t.n_events as usize) };
        let direction: i64 = match movement.cmp(&0) {
            std::cmp::Ordering::Greater => 1,
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
        };
        let mut target = now;
        let mut remaining = movement as i64;
        let mut best: Option<&ASS_Event> = None;
        loop {
            let mut closest: Option<&ASS_Event> = None;
            let mut closest_time = now;
            for ev in events {
                if direction < 0 {
                    let end = ev.Start.saturating_add(ev.Duration);
                    if end < target && closest.is_none_or(|_| end > closest_time) {
                        closest = Some(ev);
                        closest_time = end;
                    }
                } else if direction > 0 {
                    let start = ev.Start;
                    if start > target && closest.is_none_or(|_| start < closest_time) {
                        closest = Some(ev);
                        closest_time = start;
                    }
                } else {
                    let start = ev.Start;
                    if start < target && closest.is_none_or(|_| start >= closest_time) {
                        closest = Some(ev);
                        closest_time = start;
                    }
                }
            }
            target = closest_time.saturating_add(direction);
            remaining -= direction;
            if let Some(ev) = closest {
                best = Some(ev);
            }
            if remaining == 0 {
                break;
            }
        }
        best.map(|ev| ev.Start - now).unwrap_or(0)
    }))
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_malloc(size: usize) -> *mut c_void {
    catch_unwind(|| unsafe { libc::malloc(size) }).unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ass_free(ptr_: *mut c_void) {
    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
        libc::free(ptr_);
    }));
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

    fn test_fonts_dir() -> CString {
        CString::new(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/fonts")
                .to_string_lossy()
                .into_owned(),
        )
        .unwrap()
    }

    fn temp_path(ext: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "subsubrs_capi_{}_{}_{}.{}",
            std::process::id(),
            nanos,
            std::thread::current().name().unwrap_or("t").replace("::", "_"),
            ext
        ))
    }

    unsafe fn cstr(p: *const c_char) -> String {
        if p.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    }

    #[test]
    fn style_overrides_force_style_and_color_roundtrip() {
        unsafe {
            let lib = ass_library_init();
            assert!(!lib.is_null());
            let entries = [
                "PlayResX=800",
                "WrapStyle=1",
                "Default.FontName=DejaVu Sans",
                "Default.FontSize=36",
                "Default.Bold=1",
                "Default.Italic=1",
                "Default.PrimaryColour=&H00FF0000",
                "Default.SecondaryColour=&H0000FF00",
                "Default.OutlineColour=&H000000FF",
                "Default.BackColour=&H80000000",
                "Default.ScaleX=1.5",
                "Default.ScaleY=2.0",
                "Default.Alignment=5",
                "Default.Outline=3",
                "Default.Shadow=1",
                "Default.Blur=1.5",
                "Default.Justify=3",
                "Default.MarginL=11",
                "Other.FontName=Liberation Serif",
                "Other.AlphaLevel=64",
            ];
            let cs: Vec<CString> = entries.iter().map(|e| CString::new(*e).unwrap()).collect();
            let mut ptrs: Vec<*mut c_char> = cs.iter().map(|c| c.as_ptr() as *mut c_char).collect();
            ptrs.push(ptr::null_mut());
            ass_set_style_overrides(lib, ptrs.as_mut_ptr());

            let script = "[Script Info]\nPlayResX: 640\nPlayResY: 360\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, MarginL, MarginR, MarginV, Alignment, Encoding\nStyle: Default,Liberation Sans,24,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,1,0,10,10,10,2,1\nStyle: Other,Liberation Sans,24,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,1,0,10,10,10,2,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,Hello\n";
            let mut script_bytes = script.as_bytes().to_vec();
            let track = ass_read_memory(
                lib,
                script_bytes.as_mut_ptr() as *mut c_char,
                script_bytes.len(),
                ptr::null_mut(),
            );
            assert!(!track.is_null());
            assert_eq!((*track).PlayResX, 800);
            assert_eq!((*track).WrapStyle, 1);
            assert_eq!((*track).n_styles, 2);
            let styles = std::slice::from_raw_parts((*track).styles, 2);
            let def = &styles[0];
            assert_eq!(cstr(def.Name), "Default");
            assert_eq!(cstr(def.FontName), "DejaVu Sans");
            assert!((def.FontSize - 36.0).abs() < 1e-6);
            assert_eq!(def.Bold, 1);
            assert_eq!(def.Italic, 1);
            // C ABI ASS_Style colors are 0xRRGGBBAA.
            assert_eq!(def.PrimaryColour, 0x0000_FF00);
            assert_eq!(def.SecondaryColour, 0x00FF_0000);
            assert_eq!(def.OutlineColour, 0xFF00_0000);
            assert_eq!(def.BackColour, 0x0000_0080);
            assert!((def.ScaleX - 1.5).abs() < 1e-6);
            assert!((def.ScaleY - 2.0).abs() < 1e-6);
            assert_eq!(def.Alignment, 5);
            assert!((def.Outline - 3.0).abs() < 1e-6);
            assert!((def.Shadow - 1.0).abs() < 1e-6);
            assert!((def.Blur - 1.5).abs() < 1e-6);
            assert_eq!(def.Justify, 3);
            assert_eq!(def.MarginL, 11);
            let other = &styles[1];
            assert_eq!(cstr(other.FontName), "Liberation Serif");
            assert_eq!(other.PrimaryColour, 0xFFFF_FF40);
            assert_eq!(other.OutlineColour, 0x0000_0040);
            assert_eq!(other.BackColour, 0x0000_0040);

            // Reprocessing an already-parsed track with a new override list works too.
            let new_entries = [CString::new("Default.PrimaryColour=&H000000FF").unwrap()];
            let mut new_ptrs: Vec<*mut c_char> = new_entries
                .iter()
                .map(|c| c.as_ptr() as *mut c_char)
                .collect();
            new_ptrs.push(ptr::null_mut());
            ass_set_style_overrides(lib, new_ptrs.as_mut_ptr());
            ass_process_force_style(track);
            let def = &std::slice::from_raw_parts((*track).styles, 2)[0];
            assert_eq!(def.PrimaryColour, 0xFF00_0000);

            ass_free_track(track);
            ass_library_done(lib);
        }
    }

    #[test]
    fn selective_override_step_sub_and_default_fonts() {
        unsafe {
            let lib = ass_library_init();
            assert!(!lib.is_null());
            let fonts_dir = test_fonts_dir();
            ass_set_fonts_dir(lib, fonts_dir.as_ptr());

            let renderer = ass_renderer_init(lib);
            assert!(!renderer.is_null());
            ass_set_frame_size(renderer, 640, 480);
            ass_set_storage_size(renderer, 640, 480);
            assert_eq!((*renderer).cfg.selective_override_bits, 1 << 1);

            let font_path = CString::new(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../fixtures/fonts/DejaVuSans.ttf")
                    .to_string_lossy()
                    .into_owned(),
            )
            .unwrap();
            let family = CString::new("DejaVu Sans").unwrap();
            ass_set_fonts(
                renderer,
                font_path.as_ptr(),
                family.as_ptr(),
                0,
                ptr::null(),
                1,
            );
            assert_eq!(
                (*renderer).cfg.default_family.as_deref(),
                Some("DejaVu Sans")
            );
            assert_eq!(
                (*renderer).cfg.default_font.as_deref(),
                font_path.to_str().ok()
            );
            let mem_fonts = |l: *mut ASS_Library| -> usize {
                (*l).inner.read().unwrap().memory_font_count()
            };
            assert_eq!(mem_fonts(lib), 1);
            // update=0 keeps existing fonts without duplicating the default font.
            ass_set_fonts(renderer, font_path.as_ptr(), family.as_ptr(), 0, ptr::null(), 0);
            assert_eq!(mem_fonts(lib), 1);
            ass_clear_fonts(lib);
            assert_eq!(mem_fonts(lib), 0);

            let mut user = ASS_Style {
                Name: ptr::null_mut(),
                FontName: ptr::null_mut(),
                FontSize: 60.0,
                PrimaryColour: 0xFF00_0000, // opaque red in 0xRRGGBBAA
                SecondaryColour: 0x0000_00FF,
                OutlineColour: 0xFF00_0000,
                BackColour: 0x0000_0000,
                Bold: 0,
                Italic: 0,
                Underline: 0,
                StrikeOut: 0,
                ScaleX: 1.0,
                ScaleY: 1.0,
                Spacing: 0.0,
                Angle: 0.0,
                BorderStyle: 1,
                Outline: 2.0,
                Shadow: 0.0,
                Alignment: 2,
                MarginL: 0,
                MarginR: 0,
                MarginV: 0,
                Encoding: 1,
                treat_fontname_as_pattern: 0,
                Blur: 0.0,
                Justify: 0,
            };
            ass_set_selective_style_override(renderer, &mut user);
            assert_eq!(
                (*renderer)
                    .cfg
                    .selective_style_override
                    .as_ref()
                    .unwrap()
                    .primary_colour,
                0x0000_00FF
            );
            ass_set_selective_style_override_enabled(renderer, 1);
            assert_eq!((*renderer).cfg.selective_override_bits, 1);

            let script = "[Script Info]\nPlayResX: 640\nPlayResY: 480\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,24,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,1,0,2,20,20,20,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Hello\nDialogue: 1,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\\\pos(320,240)}Explicit\n";
            let mut bytes = script.as_bytes().to_vec();
            let track = ass_read_memory(
                lib,
                bytes.as_mut_ptr() as *mut c_char,
                bytes.len(),
                ptr::null_mut(),
            );
            assert!(!track.is_null());
            assert_eq!((*track).n_events, 2);

            let mut change = 0;
            let _ = ass_render_frame(renderer, track, 1000, &mut change);
            // Step through events: no event starts after 1000ms; one starts 1ms
            // after now=-1; with both events starting at 0, moving back reports
            // the earliest start relative to now.
            assert_eq!(ass_step_sub(track, 1000, 1), 0);
            assert_eq!(ass_step_sub(track, -1, 1), 1);
            assert_eq!(ass_step_sub(track, 10_000, -1), 0 - 10_000);
            assert_eq!(ass_step_sub(track, 10_000, -2), 0 - 10_000);
            // movement 0 selects the event starting latest before `now`.
            assert_eq!(ass_step_sub(track, 1000, 0), -1000);
            assert_eq!(ass_step_sub(ptr::null_mut(), 1000, 1), 0);

            // Disabling the override still renders the same content.
            ass_set_selective_style_override_enabled(renderer, 0);
            let img = ass_render_frame(renderer, track, 1000, ptr::null_mut());
            assert!(!img.is_null());
            assert_eq!(ass_render_frame(ptr::null_mut(), track, 1000, ptr::null_mut()), ptr::null_mut());

            let p = ass_malloc(32);
            assert!(!p.is_null());
            ass_free(p);

            ass_free_track(track);
            ass_renderer_done(renderer);
            ass_library_done(lib);
        }
    }

    #[test]
    fn codepage_read_styles_features_and_extract_fonts() {
        unsafe {
            let lib = ass_library_init();
            assert!(!lib.is_null());
            let fonts_dir = test_fonts_dir();
            ass_set_fonts_dir(lib, fonts_dir.as_ptr());

            let header = "[Script Info]\nPlayResX: 640\nPlayResY: 360\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Liberation Sans,24,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,1,0,2,20,20,20,1\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,";
            let mut script = header.as_bytes().to_vec();
            script.extend_from_slice(b"caf\xe9\r\n");
            let cp = CString::new("WINDOWS-1252").unwrap();
            let track = ass_read_memory(
                lib,
                script.as_mut_ptr() as *mut c_char,
                script.len(),
                cp.as_ptr() as *mut c_char,
            );
            assert!(!track.is_null());
            let events = std::slice::from_raw_parts((*track).events, (*track).n_events as usize);
            assert_eq!(cstr(events[0].Text), "café");
            ass_free_track(track);

            let bad_cp = CString::new("NO_SUCH_CODEPAGE").unwrap();
            assert!(ass_read_memory(
                lib,
                script.as_mut_ptr() as *mut c_char,
                script.len(),
                bad_cp.as_ptr() as *mut c_char,
            )
            .is_null());

            let path = temp_path("ass");
            std::fs::write(&path, &script).unwrap();
            let path_c = CString::new(path.to_string_lossy().as_bytes()).unwrap();
            let file_track = ass_read_file(
                lib,
                path_c.as_ptr() as *mut c_char,
                cp.as_ptr() as *mut c_char,
            );
            assert!(!file_track.is_null());
            let events =
                std::slice::from_raw_parts((*file_track).events, (*file_track).n_events as usize);
            assert_eq!(cstr(events[0].Text), "café");
            assert_eq!(cstr((*file_track).name), path.to_string_lossy());
            ass_free_track(file_track);
            let _ = std::fs::remove_file(&path);

            // ass_read_styles appends styles from a standalone fragment.
            let style_path = temp_path("styles.ass");
            std::fs::write(
                &style_path,
                "[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Extra,DejaVu Sans,33,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,1,0,2,10,10,10,1\n",
            )
            .unwrap();
            let style_path_c = CString::new(style_path.to_string_lossy().as_bytes()).unwrap();
            let style_track = ass_new_track(lib);
            assert_eq!(
                ass_read_styles(
                    style_track,
                    style_path_c.as_ptr() as *mut c_char,
                    ptr::null_mut()
                ),
                0
            );
            assert_eq!((*style_track).n_styles, 1);
            assert_eq!(
                cstr((*std::slice::from_raw_parts((*style_track).styles, 1))[0].Name),
                "Extra"
            );
            let missing = CString::new("/nonexistent/subass/styles.ass").unwrap();
            assert_eq!(
                ass_read_styles(
                    style_track,
                    missing.as_ptr() as *mut c_char,
                    ptr::null_mut()
                ),
                1
            );
            let _ = std::fs::remove_file(&style_path);

            // Track feature toggles mirror libass return codes and bitmask.
            assert_eq!(ass_track_set_feature(style_track, 0, 1), 0);
            let priv_state = &*((*style_track).parser_priv as *const TrackPriv);
            assert_eq!(priv_state.feature_flags, 0b1110);
            assert_eq!(ass_track_set_feature(style_track, 2, 0), 0);
            assert_eq!(priv_state.feature_flags, 0b1010);
            assert_eq!(ass_track_set_feature(style_track, -1, 1), -1);
            assert_eq!(ass_track_set_feature(style_track, 31, 1), -1);
            ass_free_track(style_track);

            // ass_process_data parses standalone script data into an existing track.
            let data_track = ass_new_track(lib);
            let mut data = script.clone();
            ass_process_data(
                data_track,
                data.as_mut_ptr() as *mut c_char,
                data.len() as c_int,
            );
            assert_eq!((*data_track).n_events, 1);
            assert_eq!((*data_track).n_styles, 1);
            ass_free_track(data_track);

            // Embedded [Fonts] are extracted into the library when enabled.
            let warn = |l: *mut ASS_Library| (*l).inner.read().unwrap().memory_font_count();
            assert_eq!(warn(lib), 0);
            ass_set_extract_fonts(lib, 1);
            let embedded_path = CString::new(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../fixtures/08_embedded_fonts_uu.ass")
                    .to_string_lossy()
                    .into_owned(),
            )
            .unwrap();
            let embedded = ass_read_file(
                lib,
                embedded_path.as_ptr() as *mut c_char,
                ptr::null_mut(),
            );
            assert!(!embedded.is_null());
            assert_eq!(warn(lib), 1);
            ass_clear_fonts(lib);
            assert_eq!(warn(lib), 0);
            ass_free_track(embedded);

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
