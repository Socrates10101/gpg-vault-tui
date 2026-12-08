//! Seeded hashing and width-preserving glyph tables.

/// SplitMix64 finalizer: a fast, well-mixed stateless hash.
pub fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Deterministic hash of (seed, run, index, tick).
pub fn hash4(seed: u64, run: u64, index: u64, tick: u64) -> u64 {
    mix(seed ^ mix(run ^ mix(index ^ mix(tick))))
}

/// Uniform float in [0, 1) from a hash.
pub fn unit(h: u64) -> f64 {
    (h >> 11) as f64 / (1u64 << 53) as f64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GlyphSet {
    #[default]
    Kana,
    Ascii,
}

const SYMBOLS: &[char] = &[
    '#', '$', '%', '&', '*', '+', '=', '<', '>', '?', '@', '/', '\\', '|', '~', '^', ':', ';', '!',
];
const ASCII_EXTRA: &[char] = &[
    'A', 'F', 'K', 'Q', 'X', 'Z', 'g', 'k', 'q', 'x', 'z', '0', '3', '7', '9',
];
/// Halfwidth katakana ｦ..ﾝ (U+FF66..=U+FF9D), all display width 1.
const HALF_KANA: (u32, u32) = (0xFF66, 0xFF9D);
/// Fullwidth katakana ァ..ヶ (U+30A1..=U+30F6), all display width 2.
const FULL_KANA: (u32, u32) = (0x30A1, 0x30F6);

/// Density ramp used for "fading": dense → sparse.
pub const RAMP_NARROW: &[char] = &['#', '*', '+', '=', '-', ':', '.'];
pub const RAMP_WIDE: &[char] = &['＃', '＊', '＋', '＝', '－', '：', '．'];

fn pick(range: (u32, u32), h: u64) -> char {
    let n = (range.1 - range.0 + 1) as u64;
    char::from_u32(range.0 + (h % n) as u32).unwrap_or('#')
}

fn narrow(set: GlyphSet, h: u64) -> char {
    let sel = h & 0xff;
    let h = h >> 8;
    match set {
        GlyphSet::Kana if sel < 180 => pick(HALF_KANA, h),
        GlyphSet::Kana => SYMBOLS[(h % SYMBOLS.len() as u64) as usize],
        GlyphSet::Ascii if sel < 160 => SYMBOLS[(h % SYMBOLS.len() as u64) as usize],
        GlyphSet::Ascii => ASCII_EXTRA[(h % ASCII_EXTRA.len() as u64) as usize],
    }
}

/// A substitute glyph that occupies exactly `width` columns (1 or 2).
/// Width-2 cells may be filled by a single wide char or two narrow ones.
pub fn scramble(set: GlyphSet, width: usize, h: u64) -> (char, Option<char>) {
    match (width, set) {
        (2, GlyphSet::Kana) => (pick(FULL_KANA, h >> 8), None),
        (2, GlyphSet::Ascii) => (narrow(set, h), Some(narrow(set, mix(h)))),
        _ => (narrow(set, h), None),
    }
}

/// A ramp glyph for `level` (0 = densest) with the given width.
pub fn ramp(width: usize, level: usize) -> char {
    let r = if width == 2 { RAMP_WIDE } else { RAMP_NARROW };
    r[level.min(r.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthChar;

    fn w(c: char) -> usize {
        c.width().unwrap()
    }

    #[test]
    fn glyphs_preserve_width() {
        for set in [GlyphSet::Kana, GlyphSet::Ascii] {
            for h in 0..5000u64 {
                let h = mix(h);
                let (a, b) = scramble(set, 1, h);
                assert_eq!(w(a), 1, "{a:?}");
                assert!(b.is_none());
                let (a, b) = scramble(set, 2, h);
                assert_eq!(w(a) + b.map_or(0, w), 2, "{a:?} {b:?}");
            }
        }
        for l in 0..RAMP_NARROW.len() {
            assert_eq!(w(ramp(1, l)), 1);
            assert_eq!(w(ramp(2, l)), 2);
        }
    }

    #[test]
    fn hash_is_deterministic() {
        assert_eq!(hash4(1, 2, 3, 4), hash4(1, 2, 3, 4));
        assert_ne!(hash4(1, 2, 3, 4), hash4(1, 2, 3, 5));
    }
}
