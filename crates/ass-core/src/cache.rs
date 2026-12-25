//! Targeted 4-tier LRU caching:
//! 1. `OutlineCache` — font glyph outlines (`16 MiB` default)
//! 2. `GlyphBitmapCache` — per-glyph 2D rasterized masks
//! 3. `LayoutCache` & `BitmapCache` — shaped visual lines and per-event layers
//! 4. `CompositeCache` — multi-frame complete layer lists for scrubbing/looping
//!
//! Tiers 2–4 share the `glyph_cache_bytes` (`bitmap_max_size`, 32 MiB default) budget,
//! alongside the single-frame `last_digest` fast path (`ChangeKind::Unchanged`).

use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::sync::Arc;

use kurbo::BezPath;

use crate::fonts::FontId;
use crate::layout::bidi_wrap::LogicalGlyph;
use crate::parser::{EventData, ParsedTrack};
use crate::{RenderConfig, RenderedImage};

const FX_SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

/// Fast non-cryptographic 64-bit Fx-style hasher for structural digests and cache maps.
#[derive(Clone, Copy, Default)]
pub struct FxHasher64(u64);

impl FxHasher64 {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher64 {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, remainder) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.add(u64::from_ne_bytes(*chunk));
        }
        for &b in remainder {
            self.add(b as u64);
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64);
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add(i as u64);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(i as u64);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }

    #[inline]
    fn write_i8(&mut self, i: i8) {
        self.add(i as u64);
    }

    #[inline]
    fn write_i16(&mut self, i: i16) {
        self.add(i as u64);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.add(i as u64);
    }

    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.add(i as u64);
    }

    #[inline]
    fn write_isize(&mut self, i: isize) {
        self.add(i as u64);
    }
}

/// Returns true if an event's text contains any time-varying animation/karaoke override tags.
#[inline]
pub fn event_has_time_tags(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' {
            match bytes[i + 1] {
                b't' | b'k' | b'K' => return true,
                b'm' if bytes.get(i + 1..i + 5) == Some(b"move") => return true,
                b'f' if bytes.get(i + 1..i + 4) == Some(b"fad") => return true,
                _ => {}
            }
        }
        i += 1;
    }
    false
}

/// Compute a structural digest of everything affecting the rendered frame at `now_ms`.
///
/// Only events with time-varying tags (`\t`, `\move`, `\fad`, `\fade`, `\k`, `\kf`, `\K`)
/// include `now_ms - ev.start_ms` in the digest, so static dialogue stays `Unchanged`
/// across timestamps while the same active event set remains visible.
pub fn compute_frame_digest(
    font_generation: u64,
    cfg: &RenderConfig,
    track: &ParsedTrack,
    now_ms: i64,
) -> u64 {
    let mut h = FxHasher64::default();
    font_generation.hash(&mut h);
    cfg.frame_w.hash(&mut h);
    cfg.frame_h.hash(&mut h);
    cfg.storage_w.hash(&mut h);
    cfg.storage_h.hash(&mut h);
    cfg.par.to_bits().hash(&mut h);
    cfg.dar.to_bits().hash(&mut h);
    cfg.sar.to_bits().hash(&mut h);
    (cfg.aspect_mode as u8).hash(&mut h);
    cfg.font_scale.to_bits().hash(&mut h);
    cfg.line_spacing.to_bits().hash(&mut h);
    cfg.line_position.to_bits().hash(&mut h);
    cfg.use_margins.hash(&mut h);
    cfg.margins.top.hash(&mut h);
    cfg.margins.bottom.hash(&mut h);
    cfg.margins.left.hash(&mut h);
    cfg.margins.right.hash(&mut h);
    cfg.default_family.hash(&mut h);
    cfg.default_font.hash(&mut h);
    cfg.selective_override_bits.hash(&mut h);
    if let Some(st) = &cfg.selective_style_override {
        hash_style(&mut h, st);
    }

    track.features.hash(&mut h);
    track.info.play_res_x.hash(&mut h);
    track.info.play_res_y.hash(&mut h);
    track.info.layout_res_x.hash(&mut h);
    track.info.layout_res_y.hash(&mut h);
    track.info.wrap_style.hash(&mut h);
    track.info.scaled_border_and_shadow.hash(&mut h);
    track.info.kerning.hash(&mut h);
    track.fonts.len().hash(&mut h);

    let mut active_count = 0usize;
    for (idx, ev) in track.events.iter().enumerate() {
        let end_ms = ev.start_ms.saturating_add(ev.duration_ms);
        if ev.start_ms <= now_ms && now_ms < end_ms {
            active_count += 1;
            hash_event(&mut h, idx, ev, now_ms);
            if let Some(st) = track.styles.get(ev.style_idx) {
                hash_style(&mut h, st);
            }
        }
    }
    active_count.hash(&mut h);
    h.finish()
}

fn hash_event(h: &mut FxHasher64, idx: usize, ev: &EventData, now_ms: i64) {
    idx.hash(h);
    ev.read_order.hash(h);
    ev.layer.hash(h);
    ev.style_idx.hash(h);
    ev.margin_l.hash(h);
    ev.margin_r.hash(h);
    ev.margin_v.hash(h);
    ev.text.hash(h);
    if event_has_time_tags(&ev.text) {
        ev.start_ms.hash(h);
        ev.duration_ms.hash(h);
        now_ms.saturating_sub(ev.start_ms).hash(h);
    }
}

fn hash_style(h: &mut FxHasher64, st: &crate::parser::StyleData) {
    st.font_name.hash(h);
    st.font_size.to_bits().hash(h);
    st.primary_colour.hash(h);
    st.secondary_colour.hash(h);
    st.outline_colour.hash(h);
    st.back_colour.hash(h);
    st.bold.hash(h);
    st.italic.hash(h);
    st.underline.hash(h);
    st.strike_out.hash(h);
    st.scale_x.to_bits().hash(h);
    st.scale_y.to_bits().hash(h);
    st.spacing.to_bits().hash(h);
    st.angle.to_bits().hash(h);
    st.border_style.hash(h);
    st.outline.to_bits().hash(h);
    st.shadow.to_bits().hash(h);
    st.alignment.hash(h);
    st.margin_l.hash(h);
    st.margin_r.hash(h);
    st.margin_v.hash(h);
    st.blur.to_bits().hash(h);
    st.justify.hash(h);
    st.treat_fontname_as_pattern.hash(h);
}

struct CacheEntry<V> {
    value: V,
    bytes: usize,
    tick: u64,
}

/// Generic byte-accounted LRU cache with explicit maximum byte and entry budgets.
pub struct ByteLruCache<K, V> {
    map: HashMap<K, CacheEntry<V>, BuildHasherDefault<FxHasher64>>,
    order: VecDeque<(u64, K)>,
    clock: u64,
    used_bytes: usize,
    max_bytes: usize,
    max_entries: usize, // 0 = unlimited
}

impl<K: Eq + Hash + Clone, V> ByteLruCache<K, V> {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            map: HashMap::with_hasher(BuildHasherDefault::<FxHasher64>::default()),
            order: VecDeque::new(),
            clock: 0,
            used_bytes: 0,
            max_bytes,
            max_entries: 0,
        }
    }

    pub fn set_limit(&mut self, max_bytes: usize) {
        self.max_bytes = max_bytes;
        self.evict();
    }

    /// Limit the number of cached entries (0 = unlimited).
    pub fn set_max_entries(&mut self, max_entries: usize) {
        self.max_entries = max_entries;
        self.evict();
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.clock = 0;
        self.used_bytes = 0;
    }

    #[inline]
    fn next_tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    #[inline]
    fn compact_if_needed(&mut self) {
        if self.order.len() > self.map.len().saturating_mul(2) + 64 {
            self.compact_order();
        }
    }

    fn compact_order(&mut self) {
        let Self { map, order, .. } = self;
        order.retain(|(tick, key)| map.get(key).is_some_and(|entry| entry.tick == *tick));
    }

    pub fn get(&mut self, key: &K) -> Option<&V> {
        let tick = self.next_tick();
        if let Some(entry) = self.map.get_mut(key) {
            entry.tick = tick;
            self.order.push_back((tick, key.clone()));
            self.compact_if_needed();
            self.map.get(key).map(|entry| &entry.value)
        } else {
            None
        }
    }

    pub fn insert(&mut self, key: K, val: V, bytes: usize) {
        if self.max_bytes == 0 || bytes > self.max_bytes {
            return;
        }
        let tick = self.next_tick();
        if let Some(old) = self.map.remove(&key) {
            self.used_bytes = self.used_bytes.saturating_sub(old.bytes);
        }
        self.used_bytes = self.used_bytes.saturating_add(bytes);
        self.order.push_back((tick, key.clone()));
        self.map.insert(
            key,
            CacheEntry {
                value: val,
                bytes,
                tick,
            },
        );
        self.evict();
        self.compact_if_needed();
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn evict(&mut self) {
        while (self.used_bytes > self.max_bytes
            || (self.max_entries > 0 && self.map.len() > self.max_entries))
            && let Some((tick, oldest)) = self.order.pop_front()
        {
            if self
                .map
                .get(&oldest)
                .is_some_and(|entry| entry.tick == tick)
                && let Some(removed) = self.map.remove(&oldest)
            {
                self.used_bytes = self.used_bytes.saturating_sub(removed.bytes);
            }
        }
    }
}

/// Key for un-translated glyph outline curves cached inside `OutlineCache`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutlineKey {
    pub font_generation: u64,
    pub font_id: FontId,
    pub glyph_id: u16,
    pub size_26_6: i32,
    pub scale_x_q: i32,
    pub scale_y_q: i32,
    pub faux_flags: u8,
    pub deco_flags: u8,
}

/// Key for rasterized 2D glyph masks cached inside `GlyphBitmapCache`.
///
/// Integer translation is excluded (applied when compositing); the sub-pixel phase is quantized
/// to 1/256 px so masks remain pixel-faithful while still reusable across positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphBitmapKey {
    pub font_generation: u64,
    pub font_id: FontId,
    pub glyph_id: u16,
    pub size_26_6: i32,
    pub scale_x_q: i32,
    pub scale_y_q: i32,
    pub faux_flags: u8,
    pub bord_x_q: i32,
    pub bord_y_q: i32,
    pub subpx_x_q: u8,
    pub subpx_y_q: u8,
    pub is_outline: bool,
}

/// Tight alpha mask for one glyph, positioned relative to its integer glyph origin.
#[derive(Debug, Clone)]
pub struct GlyphMask {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub alpha: Arc<[u8]>,
}

/// Key for 2D rasterized glyph masks (`\be`/`\blur` and 3D transforms bypass the cache).
pub type GlyphBitmapCache = ByteLruCache<GlyphBitmapKey, GlyphMask>;

/// Tier 3: per-event 2D rasterized layer cache entries.
pub type BitmapCache = ByteLruCache<u64, Vec<RenderedImage>>;
/// Tier 1: font outline geometry cache.
pub type OutlineCache = ByteLruCache<OutlineKey, BezPath>;
/// Tier 3: shaped visual-line layout geometry cache.
pub type LayoutCache = ByteLruCache<u64, Arc<Vec<Vec<LogicalGlyph>>>>;
/// Tier 4: multi-frame complete composite layer lists keyed by frame structural digest.
pub type CompositeCache = ByteLruCache<u64, Vec<RenderedImage>>;

/// Split the `bitmap_max_size` glyph budget across Tiers 2–4:
/// `(glyph_bitmaps, event_bitmaps, layouts, composites)`.
fn split_glyph_budget(glyph_limit: usize) -> (usize, usize, usize, usize) {
    let layout_limit = glyph_limit / 8;
    let composite_limit = glyph_limit / 8;
    let remaining = glyph_limit.saturating_sub(layout_limit + composite_limit);
    let glyph_bitmap_limit = remaining / 2;
    let event_bitmap_limit = remaining - glyph_bitmap_limit;
    (
        glyph_bitmap_limit,
        event_bitmap_limit,
        layout_limit,
        composite_limit,
    )
}

/// Renderer-owned 4-tier LRU caches bounded by `RenderConfig.{outline_cache_bytes, glyph_cache_bytes}`.
pub struct RenderCaches {
    pub font_generation: u64,
    pub last_digest: Option<u64>,
    pub outlines: OutlineCache,
    pub glyphs: GlyphBitmapCache,
    pub bitmaps: BitmapCache,
    pub layouts: LayoutCache,
    pub composites: CompositeCache,
}

impl RenderCaches {
    pub fn new(outline_limit: usize, glyph_limit: usize, glyph_max_entries: usize) -> Self {
        let (glyph_bitmap_limit, event_bitmap_limit, layout_limit, composite_limit) =
            split_glyph_budget(glyph_limit);
        let mut glyphs = ByteLruCache::new(glyph_bitmap_limit);
        glyphs.set_max_entries(glyph_max_entries);
        let mut composites = ByteLruCache::new(composite_limit);
        composites.set_max_entries(8);
        Self {
            font_generation: 0,
            last_digest: None,
            outlines: ByteLruCache::new(outline_limit),
            glyphs,
            bitmaps: ByteLruCache::new(event_bitmap_limit),
            layouts: ByteLruCache::new(layout_limit),
            composites,
        }
    }

    pub fn sync_generation(&mut self, font_gen: u64) {
        if self.font_generation != font_gen {
            self.font_generation = font_gen;
            self.last_digest = None;
            self.outlines.clear();
            self.glyphs.clear();
            self.bitmaps.clear();
            self.layouts.clear();
            self.composites.clear();
        }
    }

    pub fn set_limits(
        &mut self,
        outline_limit: usize,
        glyph_limit: usize,
        glyph_max_entries: usize,
    ) {
        let (glyph_bitmap_limit, event_bitmap_limit, layout_limit, composite_limit) =
            split_glyph_budget(glyph_limit);
        self.outlines.set_limit(outline_limit);
        self.glyphs.set_limit(glyph_bitmap_limit);
        self.glyphs.set_max_entries(glyph_max_entries);
        self.bitmaps.set_limit(event_bitmap_limit);
        self.layouts.set_limit(layout_limit);
        self.composites.set_limit(composite_limit);
    }

    pub fn clear(&mut self) {
        self.last_digest = None;
        self.outlines.clear();
        self.glyphs.clear();
        self.bitmaps.clear();
        self.layouts.clear();
        self.composites.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_script;

    #[test]
    fn static_dialogue_digest_stable_across_timestamps() {
        let ass = b"[Script Info]\nPlayResX: 1280\nPlayResY: 720\n[V4+ Styles]\nStyle: Default,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\n[Events]\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Static line\n";
        let track = parse_script(ass);
        let cfg = RenderConfig {
            frame_w: 1920,
            frame_h: 1080,
            ..Default::default()
        };
        let d1 = compute_frame_digest(1, &cfg, &track, 1000);
        let d2 = compute_frame_digest(1, &cfg, &track, 1500);
        assert_eq!(d1, d2);
        let d3 = compute_frame_digest(2, &cfg, &track, 1500);
        assert_ne!(d1, d3);
    }

    #[test]
    fn dynamic_event_digest_changes_with_time() {
        let ass = b"[Script Info]\nPlayResX: 1280\nPlayResY: 720\n[V4+ Styles]\nStyle: Default,Liberation Sans,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,40,40,40,1\n[Events]\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,{\\fad(500,500)}Fade\n";
        let track = parse_script(ass);
        let cfg = RenderConfig {
            frame_w: 1920,
            frame_h: 1080,
            ..Default::default()
        };
        assert_ne!(
            compute_frame_digest(1, &cfg, &track, 100),
            compute_frame_digest(1, &cfg, &track, 200)
        );
    }

    #[test]
    fn byte_lru_evicts_oldest_under_budget() {
        let mut c: ByteLruCache<u32, u32> = ByteLruCache::new(10);
        c.insert(1, 10, 6);
        c.insert(2, 20, 6);
        assert!(c.get(&1).is_none());
        assert_eq!(c.get(&2), Some(&20));
        c.insert(3, 30, 100);
        assert!(c.get(&3).is_none());
    }

    #[test]
    fn byte_lru_entry_limit_evicts_and_resets_to_unlimited() {
        let mut c: ByteLruCache<u32, u32> = ByteLruCache::new(1024);
        c.set_max_entries(2);
        c.insert(1, 10, 1);
        c.insert(2, 20, 1);
        c.insert(3, 30, 1);
        assert_eq!(c.len(), 2);
        assert!(c.get(&1).is_none());
        assert_eq!(c.get(&2), Some(&20));
        c.set_max_entries(1);
        assert_eq!(c.len(), 1);
        assert!(c.get(&3).is_none());
        assert_eq!(c.get(&2), Some(&20));
        c.set_max_entries(0);
        c.insert(4, 40, 1);
        c.insert(5, 50, 1);
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn byte_lru_invariants_hold_under_churn() {
        let mut c: ByteLruCache<u32, u32> = ByteLruCache::new(64);
        c.set_max_entries(8);
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed
        };
        for i in 0..500u32 {
            let k = (next() % 16) as u32;
            let op = next() % 4;
            match op {
                0 => {
                    let _ = c.get(&k);
                }
                1 => {
                    let bytes = (next() % 80) as usize;
                    c.insert(k, i, bytes);
                }
                2 => {
                    let limit = (next() % 96) as usize;
                    c.set_limit(limit);
                }
                _ => {
                    let max_e = (next() % 12) as usize;
                    c.set_max_entries(max_e);
                }
            }
            assert!(c.used_bytes() <= c.max_bytes);
            if c.max_entries > 0 {
                assert!(c.len() <= c.max_entries);
            }
            let actual_bytes: usize = c.map.values().map(|e| e.bytes).sum();
            assert_eq!(c.used_bytes(), actual_bytes);
            assert!(c.order.len() <= c.map.len().saturating_mul(2) + 65);
        }
        c.clear();
        assert_eq!(c.used_bytes(), 0);
        assert_eq!(c.len(), 0);
    }
}
