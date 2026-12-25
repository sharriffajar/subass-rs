//! Pure-Rust font scanner, lazy `cmap` coverage, alias map, and per-char fallback (zero `libfontconfig`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use read_fonts::types::NameId;
use read_fonts::{FileRef, TableProvider};
use skrifa::MetadataProvider;

use crate::parser::EmbeddedFont;
use crate::LibraryConfig;

/// Stable handle to an indexed font face.
///
/// High bit (`0x8000_0000`) marks a track-embedded font from `[Fonts]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontId(pub u32);

pub const TRACK_FONT_FLAG: u32 = 0x8000_0000;

impl FontId {
    pub fn track_embedded(idx: u32) -> Self {
        Self(TRACK_FONT_FLAG | idx)
    }

    pub fn is_track_embedded(self) -> bool {
        (self.0 & TRACK_FONT_FLAG) != 0
    }
}

/// Compact metadata extracted from a font face without eagerly parsing `cmap`.
#[derive(Debug)]
pub struct FontFace {
    pub id: FontId,
    pub path: Option<PathBuf>,
    pub face_index: u32,
    pub names_lower: Vec<String>,
    pub weight: u16,
    pub italic: bool,
    pub cmap_ranges: OnceLock<Vec<(u32, u32)>>,
}

struct OsFontCache {
    map: HashMap<FontId, Arc<[u8]>>,
    order: std::collections::VecDeque<FontId>,
    used_bytes: usize,
}

impl OsFontCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: std::collections::VecDeque::new(),
            used_bytes: 0,
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.used_bytes = 0;
    }

    fn get(&self, id: &FontId) -> Option<Arc<[u8]>> {
        self.map.get(id).cloned()
    }

    fn insert(&mut self, id: FontId, data: Arc<[u8]>, max_bytes: usize) {
        let len = data.len();
        if max_bytes == 0 || len > max_bytes {
            return;
        }
        if let Some(prev) = self.map.remove(&id) {
            self.used_bytes = self.used_bytes.saturating_sub(prev.len());
            self.order.retain(|k| k != &id);
        }
        self.used_bytes = self.used_bytes.saturating_add(len);
        self.order.push_back(id);
        self.map.insert(id, data);
        while self.used_bytes > max_bytes
            && let Some(oldest) = self.order.pop_front()
        {
            if let Some(old) = self.map.remove(&oldest) {
                self.used_bytes = self.used_bytes.saturating_sub(old.len());
            }
        }
    }
}

/// Shared pure-Rust font library (no `libfontconfig`, no `unsafe`).
pub struct Library {
    pub cfg: LibraryConfig,
    pub font_generation: u64,
    faces: Vec<FontFace>,
    os_bytes: RwLock<OsFontCache>,
    mem_bytes: HashMap<FontId, Arc<[u8]>>,
    mem_total_bytes: usize,
}

impl Library {
    pub fn new(cfg: LibraryConfig) -> Self {
        let mut lib = Self {
            cfg,
            font_generation: 1,
            faces: Vec::new(),
            os_bytes: RwLock::new(OsFontCache::new()),
            mem_bytes: HashMap::new(),
            mem_total_bytes: 0,
        };
        let mut dirs = lib.cfg.extra_font_dirs.clone();
        if lib.cfg.scan_system_fonts {
            dirs.extend(default_system_font_dirs());
        }
        lib.scan_dirs(&dirs);
        lib
    }

    pub fn set_extra_font_dirs(&mut self, dirs: Vec<PathBuf>) {
        self.cfg.extra_font_dirs = dirs;
        self.faces.retain(|f| f.path.is_none());
        if let Ok(mut guard) = self.os_bytes.write() {
            guard.clear();
        }
        let mut scan = self.cfg.extra_font_dirs.clone();
        if self.cfg.scan_system_fonts {
            scan.extend(default_system_font_dirs());
        }
        self.scan_dirs(&scan);
        self.font_generation = self.font_generation.wrapping_add(1);
    }

    pub fn add_memory_font(&mut self, name: &str, data: Vec<u8>) -> bool {
        if data.len() > 64 * 1024 * 1024
            || self.mem_total_bytes.saturating_add(data.len()) > self.cfg.max_mem_font_bytes
        {
            tracing::warn!(name, len = data.len(), "memory font rejected: size limit");
            return false;
        }
        let arc: Arc<[u8]> = Arc::from(data);
        let Ok(file_ref) = FileRef::new(&arc) else {
            return false;
        };
        let count = match &file_ref {
            FileRef::Font(_) => 1,
            FileRef::Collection(c) => c.len(),
        };
        let mut added = false;
        for idx in 0..count {
            let font_res = match &file_ref {
                FileRef::Font(f) => Ok(f.clone()),
                FileRef::Collection(c) => c.get(idx),
            };
            if let Ok(font) = font_res {
                let (mut names, weight, italic) = extract_face_metadata(&font);
                let hint = name.trim().to_ascii_lowercase();
                if !hint.is_empty() && !names.contains(&hint) {
                    names.push(hint);
                }
                let id = FontId(self.faces.len() as u32);
                self.faces.push(FontFace {
                    id,
                    path: None,
                    face_index: idx,
                    names_lower: names,
                    weight,
                    italic,
                    cmap_ranges: OnceLock::new(),
                });
                self.mem_bytes.insert(id, Arc::clone(&arc));
                added = true;
            }
        }
        if added {
            self.mem_total_bytes += arc.len();
            self.font_generation = self.font_generation.wrapping_add(1);
        }
        added
    }

    pub fn clear_memory_fonts(&mut self) {
        self.faces.retain(|f| f.path.is_some());
        self.mem_bytes.clear();
        self.mem_total_bytes = 0;
        self.font_generation = self.font_generation.wrapping_add(1);
    }

    /// Number of faces currently registered from `ass_add_font` / extracted `[Fonts]`.
    pub fn memory_font_count(&self) -> usize {
        self.mem_bytes.len()
    }

    /// Resolve a font face by name, weight, and italic, preferring track-embedded `[Fonts]`.
    pub fn resolve_with_embedded(
        &self,
        family: &str,
        weight: u16,
        italic: bool,
        embedded: &[EmbeddedFont],
    ) -> Option<(FontId, u16, bool)> {
        self.resolve_with_embedded_fallback(family, weight, italic, embedded, None)
    }

    /// Resolve a font face, using `default_family` before the arbitrary first-face fallback.
    pub fn resolve_with_embedded_fallback(
        &self,
        family: &str,
        weight: u16,
        italic: bool,
        embedded: &[EmbeddedFont],
        default_family: Option<&str>,
    ) -> Option<(FontId, u16, bool)> {
        let target = family.trim().to_ascii_lowercase();
        if let Some((idx, w, it)) = match_embedded(&target, weight, italic, embedded) {
            return Some((FontId::track_embedded(idx as u32), w, it));
        }
        if let Some(face) = self.find_match(family, weight, italic) {
            return Some((face.id, face.weight, face.italic));
        }
        if let Some(def) = default_family.map(str::trim).filter(|s| !s.is_empty()) {
            let def_lower = def.to_ascii_lowercase();
            if let Some((idx, w, it)) = match_embedded(&def_lower, weight, italic, embedded) {
                return Some((FontId::track_embedded(idx as u32), w, it));
            }
            if let Some(face) = self.find_match(def, weight, italic) {
                return Some((face.id, face.weight, face.italic));
            }
        }
        let face = self.faces.first()?;
        Some((face.id, face.weight, face.italic))
    }

    pub fn resolve(&self, family: &str, weight: u16, italic: bool) -> Option<&FontFace> {
        self.find_match(family, weight, italic)
            .or_else(|| self.faces.first())
    }

    fn find_match(&self, family: &str, weight: u16, italic: bool) -> Option<&FontFace> {
        if self.faces.is_empty() {
            return None;
        }
        let target = family.trim().to_ascii_lowercase();
        let candidates = alias_candidates(&target);

        for name in std::iter::once(target.as_str()).chain(candidates.iter().copied()) {
            let mut best: Option<(&FontFace, u32)> = None;
            for face in &self.faces {
                if !face.names_lower.iter().any(|n| n == name) {
                    continue;
                }
                let mem_penalty = if face.path.is_some() { 1 } else { 0 };
                let weight_diff = (face.weight as i32 - weight as i32).unsigned_abs();
                let italic_penalty = if face.italic != italic { 100 } else { 0 };
                let score = weight_diff + italic_penalty + mem_penalty;
                if best.is_none_or(|(_, s)| score < s) {
                    best = Some((face, score));
                }
            }
            if let Some((face, _)) = best {
                return Some(face);
            }
        }
        None
    }

    /// Check whether a font face maps `ch` to a non-zero glyph (lazily parses `cmap`).
    pub fn has_char(&self, id: FontId, ch: char, embedded: &[EmbeddedFont]) -> bool {
        if id.is_track_embedded() {
            let Some((bytes, idx)) = self.font_bytes_with_embedded(id, embedded) else {
                return false;
            };
            return skrifa::FontRef::from_index(&bytes, idx)
                .ok()
                .and_then(|f| f.charmap().map(ch))
                .is_some_and(|g| g.to_u32() != 0);
        }
        let Some(face) = self.faces.iter().find(|f| f.id == id) else {
            return false;
        };
        let ranges = face.cmap_ranges.get_or_init(|| {
            let Some((bytes, idx)) = self.font_bytes(id) else {
                return Vec::new();
            };
            build_cmap_ranges(&bytes, idx)
        });
        ranges_contain(ranges, ch as u32)
    }

    /// Pick a font face covering `ch`, keeping `primary` when supported.
    pub fn fallback_for_char(
        &self,
        primary: FontId,
        ch: char,
        weight: u16,
        italic: bool,
        embedded: &[EmbeddedFont],
    ) -> (FontId, u16, bool) {
        if self.has_char(primary, ch, embedded) {
            return self.face_meta(primary, embedded).unwrap_or((primary, weight, italic));
        }
        for (idx, ef) in embedded.iter().enumerate() {
            let id = FontId::track_embedded(idx as u32);
            if id != primary && self.has_char(id, ch, embedded) {
                let (w, it) = read_fonts::FontRef::from_index(&ef.data, 0)
                    .ok()
                    .map(|f| {
                        let (_, w, it) = extract_face_metadata(&f);
                        (w, it)
                    })
                    .unwrap_or((400, false));
                return (id, w, it);
            }
        }
        let mut best: Option<(&FontFace, u32)> = None;
        for face in &self.faces {
            if face.id == primary {
                continue;
            }
            if !self.has_char(face.id, ch, embedded) {
                continue;
            }
            let mem_penalty = if face.path.is_some() { 1 } else { 0 };
            let weight_diff = (face.weight as i32 - weight as i32).unsigned_abs();
            let italic_penalty = if face.italic != italic { 500 } else { 0 };
            let score = weight_diff + italic_penalty + mem_penalty;
            if best.is_none_or(|(_, s)| score < s) {
                best = Some((face, score));
            }
        }
        if let Some((face, _)) = best {
            (face.id, face.weight, face.italic)
        } else {
            self.face_meta(primary, embedded).unwrap_or((primary, weight, italic))
        }
    }

    pub fn face_meta(&self, id: FontId, embedded: &[EmbeddedFont]) -> Option<(FontId, u16, bool)> {
        if id.is_track_embedded() {
            let ef = embedded.get((id.0 & !TRACK_FONT_FLAG) as usize)?;
            let font = read_fonts::FontRef::from_index(&ef.data, 0).ok()?;
            let (_, w, it) = extract_face_metadata(&font);
            return Some((id, w, it));
        }
        let f = self.faces.iter().find(|f| f.id == id)?;
        Some((f.id, f.weight, f.italic))
    }

    pub fn font_bytes_with_embedded(
        &self,
        id: FontId,
        embedded: &[EmbeddedFont],
    ) -> Option<(Arc<[u8]>, u32)> {
        if id.is_track_embedded() {
            let ef = embedded.get((id.0 & !TRACK_FONT_FLAG) as usize)?;
            return Some((Arc::clone(&ef.data), 0));
        }
        self.font_bytes(id)
    }

    pub fn font_bytes(&self, id: FontId) -> Option<(Arc<[u8]>, u32)> {
        let face = self.faces.iter().find(|f| f.id == id)?;
        if let Some(mem) = self.mem_bytes.get(&id) {
            return Some((Arc::clone(mem), face.face_index));
        }
        if let Ok(guard) = self.os_bytes.read()
            && let Some(cached) = guard.get(&id)
        {
            return Some((cached, face.face_index));
        }
        let path = face.path.as_ref()?;
        let data = fs::read(path).ok()?;
        let arc: Arc<[u8]> = Arc::from(data);
        if let Ok(mut guard) = self.os_bytes.write() {
            guard.insert(id, Arc::clone(&arc), self.cfg.max_os_font_bytes);
        }
        Some((arc, face.face_index))
    }

    fn scan_dirs(&mut self, dirs: &[PathBuf]) {
        let cache_sig = if self.cfg.scan_system_fonts {
            Some(compute_dir_signature(dirs))
        } else {
            None
        };
        if let Some(ref sig) = cache_sig
            && self.try_load_font_index_cache(sig)
        {
            return;
        }
        let mut visited_dirs = HashSet::new();
        for dir in dirs {
            self.scan_dir_recursive(dir, &mut visited_dirs);
        }
        if let Some(ref sig) = cache_sig {
            self.save_font_index_cache(sig);
        }
    }

    fn try_load_font_index_cache(&mut self, expected_sig: &str) -> bool {
        let Some(cache_path) = font_index_cache_path() else {
            return false;
        };
        let Ok(content) = fs::read_to_string(&cache_path) else {
            return false;
        };
        let mut lines = content.lines();
        let Some(header) = lines.next() else {
            return false;
        };
        if header != expected_sig {
            return false;
        }
        let mut loaded = Vec::new();
        for line in lines {
            let mut parts = line.splitn(4, '\t');
            let (Some(face_idx_s), Some(weight_s), Some(italic_s), Some(rest)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return false;
            };
            let Some((path_s, names_s)) = rest.split_once('\t') else {
                return false;
            };
            let (Ok(face_index), Ok(weight)) = (face_idx_s.parse::<u32>(), weight_s.parse::<u16>())
            else {
                return false;
            };
            let italic = italic_s == "1";
            let path = PathBuf::from(path_s);
            let names_lower: Vec<String> = names_s
                .split('|')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
            if names_lower.is_empty() {
                continue;
            }
            let id = FontId((self.faces.len() + loaded.len()) as u32);
            loaded.push(FontFace {
                id,
                path: Some(path),
                face_index,
                names_lower,
                weight,
                italic,
                cmap_ranges: OnceLock::new(),
            });
        }
        if loaded.is_empty() {
            return false;
        }
        self.faces.extend(loaded);
        true
    }

    fn save_font_index_cache(&self, sig: &str) {
        let Some(cache_path) = font_index_cache_path() else {
            return;
        };
        if let Some(parent) = cache_path.parent()
            && fs::create_dir_all(parent).is_err()
        {
            return;
        }
        let mut out = String::from(sig);
        out.push('\n');
        for face in &self.faces {
            let Some(path) = &face.path else { continue };
            let Some(path_s) = path.to_str() else { continue };
            if path_s.contains('\t') || path_s.contains('\n') {
                continue;
            }
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\n",
                face.face_index,
                face.weight,
                u8::from(face.italic),
                path_s,
                face.names_lower.join("|")
            ));
        }
        let _ = fs::write(&cache_path, out);
    }

    fn scan_dir_recursive(&mut self, dir: &Path, visited: &mut HashSet<PathBuf>) {
        let Ok(canon) = fs::canonicalize(dir) else {
            return;
        };
        if !visited.insert(canon.clone()) {
            return;
        }
        let Ok(entries) = fs::read_dir(&canon) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                self.scan_dir_recursive(&path, visited);
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !matches!(
                ext.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc"
            ) {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let Ok(file_ref) = FileRef::new(&bytes) else {
                continue;
            };
            let count = match &file_ref {
                FileRef::Font(_) => 1,
                FileRef::Collection(c) => c.len(),
            };
            for idx in 0..count {
                let font_res = match &file_ref {
                    FileRef::Font(f) => Ok(f.clone()),
                    FileRef::Collection(c) => c.get(idx),
                };
                if let Ok(font) = font_res {
                    let (names_lower, weight, italic) = extract_face_metadata(&font);
                    if names_lower.is_empty() {
                        continue;
                    }
                    let id = FontId(self.faces.len() as u32);
                    self.faces.push(FontFace {
                        id,
                        path: Some(path.clone()),
                        face_index: idx,
                        names_lower,
                        weight,
                        italic,
                        cmap_ranges: OnceLock::new(),
                    });
                }
            }
        }
    }
}

fn match_embedded(
    target_lower: &str,
    weight: u16,
    italic: bool,
    embedded: &[EmbeddedFont],
) -> Option<(usize, u16, bool)> {
    let mut best: Option<(usize, u16, bool, u32)> = None;
    for (idx, ef) in embedded.iter().enumerate() {
        let Ok(font) = read_fonts::FontRef::from_index(&ef.data, 0) else {
            continue;
        };
        let (mut names, fw, fit) = extract_face_metadata(&font);
        let hint = ef.name.trim().to_ascii_lowercase();
        if !hint.is_empty() && !names.contains(&hint) {
            names.push(hint);
        }
        if !names.iter().any(|n| n == target_lower) {
            continue;
        }
        let score = (fw as i32 - weight as i32).unsigned_abs() + if fit != italic { 100 } else { 0 };
        if best.is_none_or(|(_, _, _, s)| score < s) {
            best = Some((idx, fw, fit, score));
        }
    }
    best.map(|(i, w, it, _)| (i, w, it))
}

fn build_cmap_ranges(bytes: &[u8], face_index: u32) -> Vec<(u32, u32)> {
    let Ok(font) = skrifa::FontRef::from_index(bytes, face_index) else {
        return Vec::new();
    };
    let mut cps: Vec<u32> = font
        .charmap()
        .mappings()
        .filter_map(|(cp, gid)| (gid.to_u32() != 0).then_some(cp))
        .collect();
    if cps.is_empty() {
        return Vec::new();
    }
    cps.sort_unstable();
    cps.dedup();
    let mut ranges = Vec::new();
    let mut start = cps[0];
    let mut end = cps[0];
    for cp in cps.into_iter().skip(1) {
        if cp == end + 1 {
            end = cp;
        } else {
            ranges.push((start, end));
            start = cp;
            end = cp;
        }
    }
    ranges.push((start, end));
    ranges
}

fn ranges_contain(ranges: &[(u32, u32)], cp: u32) -> bool {
    ranges
        .binary_search_by(|&(s, e)| {
            if cp < s {
                std::cmp::Ordering::Greater
            } else if cp > e {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

fn font_index_cache_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("subass-rs/font_index_v1.tsv"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return Some(PathBuf::from(home).join(".cache/subass-rs/font_index_v1.tsv"));
    }
    None
}

fn compute_dir_signature(dirs: &[PathBuf]) -> String {
    let mut entries = Vec::new();
    for dir in dirs {
        let Ok(canon) = fs::canonicalize(dir) else {
            continue;
        };
        let mtime = fs::metadata(&canon)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| format!("{}:{}", d.as_secs(), d.subsec_nanos()))
            .unwrap_or_else(|| "0:0".to_string());
        entries.push(format!("{}={}", canon.display(), mtime));
    }
    entries.sort();
    entries.dedup();
    format!("v1|{}", entries.join(";"))
}

fn system_font_dirs_for(
    os: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Vec<PathBuf> {
    match os {
        "linux" => {
            let mut dirs = vec![
                PathBuf::from("/usr/share/fonts"),
                PathBuf::from("/usr/local/share/fonts"),
            ];
            if let Some(xdg) = env("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
                dirs.push(PathBuf::from(xdg).join("fonts"));
            } else if let Some(home) = env("HOME").filter(|v| !v.is_empty()) {
                dirs.push(PathBuf::from(&home).join(".local/share/fonts"));
                dirs.push(PathBuf::from(home).join(".fonts"));
            }
            dirs
        }
        "macos" => {
            let mut dirs = vec![
                PathBuf::from("/System/Library/Fonts"),
                PathBuf::from("/Library/Fonts"),
            ];
            if let Some(home) = env("HOME").filter(|v| !v.is_empty()) {
                dirs.push(PathBuf::from(home).join("Library/Fonts"));
            }
            dirs
        }
        "windows" => {
            let windir = env("WINDIR")
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "C:\\Windows".to_string());
            vec![PathBuf::from(windir).join("Fonts")]
        }
        _ => Vec::new(),
    }
}

fn default_system_font_dirs() -> Vec<PathBuf> {
    let os = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "other"
    };
    system_font_dirs_for(os, &|name| std::env::var(name).ok())
}

fn alias_candidates(lower_name: &str) -> &'static [&'static str] {
    match lower_name {
        "sans-serif" | "arial" | "arial narrow" | "helvetica" | "helvetica neue" | "tahoma"
        | "verdana" | "calibri" | "candara" | "segoe ui" | "sf pro text" | "sf pro display"
        | "lucida grande" | "trebuchet ms" | "geneva" | "noto sans" => {
            &["liberation sans", "dejavu sans", "noto sans"]
        }
        "serif" | "times" | "times new roman" | "georgia" | "cambria" | "garamond"
        | "palatino" | "palatino linotype" | "book antiqua" | "noto serif" => {
            &["liberation serif", "dejavu serif", "noto serif"]
        }
        "monospace" | "courier" | "courier new" | "consolas" | "menlo" | "monaco"
        | "lucida console" | "dejavu sans mono" | "liberation mono" => {
            &["liberation mono", "dejavu sans mono", "courier new"]
        }
        "ms gothic" | "ms pgothic" | "ms mincho" | "ms pmincho" | "meiryo" | "yu gothic"
        | "yu mincho" | "noto sans cjk jp" | "noto serif cjk jp" | "source han sans"
        | "source han sans jp" | "hiragino kaku gothic pro" | "hiragino sans" | "simsun"
        | "simhei" | "microsoft yahei" | "pingfang sc" | "malgun gothic" | "gulim" | "batang"
        | "mingliu" => &["ipagothic", "ipa gothic", "noto sans cjk jp", "wqy-zenhei"],
        _ => &[],
    }
}

fn extract_face_metadata(font: &read_fonts::FontRef<'_>) -> (Vec<String>, u16, bool) {
    let mut names = Vec::new();
    if let Ok(name_table) = font.name() {
        for name_id in [
            NameId::TYPOGRAPHIC_FAMILY_NAME,
            NameId::FAMILY_NAME,
            NameId::FULL_NAME,
            NameId::POSTSCRIPT_NAME,
        ] {
            for rec in name_table.name_record() {
                if rec.name_id() != name_id {
                    continue;
                }
                let ok_platform = (rec.platform_id() == 3 && matches!(rec.encoding_id(), 1 | 10))
                    || (rec.platform_id() == 1 && rec.encoding_id() == 0);
                if !ok_platform {
                    continue;
                }
                if let Ok(s) = rec.string(name_table.string_data()) {
                    let val = s.to_string().trim().to_ascii_lowercase();
                    if !val.is_empty() && !names.contains(&val) {
                        names.push(val);
                    }
                }
            }
        }
    }
    let mut weight = 400u16;
    let mut italic = false;
    if let Ok(os2) = font.os2() {
        weight = os2.us_weight_class();
        let sel = os2.fs_selection();
        italic = (sel.bits() & 0x0001) != 0;
    } else if let Ok(head) = font.head() {
        italic = (head.mac_style().bits() & 0x0002) != 0;
    }
    (names, weight, italic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_font_dirs_match_platform_layouts() {
        let linux_xdg = system_font_dirs_for("linux", &|k| match k {
            "XDG_DATA_HOME" => Some("/tmp/xdg-data".to_string()),
            "HOME" => Some("/home/tester".to_string()),
            _ => None,
        });
        assert_eq!(
            linux_xdg,
            vec![
                PathBuf::from("/usr/share/fonts"),
                PathBuf::from("/usr/local/share/fonts"),
                PathBuf::from("/tmp/xdg-data/fonts"),
            ]
        );

        let linux_home = system_font_dirs_for("linux", &|k| match k {
            "XDG_DATA_HOME" => Some(String::new()),
            "HOME" => Some("/home/tester".to_string()),
            _ => None,
        });
        assert_eq!(
            linux_home,
            vec![
                PathBuf::from("/usr/share/fonts"),
                PathBuf::from("/usr/local/share/fonts"),
                PathBuf::from("/home/tester/.local/share/fonts"),
                PathBuf::from("/home/tester/.fonts"),
            ]
        );

        let macos = system_font_dirs_for("macos", &|k| match k {
            "HOME" => Some("/Users/tester".to_string()),
            _ => None,
        });
        assert_eq!(
            macos,
            vec![
                PathBuf::from("/System/Library/Fonts"),
                PathBuf::from("/Library/Fonts"),
                PathBuf::from("/Users/tester/Library/Fonts"),
            ]
        );

        let windows = system_font_dirs_for("windows", &|k| match k {
            "WINDIR" => Some(r"D:\WinNT".to_string()),
            _ => None,
        });
        assert_eq!(windows.len(), 1);
        assert_eq!(
            windows[0].to_string_lossy().replace('\\', "/"),
            "D:/WinNT/Fonts"
        );

        let windows_default = system_font_dirs_for("windows", &|_| None);
        assert_eq!(windows_default.len(), 1);
        assert!(
            windows_default[0]
                .to_string_lossy()
                .replace('\\', "/")
                .ends_with("Windows/Fonts")
        );

        assert!(system_font_dirs_for("plan9", &|_| None).is_empty());
    }

    #[test]
    fn aliases_default_family_and_memory_font_counting() {
        let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/fonts");
        let mut lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![fonts.clone()],
            ..Default::default()
        });
        let dejavu_id = lib.find_match("DejaVu Sans", 400, false).unwrap().id;
        let (id, _, _) = lib
            .resolve_with_embedded_fallback("No Such Family", 400, false, &[], Some("DejaVu Sans"))
            .unwrap();
        assert_eq!(id, dejavu_id);
        let (alias_id, _, _) = lib
            .resolve_with_embedded_fallback("Segoe UI", 400, false, &[], None)
            .unwrap();
        let liber_id = lib.find_match("Liberation Sans", 400, false).unwrap().id;
        assert_eq!(alias_id, liber_id);
        let (cjk_id, _, _) = lib
            .resolve_with_embedded_fallback("MS Gothic", 400, false, &[], None)
            .unwrap();
        let ipa_id = lib.find_match("IPAGothic", 400, false).unwrap().id;
        assert_eq!(cjk_id, ipa_id);
        assert_eq!(lib.memory_font_count(), 0);
        let bytes = fs::read(fonts.join("LiberationSans-Regular.ttf")).unwrap();
        assert!(lib.add_memory_font("TestFont", bytes));
        assert_eq!(lib.memory_font_count(), 1);
        lib.clear_memory_fonts();
        assert_eq!(lib.memory_font_count(), 0);
    }

    #[test]
    fn scan_is_case_insensitive_for_extensions_and_names() {
        let src_font = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/fonts/LiberationSans-Regular.ttf");
        let bytes = fs::read(&src_font).expect("fixture Liberation Sans missing");
        let unique = format!(
            "subass-font-case-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp font dir");
        let font_path = dir.join("LiBeRaTiOn.TTF");
        fs::write(&font_path, &bytes).expect("write uppercase extension font");

        let lib = Library::new(LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: vec![dir.clone()],
            ..Default::default()
        });
        let face = lib
            .resolve("LIBERATION SANS", 400, false)
            .expect("mixed-case extension font should be indexed");
        assert_eq!(face.path.as_deref(), Some(font_path.as_path()));
        let _ = fs::remove_dir_all(&dir);
    }
}
