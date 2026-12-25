//! Dev-only thin FFI wrapper around system `libass` C reference library.

use std::ffi::{c_char, c_int, c_longlong, c_uchar, c_void, CString};
use std::path::Path;
use std::ptr;

use crate::metrics::RgbaLayer;

const ASS_FONTPROVIDER_FONTCONFIG: c_int = 3;

#[repr(C)]
struct AssImage {
    w: c_int,
    h: c_int,
    stride: c_int,
    bitmap: *mut c_uchar,
    color: u32,
    dst_x: c_int,
    dst_y: c_int,
    next: *mut AssImage,
    _type: c_int,
}

unsafe extern "C" {
    fn ass_library_init() -> *mut c_void;
    fn ass_library_done(priv_: *mut c_void);
    fn ass_set_fonts_dir(priv_: *mut c_void, fonts_dir: *const c_char);
    fn ass_set_extract_fonts(priv_: *mut c_void, extract: c_int);
    fn ass_renderer_init(library: *mut c_void) -> *mut c_void;
    fn ass_renderer_done(priv_: *mut c_void);
    fn ass_set_frame_size(priv_: *mut c_void, w: c_int, h: c_int);
    fn ass_set_storage_size(priv_: *mut c_void, w: c_int, h: c_int);
    fn ass_set_fonts(
        priv_: *mut c_void,
        default_font: *const c_char,
        default_family: *const c_char,
        dfp: c_int,
        config: *const c_char,
        update: c_int,
    );
    fn ass_read_file(library: *mut c_void, fname: *mut c_char, codepage: *mut c_char)
        -> *mut c_void;
    fn ass_free_track(track: *mut c_void);
    fn ass_render_frame(
        priv_: *mut c_void,
        track: *mut c_void,
        now: c_longlong,
        detect_change: *mut c_int,
    ) -> *mut AssImage;
}

fn ensure_system_libass() -> Result<(), String> {
    if let Ok(maps) = std::fs::read_to_string("/proc/self/maps")
        && maps.contains("libsubrs_capi")
    {
        return Err(
            "ref_libass loaded libsubrs_capi.so instead of system libass.so.9; run target/release/subrs-diff-test directly instead of `cargo run`".to_string(),
        );
    }
    Ok(())
}

fn write_isolated_fonts_conf(fonts_dir: &Path) -> Result<std::path::PathBuf, String> {
    let abs_dir = std::fs::canonicalize(fonts_dir)
        .map_err(|e| format!("canonicalize {}: {e}", fonts_dir.display()))?;
    let conf_path = std::env::temp_dir().join("subass_ref_fonts.conf");
    let cache_dir = std::env::temp_dir().join("subass_ref_fc_cache");
    let xml = format!(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"fonts.dtd\">\n<fontconfig>\n  <dir>{}</dir>\n  <cachedir>{}</cachedir>\n</fontconfig>\n",
        abs_dir.display(),
        cache_dir.display()
    );
    std::fs::write(&conf_path, xml).map_err(|e| format!("write fonts.conf: {e}"))?;
    Ok(conf_path)
}

pub fn render_with_libass(
    ass_path: &Path,
    fonts_dir: &Path,
    w: u32,
    h: u32,
    t_ms: i64,
    codepage: Option<&str>,
) -> Result<Vec<RgbaLayer>, String> {
    ensure_system_libass()?;
    let conf_path = write_isolated_fonts_conf(fonts_dir)?;
    let conf_c = CString::new(conf_path.to_string_lossy().as_bytes())
        .map_err(|_| "invalid fonts.conf path".to_string())?;
    let fonts_c = CString::new(fonts_dir.to_string_lossy().as_bytes())
        .map_err(|_| "invalid fonts_dir".to_string())?;
    let path_c = CString::new(ass_path.to_string_lossy().as_bytes())
        .map_err(|_| "invalid ass_path".to_string())?;
    let family_c = CString::new("Liberation Sans").map_err(|_| "invalid family".to_string())?;
    let codepage_c = match codepage {
        Some(cp) => Some(CString::new(cp).map_err(|_| "invalid codepage".to_string())?),
        None => None,
    };

    let mut out = Vec::new();
    unsafe {
        let lib = ass_library_init();
        if lib.is_null() {
            return Err("ass_library_init failed".to_string());
        }
        ass_set_fonts_dir(lib, fonts_c.as_ptr());
        ass_set_extract_fonts(lib, 1);

        let renderer = ass_renderer_init(lib);
        if renderer.is_null() {
            ass_library_done(lib);
            return Err("ass_renderer_init failed".to_string());
        }
        ass_set_frame_size(renderer, w as c_int, h as c_int);
        ass_set_storage_size(renderer, w as c_int, h as c_int);
        ass_set_fonts(
            renderer,
            ptr::null(),
            family_c.as_ptr(),
            ASS_FONTPROVIDER_FONTCONFIG,
            conf_c.as_ptr(),
            1,
        );

        let track = ass_read_file(
            lib,
            path_c.as_ptr() as *mut c_char,
            codepage_c
                .as_ref()
                .map(|c| c.as_ptr() as *mut c_char)
                .unwrap_or(ptr::null_mut()),
        );
        if track.is_null() {
            ass_renderer_done(renderer);
            ass_library_done(lib);
            return Err(format!("ass_read_file failed for {}", ass_path.display()));
        }

        let mut change: c_int = 0;
        let mut cur = ass_render_frame(renderer, track, t_ms as c_longlong, &mut change);
        while !cur.is_null() {
            let img = &*cur;
            if img.w > 0 && img.h > 0 && !img.bitmap.is_null() {
                let stride = img.stride as usize;
                let w_u = img.w as usize;
                let h_u = img.h as usize;
                let mut alpha = Vec::with_capacity(w_u * h_u);
                for row in 0..h_u {
                    let row_ptr = img.bitmap.add(row * stride);
                    let slice = std::slice::from_raw_parts(row_ptr, w_u);
                    alpha.extend_from_slice(slice);
                }
                out.push(RgbaLayer {
                    x: img.dst_x,
                    y: img.dst_y,
                    w: img.w as u32,
                    h: img.h as u32,
                    stride: w_u,
                    alpha,
                    color: img.color,
                });
            }
            cur = img.next;
        }

        ass_free_track(track);
        ass_renderer_done(renderer);
        ass_library_done(lib);
    }
    Ok(out)
}
