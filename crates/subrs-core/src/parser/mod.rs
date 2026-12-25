//! Forgiving owned-data ASS parser (Script Info, V4+ Styles, Events, Fonts, chunks, override tags).

pub mod chunk;
pub mod tags;
pub mod uudecode;

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

pub use chunk::{parse_chunk, parse_data};
pub use tags::{parse_text_runs, ClipShape, KaraokeKind, OverrideTag, TextSegment};
pub use uudecode::{decode_ass_font, encode_ass_font, MAX_FONT_BYTES, MAX_TRACK_FONT_BYTES};

/// Maximum length of a single input line (1 MiB).
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
/// Maximum events retained in a track.
pub const MAX_TRACK_EVENTS: usize = 100_000;
/// FIFO ring size for streaming `ReadOrder` deduplication.
pub const READ_ORDER_RING_CAP: usize = 65_536;
/// Exclusive upper bound for valid `ReadOrder` values.
pub const READ_ORDER_MAX: i64 = 1_000_000_000;

/// Color matrix metadata parsed from `[Script Info]` `YCbCr Matrix`.
///
/// Mirrors libass `ASS_YCbCrMatrix` values; the renderer itself emits RGB
/// `ASS_Image` colors, and callers inspect this metadata to blend correctly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum YCbCrMatrix {
    /// Header missing (`YCBCR_DEFAULT = 0`).
    #[default]
    Default,
    /// Header present but unrecognized (`YCBCR_UNKNOWN = 1`).
    Unknown,
    /// Explicit `None` (`YCBCR_NONE = 2`).
    None,
    Tv601,
    Pc601,
    Tv709,
    Pc709,
    Smpte240mTv,
    Smpte240mPc,
    FccTv,
    FccPc,
}

impl YCbCrMatrix {
    pub fn parse(val: &str) -> Self {
        let lower = val.trim().to_ascii_lowercase();
        match lower.as_str() {
            "" => Self::Default,
            "none" => Self::None,
            "tv.601" => Self::Tv601,
            "pc.601" => Self::Pc601,
            "tv.709" => Self::Tv709,
            "pc.709" => Self::Pc709,
            "tv.240m" => Self::Smpte240mTv,
            "pc.240m" => Self::Smpte240mPc,
            "tv.fcc" => Self::FccTv,
            "pc.fcc" => Self::FccPc,
            _ => Self::Unknown,
        }
    }

    /// Numeric value matching libass `ASS_YCbCrMatrix` ABI.
    pub const fn as_abi(self) -> i32 {
        match self {
            Self::Default => 0,
            Self::Unknown => 1,
            Self::None => 2,
            Self::Tv601 => 3,
            Self::Pc601 => 4,
            Self::Tv709 => 5,
            Self::Pc709 => 6,
            Self::Smpte240mTv => 7,
            Self::Smpte240mPc => 8,
            Self::FccTv => 9,
            Self::FccPc => 10,
        }
    }

    /// Parse a libass ABI `ASS_YCbCrMatrix` value.
    pub const fn from_abi(val: i32) -> Self {
        match val {
            0 => Self::Default,
            2 => Self::None,
            3 => Self::Tv601,
            4 => Self::Pc601,
            5 => Self::Tv709,
            6 => Self::Pc709,
            7 => Self::Smpte240mTv,
            8 => Self::Smpte240mPc,
            9 => Self::FccTv,
            10 => Self::FccPc,
            _ => Self::Unknown,
        }
    }
}

/// Parsed `[Script Info]` header fields.
#[derive(Debug, Clone)]
pub struct ScriptInfo {
    pub play_res_x: i32,
    pub play_res_y: i32,
    pub layout_res_x: i32,
    pub layout_res_y: i32,
    pub wrap_style: i32,
    pub scaled_border_and_shadow: bool,
    pub collisions_reverse: bool,
    pub kerning: bool,
    pub ycbcr_matrix: YCbCrMatrix,
}

impl Default for ScriptInfo {
    fn default() -> Self {
        Self {
            play_res_x: 0,
            play_res_y: 0,
            layout_res_x: 0,
            layout_res_y: 0,
            wrap_style: 0,
            scaled_border_and_shadow: true,
            collisions_reverse: false,
            kerning: false,
            ycbcr_matrix: YCbCrMatrix::Default,
        }
    }
}

/// `[V4+ Styles]` definition. Colors are stored as ASS `0xAABBGGRR` (`0x00` opaque, `0xFF` transparent).
#[derive(Debug, Clone)]
pub struct StyleData {
    pub name: String,
    pub font_name: String,
    pub font_size: f64,
    pub primary_colour: u32,
    pub secondary_colour: u32,
    pub outline_colour: u32,
    pub back_colour: u32,
    pub bold: i32,
    pub italic: bool,
    pub underline: bool,
    pub strike_out: bool,
    pub scale_x: f64,
    pub scale_y: f64,
    pub spacing: f64,
    pub angle: f64,
    pub border_style: i32,
    pub outline: f64,
    pub shadow: f64,
    pub alignment: i32,
    pub margin_l: i32,
    pub margin_r: i32,
    pub margin_v: i32,
    pub encoding: i32,
    pub blur: f64,
    pub justify: i32,
    pub treat_fontname_as_pattern: bool,
}

impl Default for StyleData {
    fn default() -> Self {
        Self {
            name: "Default".to_string(),
            font_name: "Arial".to_string(),
            font_size: 20.0,
            primary_colour: 0x00FF_FFFF,
            secondary_colour: 0x0000_00FF,
            outline_colour: 0x0000_0000,
            back_colour: 0x8000_0000,
            bold: 0,
            italic: false,
            underline: false,
            strike_out: false,
            scale_x: 100.0,
            scale_y: 100.0,
            spacing: 0.0,
            angle: 0.0,
            border_style: 1,
            outline: 2.0,
            shadow: 2.0,
            alignment: 2,
            margin_l: 10,
            margin_r: 10,
            margin_v: 10,
            encoding: 1,
            blur: 0.0,
            justify: 0,
            treat_fontname_as_pattern: false,
        }
    }
}

/// Owned `[Events]` record.
#[derive(Debug, Clone)]
pub struct EventData {
    pub read_order: i64,
    pub layer: i32,
    pub start_ms: i64,
    pub duration_ms: i64,
    pub style_idx: usize,
    pub name: String,
    pub margin_l: i32,
    pub margin_r: i32,
    pub margin_v: i32,
    pub effect: String,
    pub text: String,
}

/// Embedded font payload from `[Fonts]`.
#[derive(Debug, Clone)]
pub struct EmbeddedFont {
    pub name: String,
    pub data: Arc<[u8]>,
}

/// Rust-only streaming metadata stored behind `ASS_Track.parser_priv`.
#[derive(Debug, Default)]
pub struct TrackPriv {
    pub check_readorder: bool,
    pub seen_order_ring: VecDeque<i64>,
    pub seen_order_set: HashSet<i64>,
    pub fonts: Vec<EmbeddedFont>,
    pub total_font_bytes: usize,
    pub feature_flags: u32,
}

/// `ASS_Feature` enum values from `ass.h`.
pub const ASS_FEATURE_INCOMPATIBLE_EXTENSIONS: i32 = 0;
pub const ASS_FEATURE_BIDI_BRACKETS: i32 = 1;
pub const ASS_FEATURE_WHOLE_TEXT_LAYOUT: i32 = 2;
pub const ASS_FEATURE_WRAP_UNICODE: i32 = 3;

/// Bitmask helper matching libass `FEATURE_MASK`.
pub const fn feature_mask(feature: i32) -> Option<u32> {
    if feature < 0 || feature >= 32 {
        None
    } else {
        Some(1u32 << (feature as u32))
    }
}

impl TrackPriv {
    pub fn new() -> Self {
        Self {
            check_readorder: true,
            ..Self::default()
        }
    }

    /// Toggle an `ASS_Feature`, mirroring `ass_track_set_feature`; returns false for unknown features.
    pub fn set_feature(&mut self, feature: i32, enable: bool) -> bool {
        let Some(mask) = feature_mask(feature) else {
            return false;
        };
        let supported = feature_mask(ASS_FEATURE_BIDI_BRACKETS).unwrap_or(0)
            | feature_mask(ASS_FEATURE_WHOLE_TEXT_LAYOUT).unwrap_or(0)
            | feature_mask(ASS_FEATURE_WRAP_UNICODE).unwrap_or(0);
        let requested = if feature == ASS_FEATURE_INCOMPATIBLE_EXTENSIONS {
            supported
        } else if mask & supported != 0 {
            mask
        } else {
            return false;
        };
        if enable {
            self.feature_flags |= requested;
        } else {
            self.feature_flags &= !requested;
        }
        true
    }

    pub fn record_read_order(&mut self, read_order: i64) -> bool {
        if !(0..READ_ORDER_MAX).contains(&read_order) {
            return false;
        }
        if !self.check_readorder {
            return true;
        }
        if self.seen_order_set.contains(&read_order) {
            return false;
        }
        if self.seen_order_ring.len() >= READ_ORDER_RING_CAP
            && let Some(evicted) = self.seen_order_ring.pop_front()
        {
            self.seen_order_set.remove(&evicted);
        }
        self.seen_order_ring.push_back(read_order);
        self.seen_order_set.insert(read_order);
        true
    }
}

/// Complete parsed track snapshot used by `subrs-core::Renderer`.
#[derive(Debug, Clone, Default)]
pub struct ParsedTrack {
    pub info: ScriptInfo,
    pub styles: Vec<StyleData>,
    pub events: Vec<EventData>,
    pub fonts: Vec<EmbeddedFont>,
    pub features: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    None,
    ScriptInfo,
    V4PlusStyles,
    V4Styles,
    Events,
    Fonts,
}

fn decode_script_text(input: &[u8]) -> std::borrow::Cow<'_, str> {
    if let Some(rest) = input.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest);
    }
    if let Some(rest) = input.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return std::borrow::Cow::Owned(String::from_utf16_lossy(&units));
    }
    if let Some(rest) = input.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return std::borrow::Cow::Owned(String::from_utf16_lossy(&units));
    }
    let body = input.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(input);
    if let Ok(s) = std::str::from_utf8(body) {
        return std::borrow::Cow::Borrowed(s);
    }
    if let Some(detected) = auto_detect_legacy_encoding(body) {
        return std::borrow::Cow::Owned(detected);
    }
    String::from_utf8_lossy(body)
}

/// Score a decoded candidate string for legacy non-UTF-8 auto-detection.
///
/// Prefers clean decodes without replacement characters or unexpected C0 controls,
/// and rewards script-specific characters (Kana, Hangul, CJK ideographs, Latin-1).
fn score_decoded_candidate(enc: &'static encoding_rs::Encoding, text: &str) -> i64 {
    let mut score = 0i64;
    let mut has_non_ascii = false;
    for ch in text.chars() {
        let cp = ch as u32;
        if cp < 0x20 && ch != '\t' && ch != '\n' && ch != '\r' {
            return i64::MIN;
        }
        if ch == '\u{FFFD}' {
            return i64::MIN;
        }
        if cp < 0x80 {
            continue;
        }
        has_non_ascii = true;
        if enc == encoding_rs::SHIFT_JIS {
            if matches!(cp, 0x3040..=0x30FF) {
                score += 6;
            } else if matches!(cp, 0x4E00..=0x9FFF | 0x3000..=0x303F) {
                score += 2;
            } else if matches!(cp, 0xFF61..=0xFF9F) {
                // Random GBK/Big5 lead/trail bytes frequently alias halfwidth katakana.
                score -= 2;
            } else {
                score -= 1;
            }
        } else if enc == encoding_rs::EUC_KR {
            if matches!(cp, 0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F) {
                score += 6;
            } else if matches!(cp, 0x4E00..=0x9FFF | 0x3000..=0x303F) {
                score += 1;
            } else {
                score -= 1;
            }
        } else if enc == encoding_rs::GBK || enc == encoding_rs::BIG5 {
            if matches!(cp, 0x4E00..=0x9FFF) {
                score += if enc == encoding_rs::GBK { 3 } else { 2 };
            } else if matches!(cp, 0x3000..=0x303F | 0xFF00..=0xFFEF) {
                score += 2;
            } else {
                score -= 1;
            }
        } else if enc == encoding_rs::WINDOWS_1252 {
            if matches!(cp, 0x00A0..=0x00FF | 0x2010..=0x2026 | 0x20AC) {
                score += 1;
            } else {
                score -= 2;
            }
        }
    }
    if has_non_ascii { score } else { i64::MIN }
}

fn auto_detect_legacy_encoding(input: &[u8]) -> Option<String> {
    const CANDIDATES: [&encoding_rs::Encoding; 5] = [
        encoding_rs::SHIFT_JIS,
        encoding_rs::EUC_KR,
        encoding_rs::GBK,
        encoding_rs::BIG5,
        encoding_rs::WINDOWS_1252,
    ];
    let mut best: Option<(i64, String)> = None;
    for enc in CANDIDATES {
        let (decoded, had_errors) = enc.decode_without_bom_handling(input);
        if had_errors {
            continue;
        }
        let s = decoded.as_ref();
        let score = score_decoded_candidate(enc, s);
        if score == i64::MIN {
            continue;
        }
        if best.as_ref().is_none_or(|(best_score, _)| score > *best_score) {
            best = Some((score, decoded.into_owned()));
        }
    }
    best.map(|(_, s)| s)
}

fn legacy_encoding_for_label(label: &str) -> Option<&'static encoding_rs::Encoding> {
    let norm = label.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    match norm.as_str() {
        "utf-8" | "utf8" => return Some(encoding_rs::UTF_8),
        "utf-16le" | "utf16le" | "ucs-2le" => return Some(encoding_rs::UTF_16LE),
        "utf-16be" | "utf16be" | "ucs-2be" => return Some(encoding_rs::UTF_16BE),
        "shift-jis" | "sjis" | "ms-kanji" | "cp932" | "ms932" | "windows-31j" | "csshiftjis" => {
            return Some(encoding_rs::SHIFT_JIS);
        }
        "gbk" | "gb2312" | "cp936" | "ms936" | "gb18030" => return Some(encoding_rs::GBK),
        "big5" | "big5-hkscs" | "cp950" => return Some(encoding_rs::BIG5),
        "euc-kr" | "euckr" | "cp949" | "ks-c-5601-1987" | "ksc5601" => {
            return Some(encoding_rs::EUC_KR);
        }
        "windows-1252" | "cp1252" | "latin1" | "iso-8859-1" | "iso8859-1" => {
            return Some(encoding_rs::WINDOWS_1252);
        }
        "windows-1250" | "cp1250" | "iso-8859-2" => return Some(encoding_rs::WINDOWS_1250),
        "windows-1251" | "cp1251" | "iso-8859-5" => return Some(encoding_rs::WINDOWS_1251),
        "windows-1253" | "cp1253" | "iso-8859-7" => return Some(encoding_rs::WINDOWS_1253),
        "windows-1254" | "cp1254" | "iso-8859-9" => return Some(encoding_rs::WINDOWS_1254),
        "windows-1255" | "cp1255" | "iso-8859-8" => return Some(encoding_rs::WINDOWS_1255),
        "windows-1256" | "cp1256" | "iso-8859-6" => return Some(encoding_rs::WINDOWS_1256),
        "windows-1257" | "cp1257" | "iso-8859-13" => return Some(encoding_rs::WINDOWS_1257),
        "windows-1258" | "cp1258" => return Some(encoding_rs::WINDOWS_1258),
        _ => {}
    }
    encoding_rs::Encoding::for_label(label.trim().as_bytes())
}

/// Decode script bytes using an explicit iconv-style codepage label.
///
/// Returns `None` for unknown labels or undecodable input, matching libass iconv failure.
pub fn decode_script_text_with_codepage(input: &[u8], codepage: Option<&str>) -> Option<String> {
    let Some(label) = codepage.filter(|s| !s.trim().is_empty()) else {
        return Some(decode_script_text(input).into_owned());
    };
    let enc = legacy_encoding_for_label(label)?;
    let (decoded, had_errors) = enc.decode_without_bom_handling(input);
    if had_errors {
        return None;
    }
    let text = decoded.into_owned();
    Some(text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_string())
}

/// True when an event has hard override tags that selective style overrides must not touch.
///
/// Mirrors libass `ass_event_has_hard_overrides` (`\pos`, `\move`, `\clip`, `\iclip`, `\org`,
/// `\pbo`, any `\p...` tag inside `{...}`).
pub fn event_has_hard_overrides(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
        } else if bytes[i] == b'{' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'}' {
                if bytes[i] == b'\\' {
                    let rest = &bytes[i + 1..];
                    if rest.starts_with(b"pos")
                        || rest.starts_with(b"move")
                        || rest.starts_with(b"clip")
                        || rest.starts_with(b"iclip")
                        || rest.starts_with(b"org")
                        || rest.starts_with(b"pbo")
                        || rest.starts_with(b"p")
                    {
                        return true;
                    }
                }
                i += 1;
            }
            i = i.saturating_add(1);
        } else {
            i += 1;
        }
    }
    false
}

/// True when libass would mark the event as explicit (hard overrides or scroll/banner effect).
pub fn event_is_explicit(effect: &str, text: &str) -> bool {
    effect.starts_with("Banner;")
        || effect.starts_with("Scroll up;")
        || effect.starts_with("Scroll down;")
        || event_has_hard_overrides(text)
}

/// Parse a full ASS/SSA script (UTF-8, UTF-16LE/BE BOM, lossy fallback).
pub fn parse_script(input: &[u8]) -> ParsedTrack {
    let text = decode_script_text(input);
    parse_script_text(&text)
}

/// Parse a full ASS/SSA script with an explicit iconv-style codepage.
pub fn parse_script_with_codepage(input: &[u8], codepage: Option<&str>) -> Option<ParsedTrack> {
    let text = decode_script_text_with_codepage(input, codepage)?;
    Some(parse_script_text(&text))
}

/// Parse only style definitions from a script fragment (`ass_read_styles`).
pub fn parse_styles_with_codepage(
    input: &[u8],
    codepage: Option<&str>,
) -> Option<Vec<StyleData>> {
    let text = decode_script_text_with_codepage(input, codepage)?;
    let mut section = Section::V4PlusStyles;
    let mut style_format: Vec<String> = Vec::new();
    let mut styles = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.len() > MAX_LINE_BYTES {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let hdr = trimmed[1..trimmed.len() - 1].trim().to_ascii_lowercase();
            section = match hdr.as_str() {
                "v4+ styles" => Section::V4PlusStyles,
                "v4 styles" => Section::V4Styles,
                _ => Section::None,
            };
            style_format.clear();
            continue;
        }
        match section {
            Section::V4PlusStyles => {
                if let Some(rest) = strip_prefix_ci(trimmed, "format:") {
                    style_format = rest
                        .split(',')
                        .map(|s| s.trim().to_ascii_lowercase())
                        .collect();
                } else if let Some(rest) = strip_prefix_ci(trimmed, "style:") {
                    styles.push(parse_style_line(rest, &style_format, false));
                }
            }
            Section::V4Styles => {
                if let Some(rest) = strip_prefix_ci(trimmed, "format:") {
                    style_format = rest
                        .split(',')
                        .map(|s| s.trim().to_ascii_lowercase())
                        .collect();
                } else if let Some(rest) = strip_prefix_ci(trimmed, "style:") {
                    styles.push(parse_style_line(rest, &style_format, true));
                }
            }
            _ => {}
        }
    }
    Some(styles)
}

fn parse_script_text(text: &str) -> ParsedTrack {
    let mut track = ParsedTrack::default();
    let mut section = Section::None;
    let mut style_format: Vec<String> = Vec::new();
    let mut event_format: Vec<String> = Vec::new();
    let mut next_read_order = 0i64;
    let mut cur_font_name: Option<String> = None;
    let mut cur_font_lines: Vec<&str> = Vec::new();
    let mut total_font_bytes = 0usize;

    let flush_font = |name_opt: &mut Option<String>,
                      lines: &mut Vec<&str>,
                      fonts: &mut Vec<EmbeddedFont>,
                      total: &mut usize| {
        if let Some(name) = name_opt.take()
            && !lines.is_empty()
            && let Some(decoded) = decode_ass_font(lines)
        {
            if total.saturating_add(decoded.len()) <= MAX_TRACK_FONT_BYTES {
                *total += decoded.len();
                fonts.push(EmbeddedFont {
                    name,
                    data: Arc::from(decoded),
                });
            } else {
                tracing::warn!(name, "track embedded font limit (256 MiB) exceeded");
            }
        }
        lines.clear();
    };

    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.len() > MAX_LINE_BYTES {
            tracing::warn!(len = line.len(), "skipping ASS line exceeding 1 MiB");
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || (section != Section::Fonts && trimmed.starts_with(';')) {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let hdr = trimmed[1..trimmed.len() - 1].trim().to_ascii_lowercase();
            let known = matches!(
                hdr.as_str(),
                "script info"
                    | "v4+ styles"
                    | "v4 styles"
                    | "events"
                    | "fonts"
                    | "graphics"
                    | "aegisub project garbage"
            );
            if section != Section::Fonts || known {
                flush_font(
                    &mut cur_font_name,
                    &mut cur_font_lines,
                    &mut track.fonts,
                    &mut total_font_bytes,
                );
                section = match hdr.as_str() {
                    "script info" => Section::ScriptInfo,
                    "v4+ styles" => Section::V4PlusStyles,
                    "v4 styles" => Section::V4Styles,
                    "events" => Section::Events,
                    "fonts" => Section::Fonts,
                    _ => Section::None,
                };
                continue;
            }
        }

        match section {
            Section::ScriptInfo => parse_script_info_line(trimmed, &mut track.info),
            Section::V4PlusStyles => {
                if let Some(rest) = strip_prefix_ci(trimmed, "format:") {
                    style_format = rest.split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
                } else if let Some(rest) = strip_prefix_ci(trimmed, "style:") {
                    track.styles.push(parse_style_line(rest, &style_format, false));
                }
            }
            Section::V4Styles => {
                if let Some(rest) = strip_prefix_ci(trimmed, "format:") {
                    style_format = rest.split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
                } else if let Some(rest) = strip_prefix_ci(trimmed, "style:") {
                    track.styles.push(parse_style_line(rest, &style_format, true));
                }
            }
            Section::Events => {
                if let Some(rest) = strip_prefix_ci(trimmed, "format:") {
                    event_format = rest.split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
                } else if let Some(rest) = strip_prefix_ci(trimmed, "dialogue:") {
                    if track.events.len() >= MAX_TRACK_EVENTS {
                        tracing::warn!("event limit reached; skipping remaining events");
                        continue;
                    }
                    if let Some(ev) =
                        parse_dialogue_line(rest, &event_format, &track.styles, next_read_order)
                    {
                        next_read_order += 1;
                        track.events.push(ev);
                    }
                }
            }
            Section::Fonts => {
                if let Some(rest) = strip_prefix_ci(trimmed, "fontname:") {
                    flush_font(
                        &mut cur_font_name,
                        &mut cur_font_lines,
                        &mut track.fonts,
                        &mut total_font_bytes,
                    );
                    cur_font_name = Some(rest.trim().to_string());
                } else if cur_font_name.is_some() {
                    cur_font_lines.push(trimmed);
                }
            }
            Section::None => {}
        }
    }

    flush_font(
        &mut cur_font_name,
        &mut cur_font_lines,
        &mut track.fonts,
        &mut total_font_bytes,
    );

    if track.styles.is_empty() {
        track.styles.push(StyleData::default());
    }
    track
}

/// Convert ASS `0xAABBGGRR` into `ASS_Image.color` `0xRRGGBBAA` (inverted alpha preserved).
pub fn ass_colour_to_rgba_u32(ass_aabbggrr: u32) -> u32 {
    let a = (ass_aabbggrr >> 24) & 0xFF;
    let b = (ass_aabbggrr >> 16) & 0xFF;
    let g = (ass_aabbggrr >> 8) & 0xFF;
    let r = ass_aabbggrr & 0xFF;
    (r << 24) | (g << 16) | (b << 8) | a
}

/// Convert C ABI `0xRRGGBBAA` back into internal ASS `0xAABBGGRR`.
pub fn rgba_u32_to_ass_colour(rgba: u32) -> u32 {
    ass_colour_to_rgba_u32(rgba)
}

/// Strip `{...}` override blocks for the Fase 0 plain-text vertical slice.
pub fn strip_override_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_brace = false;
    for ch in text.chars() {
        match ch {
            '{' => in_brace = true,
            '}' => in_brace = false,
            _ if !in_brace => out.push(ch),
            _ => {}
        }
    }
    out
}

fn strip_prefix_ci<'a>(s: &'a str, prefix_lower: &str) -> Option<&'a str> {
    let head = s.get(..prefix_lower.len())?;
    if head.eq_ignore_ascii_case(prefix_lower) {
        Some(&s[prefix_lower.len()..])
    } else {
        None
    }
}

fn parse_script_info_line(line: &str, info: &mut ScriptInfo) {
    let Some((k, v)) = line.split_once(':') else {
        return;
    };
    let key = k.trim().to_ascii_lowercase();
    let val = v.trim();
    match key.as_str() {
        "playresx" => info.play_res_x = val.parse().unwrap_or(info.play_res_x),
        "playresy" => info.play_res_y = val.parse().unwrap_or(info.play_res_y),
        "layoutresx" => info.layout_res_x = val.parse().unwrap_or(info.layout_res_x),
        "layoutresy" => info.layout_res_y = val.parse().unwrap_or(info.layout_res_y),
        "wrapstyle" => info.wrap_style = val.parse().unwrap_or(info.wrap_style),
        "scaledborderandshadow" => {
            info.scaled_border_and_shadow = !val.eq_ignore_ascii_case("no") && val != "0";
        }
        "collisions" => {
            info.collisions_reverse = val.eq_ignore_ascii_case("reverse");
        }
        "kerning" => {
            info.kerning = val.eq_ignore_ascii_case("yes") || val == "1";
        }
        "ycbcr matrix" => {
            info.ycbcr_matrix = YCbCrMatrix::parse(val);
        }
        _ => {}
    }
}

fn parse_ass_colour(s: &str, default: u32) -> u32 {
    let cleaned = s.trim().trim_end_matches('&');
    let hex = if let Some(h) = strip_prefix_ci(cleaned, "&h") {
        h
    } else if let Some(h) = cleaned.strip_prefix("0x") {
        h
    } else {
        return s.trim().parse::<u32>().unwrap_or(default);
    };
    u32::from_str_radix(hex, 16).unwrap_or(default)
}

fn parse_style_line(rest: &str, format: &[String], legacy_v4: bool) -> StyleData {
    let mut style = StyleData::default();
    let default_v4p_cols: [&str; 23] = [
        "name", "fontname", "fontsize", "primarycolour", "secondarycolour", "outlinecolour",
        "backcolour", "bold", "italic", "underline", "strikeout", "scalex", "scaley", "spacing",
        "angle", "borderstyle", "outline", "shadow", "alignment", "marginl", "marginr", "marginv",
        "encoding",
    ];
    let default_v4_cols: [&str; 18] = [
        "name", "fontname", "fontsize", "primarycolour", "secondarycolour", "tertiarycolour",
        "backcolour", "bold", "italic", "borderstyle", "outline", "shadow", "alignment", "marginl",
        "marginr", "marginv", "alphalevel", "encoding",
    ];
    let default_cols: &[&str] = if legacy_v4 {
        &default_v4_cols
    } else {
        &default_v4p_cols
    };
    let fields: Vec<&str> = rest.split(',').map(str::trim).collect();
    let mut ssa_alpha: u32 = 0;
    for (i, val) in fields.iter().enumerate() {
        let col = format
            .get(i)
            .map(String::as_str)
            .or_else(|| default_cols.get(i).copied());
        let Some(col) = col else { continue };
        match col {
            "name" => style.name = (*val).to_string(),
            "fontname" => style.font_name = (*val).to_string(),
            "fontsize" => style.font_size = val.parse::<f64>().unwrap_or(style.font_size).clamp(0.0, 4096.0),
            "primarycolour" => style.primary_colour = parse_ass_colour(val, style.primary_colour),
            "secondarycolour" => style.secondary_colour = parse_ass_colour(val, style.secondary_colour),
            "outlinecolour" | "tertiarycolour" => {
                style.outline_colour = parse_ass_colour(val, style.outline_colour);
            }
            "backcolour" => style.back_colour = parse_ass_colour(val, style.back_colour),
            "bold" => style.bold = val.parse().unwrap_or(0),
            "italic" => style.italic = val.parse::<i32>().unwrap_or(0) != 0,
            "underline" => style.underline = val.parse::<i32>().unwrap_or(0) != 0,
            "strikeout" => style.strike_out = val.parse::<i32>().unwrap_or(0) != 0,
            "scalex" => style.scale_x = val.parse::<f64>().unwrap_or(100.0).clamp(0.0, 2000.0),
            "scaley" => style.scale_y = val.parse::<f64>().unwrap_or(100.0).clamp(0.0, 2000.0),
            "spacing" => style.spacing = val.parse().unwrap_or(0.0),
            "angle" => style.angle = val.parse().unwrap_or(0.0),
            "borderstyle" => style.border_style = val.parse().unwrap_or(1),
            "outline" => style.outline = val.parse::<f64>().unwrap_or(2.0).clamp(0.0, 256.0),
            "shadow" => style.shadow = val.parse::<f64>().unwrap_or(2.0).clamp(0.0, 256.0),
            "alignment" => {
                let raw = val.parse().unwrap_or(2);
                style.alignment = if legacy_v4 {
                    tags::legacy_style_a_to_an(raw)
                } else {
                    raw
                };
            }
            "alphalevel" => {
                ssa_alpha = val.parse::<i32>().unwrap_or(0).clamp(0, 255) as u32;
            }
            "marginl" => style.margin_l = val.parse().unwrap_or(0),
            "marginr" => style.margin_r = val.parse().unwrap_or(0),
            "marginv" => style.margin_v = val.parse().unwrap_or(0),
            "encoding" => style.encoding = val.parse().unwrap_or(1),
            _ => {}
        }
    }
    if legacy_v4 {
        // libass SSA/V4 compatibility: BackColour is used for both outline and
        // shadow (TertiaryColour is intentionally ignored), AlphaLevel applies
        // to the front outline colours, and BackColour's alpha is always 0x80.
        style.outline_colour = style.back_colour;
        let front_alpha = ssa_alpha << 24;
        style.primary_colour = (style.primary_colour & 0x00FF_FFFF) | front_alpha;
        style.secondary_colour = (style.secondary_colour & 0x00FF_FFFF) | front_alpha;
        style.outline_colour = (style.outline_colour & 0x00FF_FFFF) | front_alpha;
        style.back_colour = (style.back_colour & 0x00FF_FFFF) | (0x80 << 24);
    }
    style
}

fn parse_timestamp_ms(s: &str) -> Option<i64> {
    let mut parts = s.trim().split(':');
    let h: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let sec_part = parts.next()?;
    let (sec_s, frac_s) = sec_part.split_once('.').unwrap_or((sec_part, "0"));
    let sec: i64 = sec_s.parse().ok()?;
    let cs: i64 = match frac_s.len() {
        0 => 0,
        1 => frac_s.parse::<i64>().ok()? * 10,
        _ => frac_s.get(..2)?.parse::<i64>().ok()?,
    };
    Some((((h * 60 + m) * 60 + sec) * 1000) + cs * 10)
}

fn parse_dialogue_line(
    rest: &str,
    format: &[String],
    styles: &[StyleData],
    read_order: i64,
) -> Option<EventData> {
    let default_cols: [&str; 10] = [
        "layer", "start", "end", "style", "name", "marginl", "marginr", "marginv", "effect", "text",
    ];
    let n_cols = if format.is_empty() {
        default_cols.len()
    } else {
        format.len()
    };
    let fields: Vec<&str> = rest.splitn(n_cols, ',').collect();
    if fields.len() < n_cols {
        return None;
    }

    let mut layer = 0;
    let mut start_ms = 0;
    let mut end_ms = 0;
    let mut style_name = "Default";
    let mut name = String::new();
    let mut margin_l = 0;
    let mut margin_r = 0;
    let mut margin_v = 0;
    let mut effect = String::new();
    let mut text = String::new();

    for (i, val) in fields.iter().enumerate() {
        let col = format
            .get(i)
            .map(String::as_str)
            .or_else(|| default_cols.get(i).copied())?;
        let t = val.trim();
        match col {
            "layer" => layer = t.parse().unwrap_or(0),
            "start" => start_ms = parse_timestamp_ms(t)?,
            "end" => end_ms = parse_timestamp_ms(t)?,
            "style" => style_name = t,
            "name" => name = t.to_string(),
            "marginl" => margin_l = t.parse().unwrap_or(0),
            "marginr" => margin_r = t.parse().unwrap_or(0),
            "marginv" => margin_v = t.parse().unwrap_or(0),
            "effect" => effect = t.to_string(),
            "text" => text = (*val).trim_start().to_string(),
            _ => {}
        }
    }

    let duration_ms = end_ms - start_ms;
    if duration_ms <= 0 {
        return None;
    }
    let style_idx = styles
        .iter()
        .position(|s| s.name.eq_ignore_ascii_case(style_name))
        .unwrap_or(0);

    Some(EventData {
        read_order,
        layer,
        start_ms,
        duration_ms,
        style_idx,
        name,
        margin_l,
        margin_r,
        margin_v,
        effect,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_order_bounds_and_dedup() {
        let mut priv_state = TrackPriv::new();
        assert!(!priv_state.record_read_order(-1));
        assert!(!priv_state.record_read_order(READ_ORDER_MAX));
        assert!(priv_state.record_read_order(0));
        assert!(!priv_state.record_read_order(0));
        assert!(priv_state.record_read_order(1));
    }

    #[test]
    fn colour_conversion_preserves_inverted_alpha() {
        assert_eq!(ass_colour_to_rgba_u32(0x0011_2233), 0x3322_1100);
        assert_eq!(ass_colour_to_rgba_u32(0x80FF_0000), 0x0000_FF80);
    }

    #[test]
    fn parses_fase0_fixture() {
        let ass = b"\xEF\xBB\xBF[Script Info]\r\nPlayResX: 1280\r\nPlayResY: 720\r\n[V4+ Styles]\r\nStyle: Default,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\r\n[Events]\r\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Hello!\r\n";
        let track = parse_script(ass);
        assert_eq!(track.info.play_res_x, 1280);
        assert_eq!(track.styles.len(), 1);
        assert_eq!(track.events.len(), 1);
        assert_eq!(track.events[0].duration_ms, 5000);
    }

    #[test]
    fn embedded_fonts_uu_renders_without_system_fonts() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/08_embedded_fonts_uu.ass");
        let bytes = std::fs::read(&path).expect("08_embedded_fonts_uu.ass missing");
        let track = parse_script(&bytes);
        assert_eq!(track.fonts.len(), 1);
        assert_eq!(track.fonts[0].name, "LiberationSans-Regular_0.ttf");
        assert!(track.fonts[0].data.len() > 100_000);

        let lib = crate::Library::new(crate::LibraryConfig {
            scan_system_fonts: false,
            extra_font_dirs: Vec::new(),
            ..Default::default()
        });
        let (fid, _, _) = lib
            .resolve_with_embedded("Liberation Sans", 400, false, &track.fonts)
            .expect("embedded font should resolve");
        assert!(fid.is_track_embedded());

        let mut renderer = crate::Renderer::new(crate::RenderConfig {
            frame_w: 1280,
            frame_h: 720,
            storage_w: 1280,
            storage_h: 720,
            ..Default::default()
        });
        let (imgs, _) = renderer.render_frame(&lib, &track, 1000);
        assert!(!imgs.is_empty());
    }

    #[test]
    fn deterministic_parser_stress_no_panic() {
        let seeds: &[&[u8]] = &[
            b"[Script Info]\nPlayResX: 1280\nPlayResY: 720\n[Events]\nDialogue: 0,0:00:00.00,0:00:01.00,D,,0,0,0,,{\\rX\\fnA\\pos(1,2)\\t(\\t(\\fs99999))}Hi\\N\\h",
            b"{\\1c&HFFFFFF&\\clip(1,2,3,4)\\iclip(m 0 0 l 1 1)\\fade(1,2,3,4,5,6,7)\\p4}abc",
            b"-1,0,Default,,0,0,0,,neg",
            b"0,0,Default,,0,0,0,,{\\t(0,100,1,\\c&H00FF00&)}ok",
            b"[Fonts]\nfontname: broken.ttf\n!!!\x7f\x00\xff",
        ];
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for i in 0..50_000usize {
            let mut buf = seeds[i % seeds.len()].to_vec();
            let muts = (next() % 4) as usize;
            for _ in 0..muts {
                if !buf.is_empty() && (next() & 1) == 0 {
                    let idx = (next() as usize) % buf.len();
                    buf[idx] = (next() & 0xFF) as u8;
                } else if buf.len() < 256 {
                    let idx = (next() as usize) % (buf.len() + 1);
                    buf.insert(idx, (next() & 0xFF) as u8);
                }
            }
            match i % 5 {
                0 => {
                    let _ = parse_script(&buf);
                }
                1 => {
                    let s = String::from_utf8_lossy(&buf);
                    let _ = parse_text_runs(&s);
                }
                2 => {
                    let s = String::from_utf8_lossy(&buf);
                    let lines: Vec<&str> = s.lines().collect();
                    let _ = decode_ass_font(&lines);
                }
                3 => {
                    let mut p = TrackPriv::new();
                    let _ = parse_chunk(&mut p, &buf, 0, 500, &[], 0);
                }
                _ => {
                    let _ = parse_data(&buf, &[], &[]);
                }
            }
        }
    }

    #[test]
    fn v11_ycbcr_utf16_and_legacy_v4_styles() {
        assert_eq!(YCbCrMatrix::parse("TV.601"), YCbCrMatrix::Tv601);
        assert_eq!(YCbCrMatrix::parse("tv.709"), YCbCrMatrix::Tv709);
        assert_eq!(YCbCrMatrix::parse("PC.601"), YCbCrMatrix::Pc601);
        assert_eq!(YCbCrMatrix::parse("pc.709"), YCbCrMatrix::Pc709);
        assert_eq!(YCbCrMatrix::parse("TV.240M"), YCbCrMatrix::Smpte240mTv);
        assert_eq!(YCbCrMatrix::parse("PC.240M"), YCbCrMatrix::Smpte240mPc);
        assert_eq!(YCbCrMatrix::parse("TV.FCC"), YCbCrMatrix::FccTv);
        assert_eq!(YCbCrMatrix::parse("PC.FCC"), YCbCrMatrix::FccPc);
        assert_eq!(YCbCrMatrix::parse("None"), YCbCrMatrix::None);
        assert_eq!(YCbCrMatrix::parse(""), YCbCrMatrix::Default);
        assert_eq!(YCbCrMatrix::parse("bogus"), YCbCrMatrix::Unknown);
        for abi in 0..=10 {
            let m = YCbCrMatrix::from_abi(abi);
            assert_eq!(m.as_abi(), abi);
        }
        assert_eq!(YCbCrMatrix::from_abi(99), YCbCrMatrix::Unknown);

        let src = "[Script Info]\r\nPlayResX: 1280\r\nPlayResY: 720\r\nYCbCr Matrix: TV.709\r\nCollisions: Reverse\r\n[V4 Styles]\r\nStyle: Default,Liberation Sans,40,&H00FFFFFF,&H000000FF,&H0000FF00,&H80000000,0,0,1,2,1,6,10,10,20,0,1\r\n[Events]\r\nDialogue: 0,0:00:00.00,0:00:03.00,Default,,0,0,0,,{\\p2}m 0 0 l 200 0 200 100 0 100{\\p0}{\\kt50\\ko100}Hi\r\n";

        let mut le = vec![0xFF, 0xFE];
        for u in src.encode_utf16() {
            le.extend_from_slice(&u.to_le_bytes());
        }
        let mut be = vec![0xFE, 0xFF];
        for u in src.encode_utf16() {
            be.extend_from_slice(&u.to_be_bytes());
        }

        for bytes in [&le[..], &be[..]] {
            let track = parse_script(bytes);
            assert_eq!(track.info.ycbcr_matrix, YCbCrMatrix::Tv709);
            assert!(track.info.collisions_reverse);
            assert_eq!(track.styles.len(), 1);
            // SSA BackColour is used for both outline and shadow; AlphaLevel=0
            // clears front alpha, BackColour alpha is forced to 0x80.
            assert_eq!(track.styles[0].outline_colour, 0x0000_0000);
            assert_eq!(track.styles[0].back_colour, 0x8000_0000);
            assert_eq!(track.styles[0].primary_colour, 0x00FF_FFFF);
            assert_eq!(track.styles[0].alignment, 8); // legacy 6 -> numpad 8
            assert_eq!(track.events.len(), 1);
        }

        let runs = parse_text_runs("{\\p4\\kt25\\ko80}m 0 0 l 100 100");
        assert!(matches!(runs[0], TextSegment::Tags(_)));
        if let TextSegment::Tags(ts) = &runs[0] {
            assert!(ts.iter().any(|t| matches!(t, OverrideTag::DrawingMode(4))));
            assert!(ts.iter().any(|t| matches!(t, OverrideTag::KaraokeStart(25))));
            assert!(ts.iter().any(|t| matches!(t, OverrideTag::Karaoke { kind: KaraokeKind::Outline, duration_cs: 80 })));
        }
    }

    #[test]
    fn legacy_codepages_decode_and_parse() {
        let header = "[Script Info]\r\nPlayResX: 1280\r\nPlayResY: 720\r\n[V4+ Styles]\r\nStyle: Default,Liberation Sans,40,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\r\n[Events]\r\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,";
        for (label, text) in [
            ("SHIFT_JIS", "日本語テスト"),
            ("WINDOWS-1252", "café résumé"),
            ("GBK", "中文字幕"),
            ("EUC-KR", "한국어 자막"),
        ] {
            let (encoded, _, had_errors) = match label {
                "SHIFT_JIS" => encoding_rs::SHIFT_JIS.encode(text),
                "WINDOWS-1252" => encoding_rs::WINDOWS_1252.encode(text),
                "GBK" => encoding_rs::GBK.encode(text),
                _ => encoding_rs::EUC_KR.encode(text),
            };
            assert!(!had_errors);
            let mut bytes = header.as_bytes().to_vec();
            bytes.extend_from_slice(&encoded);
            bytes.extend_from_slice(b"\r\n");
            let track = parse_script_with_codepage(&bytes, Some(label))
                .unwrap_or_else(|| panic!("decode failed for {label}"));
            assert_eq!(track.events.len(), 1, "{label}");
            assert_eq!(track.events[0].text, text, "{label}");
        }
        assert!(parse_script_with_codepage(header.as_bytes(), Some("NO_SUCH_ENCODING")).is_none());
        // 0x81 is a Shift-JIS lead byte; 0x20 is not a valid trail byte.
        assert!(parse_script_with_codepage(&[0x81, 0x20], Some("SHIFT_JIS")).is_none());
    }

    #[test]
    fn auto_detects_non_utf8_without_codepage() {
        let header = "[Script Info]\r\nPlayResX: 1280\r\nPlayResY: 720\r\n[V4+ Styles]\r\nStyle: Default,Liberation Sans,40,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\r\n[Events]\r\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,";
        for (enc, text) in [
            (encoding_rs::SHIFT_JIS, "日本語テスト"),
            (encoding_rs::EUC_KR, "한국어 자막"),
            (encoding_rs::GBK, "中文字幕测试"),
            (encoding_rs::WINDOWS_1252, "café résumé"),
        ] {
            let (encoded, _, had_errors) = enc.encode(text);
            assert!(!had_errors);
            let mut bytes = header.as_bytes().to_vec();
            bytes.extend_from_slice(&encoded);
            bytes.extend_from_slice(b"\r\n");
            let track = parse_script(&bytes);
            assert_eq!(track.events.len(), 1, "{}", enc.name());
            assert_eq!(track.events[0].text, text, "{}", enc.name());
        }
        // UTF-8 with BOM stays exact.
        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(header.as_bytes());
        utf8_bom.extend_from_slice("Halo 世界\r\n".as_bytes());
        assert_eq!(parse_script(&utf8_bom).events[0].text, "Halo 世界");
    }

    #[test]
    fn hard_override_detection_matches_libass() {
        assert!(!event_has_hard_overrides("plain {\\i1}italic{\\b1}bold"));
        assert!(event_has_hard_overrides("{\\pos(10,20)}positioned"));
        assert!(event_has_hard_overrides("{\\move(0,0,10,10)}moving"));
        assert!(event_has_hard_overrides("{\\clip(0,0,10,10)}clipped"));
        assert!(event_has_hard_overrides("{\\iclip(m 0 0 l 1 1)}icl"));
        assert!(event_has_hard_overrides("{\\org(10,20)}org"));
        assert!(event_has_hard_overrides("{\\p1}m 0 0 l 1 1{\\p0}"));
        assert!(event_is_explicit("Banner;0;0;50", "plain"));
        assert!(event_is_explicit("Scroll up;0;100;1000;50", "plain"));
        assert!(!event_is_explicit("", "plain"));
    }

    #[test]
    fn styles_fragment_and_track_features() {
        let frag = b"[V4+ Styles]\r\nFormat: Name, Fontname, Fontsize\r\nStyle: Extra,DejaVu Sans,33\r\n[Events]\r\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,Hi\r\nStyle: Ignored,Liberation Sans,10\r\n";
        let styles = parse_styles_with_codepage(frag, None).unwrap();
        assert_eq!(styles.len(), 1);
        assert_eq!(styles[0].name, "Extra");
        assert_eq!(styles[0].font_name, "DejaVu Sans");
        assert_eq!(styles[0].font_size, 33.0);

        let mut p = TrackPriv::new();
        assert!(p.set_feature(0, true));
        assert_eq!(p.feature_flags, 0b1110);
        assert!(p.set_feature(ASS_FEATURE_WRAP_UNICODE, false));
        assert_eq!(p.feature_flags, 0b0110);
        assert!(!p.set_feature(-1, true));
        assert!(!p.set_feature(99, true));
    }

    #[test]
    fn legacy_v4_style_quirks_alpha_and_alignment() {
        let src = "[Script Info]\r\nPlayResX: 1280\r\nPlayResY: 720\r\n[V4 Styles]\r\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, TertiaryColour, BackColour, Bold, Italic, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, AlphaLevel, Encoding\r\nStyle: Default,Liberation Sans,40,16777215,255,0,8421504,-1,0,1,3,2,2,40,40,40,96,1\r\nStyle: Quirk4,Liberation Sans,40,16777215,255,0,8421504,0,0,1,2,1,4,40,40,40,0,1\r\nStyle: Quirk8,Liberation Sans,40,16777215,255,0,8421504,0,0,1,2,1,8,40,40,40,0,1\r\n[Events]\r\nDialogue: Marked=0,0:00:00.00,0:00:02.00,Default,,0000,0000,0000,,Hello\r\n";
        let track = parse_script(src.as_bytes());
        assert_eq!(track.styles.len(), 3);
        let s = &track.styles[0];
        assert_eq!(s.primary_colour, 0x60FF_FFFF);
        assert_eq!(s.secondary_colour, 0x6000_00FF);
        assert_eq!(s.outline_colour, 0x6080_8080); // back RGB, front alpha
        assert_eq!(s.back_colour, 0x8080_8080); // back alpha forced 0x80
        assert_eq!(s.bold, -1);
        assert_eq!(s.alignment, 2);
        assert_eq!(track.styles[1].alignment, 6); // legacy style 4 -> middle-right
        assert_eq!(track.styles[2].alignment, 3); // legacy style 8 -> bottom-right
    }
}
