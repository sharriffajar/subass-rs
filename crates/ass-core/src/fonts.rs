//! Pure-Rust font scanner, lazy loader, and family resolver (zero `libfontconfig`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use read_fonts::types::NameId;
use read_fonts::{FileRef, TableProvider};

use crate::LibraryConfig;

/// Stable handle to an indexed font face.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontId(pub u32);

#[derive(Debug, Clone)]
pub struct FontFace {
    pub id: FontId,
    pub path: Option<PathBuf>,
    pub face_index: u32,
    pub names_lower: Vec<String>,
    pub weight: u16,
    pub italic: bool,
}

/// Shared pure-Rust font library (no `libfontconfig`, no `unsafe`).
pub struct Library {
    pub cfg: LibraryConfig,
    pub font_generation: u64,
    faces: Vec<FontFace>,
    os_bytes: RwLock<HashMap<FontId, Arc<[u8]>>>,
    mem_bytes: HashMap<FontId, Arc<[u8]>>,
    mem_total_bytes: usize,
}

impl Library {
    pub fn new(cfg: LibraryConfig) -> Self {
        let mut lib = Self {
            cfg,
            font_generation: 1,
            faces: Vec::new(),
            os_bytes: RwLock::new(HashMap::new()),
            mem_bytes: HashMap::new(),
            mem_total_bytes: 0,
        };
        let mut dirs = lib.cfg.extra_font_dirs.clone();
        if lib.cfg.scan_system_fonts {
            dirs.extend(default_linux_font_dirs());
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
            scan.extend(default_linux_font_dirs());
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

    pub fn resolve(&self, family: &str, weight: u16, italic: bool) -> Option<&FontFace> {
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
                let italic_penalty = if face.italic != italic { 500 } else { 0 };
                let score = weight_diff + italic_penalty + mem_penalty;
                if best.is_none_or(|(_, s)| score < s) {
                    best = Some((face, score));
                }
            }
            if let Some((face, _)) = best {
                return Some(face);
            }
        }
        self.faces.first()
    }

    pub fn font_bytes(&self, id: FontId) -> Option<(Arc<[u8]>, u32)> {
        let face = self.faces.iter().find(|f| f.id == id)?;
        if let Some(mem) = self.mem_bytes.get(&id) {
            return Some((Arc::clone(mem), face.face_index));
        }
        if let Ok(guard) = self.os_bytes.read()
            && let Some(cached) = guard.get(&id)
        {
            return Some((Arc::clone(cached), face.face_index));
        }
        let path = face.path.as_ref()?;
        let data = fs::read(path).ok()?;
        let arc: Arc<[u8]> = Arc::from(data);
        if let Ok(mut guard) = self.os_bytes.write() {
            guard.insert(id, Arc::clone(&arc));
        }
        Some((arc, face.face_index))
    }

    fn scan_dirs(&mut self, dirs: &[PathBuf]) {
        let mut visited_dirs = HashSet::new();
        for dir in dirs {
            self.scan_dir_recursive(dir, &mut visited_dirs);
        }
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
                    });
                }
            }
        }
    }
}

fn default_linux_font_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(xdg).join("fonts"));
    } else if let Ok(home) = std::env::var("HOME") {
        dirs.push(PathBuf::from(&home).join(".local/share/fonts"));
        dirs.push(PathBuf::from(home).join(".fonts"));
    }
    dirs
}

fn alias_candidates(lower_name: &str) -> &'static [&'static str] {
    match lower_name {
        "sans-serif" | "arial" | "helvetica" => {
            &["liberation sans", "dejavu sans", "noto sans"]
        }
        "serif" | "times new roman" => &["liberation serif", "dejavu serif", "noto serif"],
        "monospace" | "courier new" => &["liberation mono", "dejavu sans mono"],
        "ms gothic" | "meiryo" | "yu gothic" => &["noto sans cjk jp", "wqy-zenhei"],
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
