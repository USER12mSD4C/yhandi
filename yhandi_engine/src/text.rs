//! Font atlas shared by the render backends.
//!
//! The atlas covers a broad slice of Unicode (Latin, Greek, Cyrillic,
//! punctuation, currency, arrows, math, box drawing, geometric shapes and
//! common symbols) instead of only ASCII. Each glyph is rasterised once at
//! [`ATLAS_FONT_SIZE`] into a fixed [`CELL_SIZE`] cell and scaled at draw time,
//! so a single atlas serves every font size.
//!
//! Colour emoji are not included: fontdue rasterises monochrome outlines and
//! most system emoji fonts are colour bitmap/COLR fonts. wcord renders custom
//! emoji through the image API instead.

use crate::ui::FontType;
use std::collections::HashMap;

/// Power-of-two atlas edge without fallback fonts. R8 texture: 4 MiB.
pub const ATLAS_SIZE_SMALL: u32 = 2048;
/// Atlas edge when fallback scripts are available: CJK alone needs thousands
/// of slots. R8 texture: 16 MiB.
pub const ATLAS_SIZE_LARGE: u32 = 4096;
/// Cell edge. 48px cells give 42x42 = 1764 glyph slots.
pub const CELL_SIZE: u32 = 48;
/// Size glyphs are rasterised at. Drawing scales them to the requested size.
pub const ATLAS_FONT_SIZE: f32 = 32.0;
/// Baseline inside a cell.
pub const BASELINE_Y: f32 = 36.0;


/// Metrics of one rasterized glyph, at [`ATLAS_FONT_SIZE`].
#[derive(Clone, Copy, Default)]
pub struct GlyphMetrics {
    pub advance: f32,
    /// Ink bounds at [`ATLAS_FONT_SIZE`]: width, left edge, and bottom
    /// relative to the baseline (positive is above it).
    pub width: f32,
    pub xmin: f32,
    pub ymin: f32,
    pub height: f32,
}

/// Where each (character, font) lives in the atlas.
#[derive(Clone, Default)]
pub struct GlyphMap {
    slots: HashMap<(u32, FontType), u32>,
    metrics: HashMap<(u32, FontType), GlyphMetrics>,
    /// Cells per atlas row (the atlas edge divided by [`CELL_SIZE`]).
    pub cols: u32,
    /// Which font supplied the glyph: 0 = primary, 1.. = fallback index + 1.
    /// Backends must take metrics from the same font that was rasterized.
    sources: HashMap<(u32, FontType), u8>,
}

impl GlyphMap {
    pub fn slot(&self, c: char, font: FontType) -> Option<u32> {
        self.slots.get(&(c as u32, font)).copied()
    }

    /// Source font index for a glyph (0 = primary, n = fallbacks[n - 1]).
    pub fn source(&self, c: char, font: FontType) -> u8 {
        self.sources.get(&(c as u32, font)).copied().unwrap_or(0)
    }

    /// Pixel origin (top-left) of a cell.
    pub fn cell_origin(&self, slot: u32) -> (f32, f32) {
        let cols = self.cols.max(1);
        let col = slot % cols;
        let row = slot / cols;
        ((col * CELL_SIZE) as f32, (row * CELL_SIZE) as f32)
    }

    pub fn contains(&self, c: char, font: FontType) -> bool {
        self.slots.contains_key(&(c as u32, font))
    }

    /// Advance and vertical bounds of a glyph, at the atlas font size.
    pub fn metrics(&self, c: char, font: FontType) -> Option<GlyphMetrics> {
        self.metrics.get(&(c as u32, font)).copied()
    }

    /// Every glyph with its metrics, for building the UI text measurer.
    pub fn metrics_iter(&self) -> impl Iterator<Item = (u32, FontType, GlyphMetrics)> + '_ {
        self.metrics.iter().map(|((codepoint, font), metrics)| (*codepoint, *font, *metrics))
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

pub struct FontAtlas {
    /// R8 coverage data. Backends upload this and may drop it afterwards.
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub sans: fontdue::Font,
    pub mono: fontdue::Font,
    /// Extra fonts tried, in order, for glyphs the primary fonts lack.
    pub fallbacks: Vec<fontdue::Font>,
    pub glyphs: GlyphMap,
}

impl FontAtlas {
    pub fn load_system() -> Self {
        let (sans, mono) = load_system_fonts();
        Self::build(sans, mono, load_fallback_fonts())
    }

    pub fn build(sans: fontdue::Font, mono: fontdue::Font, fallbacks: Vec<fontdue::Font>) -> Self {
        // A larger atlas only pays off when a fallback can actually draw
        // something the primary fonts cannot.
        let charset = unicode_chars();
        let primary_covers = |c: char| sans.has_glyph(c) || mono.has_glyph(c);
        let needs_fallback = fallbacks
            .iter()
            .any(|font| charset.iter().any(|c| !primary_covers(*c) && font.has_glyph(*c)));
        let size = if needs_fallback { ATLAS_SIZE_LARGE } else { ATLAS_SIZE_SMALL };
        let cols = size / CELL_SIZE;
        let mut data = vec![0u8; (size * size) as usize];
        let mut glyphs = GlyphMap { cols, ..Default::default() };
        let max_slots = cols * cols;
        let mut next = 0u32;

        let mut put = |primary: &fontdue::Font, c: char, font_type: FontType, next: &mut u32| {
            if *next >= max_slots || glyphs.slots.contains_key(&(c as u32, font_type)) {
                return;
            }
            // Primary font first, then each fallback in order.
            let mut chosen: Option<(&fontdue::Font, u8)> = if primary.has_glyph(c) {
                Some((primary, 0))
            } else {
                None
            };
            if chosen.is_none() {
                for (index, fallback) in fallbacks.iter().enumerate() {
                    if fallback.has_glyph(c) {
                        chosen = Some((fallback, index as u8 + 1));
                        break;
                    }
                }
            }
            let Some((font, source)) = chosen else { return };
            let slot = *next;
            *next += 1;
            rasterize_into(font, c, slot, cols, size, &mut data);
            let metrics = font.metrics(c, ATLAS_FONT_SIZE);
            glyphs.metrics.insert(
                (c as u32, font_type),
                GlyphMetrics {
                    advance: metrics.advance_width,
                    width: metrics.width as f32,
                    xmin: metrics.bounds.xmin as f32,
                    ymin: metrics.bounds.ymin as f32,
                    height: metrics.height as f32,
                },
            );
            glyphs.slots.insert((c as u32, font_type), slot);
            glyphs.sources.insert((c as u32, font_type), source);
        };

        // ASCII first for both fonts: it is what every UI needs.
        for c in (32u8..127).map(|c| c as char) {
            put(&sans, c, FontType::SansSerif, &mut next);
        }
        for c in (32u8..127).map(|c| c as char) {
            put(&mono, c, FontType::Monospace, &mut next);
        }
        // Then the rest of the supported range.
        for c in &charset {
            put(&sans, *c, FontType::SansSerif, &mut next);
        }
        for c in &charset {
            put(&mono, *c, FontType::Monospace, &mut next);
        }

        // Each fallback font costs its file size in memory for metrics; keep
        // only the ones that supplied glyphs and renumber the sources.
        let used: std::collections::HashSet<u8> =
            glyphs.sources.values().copied().filter(|source| *source > 0).collect();
        let mut remap = std::collections::HashMap::new();
        let mut kept = Vec::new();
        for (index, font) in fallbacks.into_iter().enumerate() {
            let source = index as u8 + 1;
            if used.contains(&source) {
                remap.insert(source, kept.len() as u8 + 1);
                kept.push(font);
            }
        }
        for source in glyphs.sources.values_mut() {
            if *source > 0 {
                *source = remap.get(source).copied().unwrap_or(0);
            }
        }
        let fallbacks = kept;

        Self {
            data,
            width: size,
            height: size,
            sans,
            mono,
            fallbacks,
            glyphs,
        }
    }

    /// Hand the pixel data to a backend and keep only the glyph map/fonts.
    pub fn take_data(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.data)
    }
}

/// Extra fonts tried for glyphs the primary fonts lack (CJK, Arabic, ...).
///
/// Fallback fonts are full font files kept in memory for metrics, so only one
/// face per family is loaded and missing families are skipped silently.
pub fn load_fallback_fonts() -> Vec<fontdue::Font> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let names: Vec<String> = db
        .faces()
        .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
        .collect();
    let has = |candidate: &str| names.iter().any(|name| name.eq_ignore_ascii_case(candidate));
    const CANDIDATES: &[&str] = &[
        // CJK, smaller families first.
        "WenQuanYi Micro Hei",
        "Droid Sans Fallback",
        "Noto Sans CJK JP",
        "Noto Sans CJK SC",
        "Noto Sans JP",
        "Noto Sans SC",
        "Noto Sans KR",
        // Other scripts the primary font may not cover.
        "Noto Sans Arabic",
        "Noto Sans Hebrew",
        "Noto Sans Thai",
        "Noto Sans Devanagari",
        "Noto Sans Armenian",
        "Noto Sans Georgian",
        "Noto Sans Symbols",
        "Noto Sans Symbols2",
        "Symbola",
        // Monochrome UI icons used by wcord.
        "Material Symbols Rounded",

    ];
    let mut fonts = Vec::new();
    let mut loaded: Vec<String> = Vec::new();
    for candidate in CANDIDATES {
        if !has(candidate) {
            continue;
        }
        let query = fontdb::Query {
            families: &[fontdb::Family::Name(candidate)],
            ..Default::default()
        };
        let Some(id) = db.query(&query) else { continue };
        let family = db
            .face(id)
            .and_then(|face| face.families.first().map(|(name, _)| name.clone()))
            .unwrap_or_default();
        if loaded.contains(&family) {
            continue;
        }
        let mut bytes = None;
        db.with_face_data(id, |data, _| bytes = Some(data.to_vec()));
        let Some(bytes) = bytes else { continue };
        if let Ok(font) = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()) {
            loaded.push(family);
            fonts.push(font);
        }
    }
    fonts
}

/// Load the system sans/mono fonts. Generic family names are resolved to
/// real installed families: fontdb defaults to Arial/Courier New, which many
/// Linux systems do not have.
pub fn load_system_fonts() -> (fontdue::Font, fontdue::Font) {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let names: Vec<String> = db
        .faces()
        .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
        .collect();
    let has = |candidate: &str| names.iter().any(|name| name.eq_ignore_ascii_case(candidate));
    if let Some(name) = ["DejaVu Sans", "Liberation Sans", "Noto Sans", "FreeSans", "Ubuntu", "Arial"]
        .iter()
        .find(|candidate| has(candidate))
    {
        db.set_sans_serif_family(*name);
    }
    if let Some(name) = ["DejaVu Sans Mono", "Liberation Mono", "Noto Sans Mono", "JetBrains Mono", "Ubuntu Mono", "Courier New"]
        .iter()
        .find(|candidate| has(candidate))
    {
        db.set_monospace_family(*name);
    }
    if db.query(&fontdb::Query { families: &[fontdb::Family::SansSerif], ..Default::default() }).is_none() {
        let fallback = db.faces().find(|face| !face.monospaced).and_then(|face| face.families.first()).map(|(name, _)| name.clone());
        if let Some(name) = fallback {
            db.set_sans_serif_family(name);
        }
    }
    if db.query(&fontdb::Query { families: &[fontdb::Family::Monospace], ..Default::default() }).is_none() {
        let fallback = db.faces().find(|face| face.monospaced).and_then(|face| face.families.first()).map(|(name, _)| name.clone());
        if let Some(name) = fallback {
            db.set_monospace_family(name);
        }
    }
    let sans_bytes = db
        .query(&fontdb::Query { families: &[fontdb::Family::SansSerif], ..Default::default() })
        .and_then(|id| { let mut data = None; db.with_face_data(id, |d, _| data = Some(d.to_vec())); data })
        .expect("yhandi: failed to find a system Sans-Serif font");
    let mono_bytes = db
        .query(&fontdb::Query { families: &[fontdb::Family::Monospace], ..Default::default() })
        .and_then(|id| { let mut data = None; db.with_face_data(id, |d, _| data = Some(d.to_vec())); data })
        .expect("yhandi: failed to find a system Monospace font");
    let sans = fontdue::Font::from_bytes(sans_bytes, fontdue::FontSettings::default())
        .expect("yhandi: invalid Sans-Serif font");
    let mono = fontdue::Font::from_bytes(mono_bytes, fontdue::FontSettings::default())
        .expect("yhandi: invalid Monospace font");
    (sans, mono)
}

fn rasterize_into(font: &fontdue::Font, c: char, slot: u32, cols: u32, atlas_edge: u32, data: &mut [u8]) {
    let (metrics, bitmap) = font.rasterize(c, ATLAS_FONT_SIZE);
    if metrics.width == 0 || metrics.height == 0 {
        return;
    }
    let col = slot % cols;
    let row = slot / cols;
    // The row stride is the full atlas edge, not cols * CELL_SIZE: the edge
    // is not a multiple of the cell size, so the last column leaves a strip
    // unused and using the packed width would shift every row.
    let atlas_size = atlas_edge;
    let cell_x = (col * CELL_SIZE) as i32;
    let cell_y = (row * CELL_SIZE) as i32;
    let x_offset = ((CELL_SIZE as i32 - metrics.width as i32) / 2).max(0);
    let y_offset = BASELINE_Y as i32 - (metrics.ymin + metrics.height as i32);
    for y in 0..metrics.height {
        let dest_y = cell_y + y as i32 + y_offset;
        if dest_y < cell_y || dest_y >= cell_y + CELL_SIZE as i32 {
            continue;
        }
        for x in 0..metrics.width {
            let dest_x = cell_x + x as i32 + x_offset;
            if dest_x < cell_x || dest_x >= cell_x + CELL_SIZE as i32 {
                continue;
            }
            data[dest_y as usize * atlas_size as usize + dest_x as usize] =
                bitmap[y * metrics.width + x];
        }
    }
}

/// Characters we try to include, in priority order. Scripts come before
/// symbols so that nicknames render even when the atlas runs out of slots.
fn unicode_chars() -> Vec<char> {
    let ranges: &[(u32, u32)] = &[
        (0x00A0, 0x0100), // Latin-1 supplement
        (0x0100, 0x0180), // Latin extended-A
        (0x0370, 0x0400), // Greek
        (0x0400, 0x0460), // Cyrillic
        (0x0590, 0x0600), // Hebrew
        (0x0600, 0x0700), // Arabic
        (0x0700, 0x0750), // Syriac / Arabic supplement
        (0x0900, 0x0980), // Devanagari
        (0x0E00, 0x0E80), // Thai
        (0x0530, 0x0590), // Armenian
        (0x10A0, 0x1100), // Georgian
        (0x3040, 0x3100), // Hiragana + Katakana
        (0x4E00, 0xA000), // CJK unified ideographs (common block)
        (0xAC00, 0xD7A4), // Hangul syllables
        (0x2000, 0x2070), // general punctuation
        (0x20A0, 0x20C0), // currency
        (0x2190, 0x2200), // arrows
        (0x2200, 0x2240), // math operators
        (0x2500, 0x2540), // box drawing
        (0x25A0, 0x25C0), // geometric shapes
        (0x2600, 0x2620), // miscellaneous symbols
        (0x1E00, 0x1E40), // Latin extended additional
    ];
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Material Symbols codepoints used by wcord's buttons (chat, mic,
    // mic_off, headphones, settings, people, emoji, gif, attach, edit,
    // delete, play, stop, react, reply, forum, add).
    for cp in [
        0xe0cb, 0xe31d, 0xe02b, 0xf01f, 0xe8b8, 0xea21, 0xea22, 0xe908, 0xe226,
        0xf097, 0xe92e, 0xe037, 0xe047, 0xe1d3, 0xe15e, 0xe8af, 0xe145,
        0xf0d4, 0xf0bc, 0xe04b, 0xe0e2, 0xe050, 0xe668, 0xe5cd,
        0xf10d, 0xe14d, 0xe935, 0xe707, 0xe8b6, 0xe04b, 0xe04c, 0xe801, 0xe405, 0xe838,
    ] {
        if let Some(c) = char::from_u32(cp) {
            if seen.insert(c) {
                out.push(c);
            }
        }
    }
    // Characters the UI itself uses, always present if the font has them.
    for c in ['♪', '…', '•', '·', '–', '—', '“', '”', '‘', '’', '§', '¶', '★', '☆', '✓', '×', '→', '←'] {
        if seen.insert(c) {
            out.push(c);
        }
    }
    for &(start, end) in ranges {
        for cp in start..end {
            if let Some(c) = char::from_u32(cp) {
                if seen.insert(c) {
                    out.push(c);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_font() -> fontdue::Font {
        load_system_fonts().0
    }

    #[test]
    fn ascii_is_always_present() {
        let font = test_font();
        let atlas = FontAtlas::build(font.clone(), font, Vec::new());
        for c in (32u8..127).map(|c| c as char) {
            assert!(atlas.glyphs.contains(c, FontType::SansSerif), "{c:?} missing");
            assert!(atlas.glyphs.contains(c, FontType::Monospace), "{c:?} missing");
        }
        assert_eq!(atlas.data.len(), (atlas.width * atlas.height) as usize);
    }

    #[test]
    fn cyrillic_is_present() {
        let font = test_font();
        let atlas = FontAtlas::build(font.clone(), font, Vec::new());
        for c in "привет мир".chars().filter(|c| *c != ' ') {
            assert!(atlas.glyphs.contains(c, FontType::SansSerif), "{c:?} missing");
        }
    }

    #[test]
    fn fallback_fonts_supply_missing_glyphs() {
        let (sans, mono) = load_system_fonts();
        // The monospace font lacks many scripts; use the sans font as fallback.
        let Some(c) = unicode_chars().into_iter().find(|c| !mono.has_glyph(*c) && sans.has_glyph(*c)) else {
            panic!("no char missing from mono but present in sans; test needs updating");
        };
        let atlas = FontAtlas::build(mono.clone(), mono, vec![sans]);
        assert!(atlas.glyphs.contains(c, FontType::SansSerif), "{c:?} missing");
        assert_eq!(atlas.glyphs.source(c, FontType::SansSerif), 1, "{c:?} should come from the fallback");
        // Primary glyphs keep source 0.
        assert_eq!(atlas.glyphs.source('A', FontType::SansSerif), 0);
    }

    #[test]
    fn glyph_bitmaps_land_inside_their_cells() {
        let font = test_font();
        let atlas = FontAtlas::build(font.clone(), font.clone(), Vec::new());
        // 'A' is in the first atlas row, 'a' in a later one; the second is
        // what breaks when the row stride differs from the atlas edge.
        for c in ['A', 'a', '~'] {
            let slot = atlas.glyphs.slot(c, FontType::SansSerif).unwrap();
            let (cell_x, cell_y) = atlas.glyphs.cell_origin(slot);
            let (metrics, bitmap) = font.rasterize(c, ATLAS_FONT_SIZE);
            assert!(metrics.width > 0 && metrics.height > 0);
            if c != 'A' {
                assert!(slot / atlas.glyphs.cols > 0, "{c:?} should exercise a later row");
            }
            let x_offset = ((CELL_SIZE as i32 - metrics.width as i32) / 2).max(0);
            let y_offset = BASELINE_Y as i32 - (metrics.ymin + metrics.height as i32);
            for y in 0..metrics.height {
                for x in 0..metrics.width {
                    let expected = bitmap[y * metrics.width + x];
                    if expected == 0 {
                        continue;
                    }
                    let px = cell_x as usize + x + x_offset as usize;
                    let py = cell_y as usize + y + y_offset as usize;
                    let actual = atlas.data[py * atlas.width as usize + px];
                    assert_eq!(actual, expected, "{c:?} pixel ({x},{y})");
                }
            }
        }
    }

    #[test]
    fn cells_do_not_overlap() {
        let font = test_font();
        let atlas = FontAtlas::build(font.clone(), font, Vec::new());
        let a = atlas.glyphs.slot('A', FontType::SansSerif).unwrap();
        let b = atlas.glyphs.slot('B', FontType::SansSerif).unwrap();
        assert_ne!(a, b);
        assert!(atlas.glyphs.cell_origin(a) != atlas.glyphs.cell_origin(b));
    }
}

