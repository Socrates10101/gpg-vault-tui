//! Pure frame functions: (text, tick, seed) → styled segments.
//!
//! Every function here preserves each line's display width, so the layout
//! never jitters while glyphs churn.

use super::glyph::{self, GlyphSet, RAMP_NARROW, hash4, mix, unit};
use crate::editor::char_width;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    Plain,
    Dim,
    Glyph,
    Mid,
    Header,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub kind: CellKind,
    pub text: String,
}

pub type FLine = Vec<Seg>;

/// Visible area: frames stop generating once `max_rows` wrapped rows are filled.
#[derive(Debug, Clone, Copy)]
pub struct View {
    pub width: usize,
    pub max_rows: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct Ctx {
    pub seed: u64,
    pub run: u64,
    /// Absolute tick (drives glyph churn).
    pub tick: u64,
    /// Ticks elapsed in the current phase.
    pub t: u64,
    /// Phase length in ticks.
    pub len: u64,
    pub glyphs: GlyphSet,
}

enum Cell {
    Orig(CellKind),
    Glyph(CellKind, (char, Option<char>)),
    Ramp(usize),
    Blank,
}

struct LineInfo {
    no: usize,
    is_marker: bool,
}

fn push(line: &mut FLine, kind: CellKind, c: char) {
    match line.last_mut() {
        Some(seg) if seg.kind == kind => seg.text.push(c),
        _ => line.push(Seg {
            kind,
            text: c.to_string(),
        }),
    }
}

fn build(
    text: &[char],
    view: View,
    mut f: impl FnMut(usize, usize, char, &LineInfo) -> Cell,
) -> Vec<FLine> {
    let width = view.width.max(1);
    let mut out = Vec::new();
    let mut base = 0;
    let mut rows = 0;
    for (no, line) in text.split(|&c| c == '\n').enumerate() {
        if rows >= view.max_rows {
            break;
        }
        let info = LineInfo {
            no,
            is_marker: line.starts_with(&['-'; 5]),
        };
        let mut fl = FLine::new();
        let mut w_total = 0;
        for (j, &c) in line.iter().enumerate() {
            let w = char_width(c);
            w_total += w;
            if w == 0 || c == ' ' {
                push(&mut fl, CellKind::Plain, c);
                continue;
            }
            match f(base + j, j, c, &info) {
                Cell::Orig(k) => push(&mut fl, k, c),
                Cell::Glyph(k, (a, b)) => {
                    push(&mut fl, k, a);
                    if let Some(b) = b {
                        push(&mut fl, k, b);
                    }
                }
                Cell::Ramp(level) => push(&mut fl, CellKind::Mid, glyph::ramp(w, level)),
                Cell::Blank => {
                    for _ in 0..w {
                        push(&mut fl, CellKind::Plain, ' ');
                    }
                }
            }
        }
        rows += w_total.div_ceil(width).max(1);
        out.push(fl);
        base += line.len() + 1;
    }
    out
}

fn scramble_cell(ctx: &Ctx, idx: usize, c: char, kind: CellKind) -> Cell {
    let h = hash4(ctx.seed, ctx.run, idx as u64, ctx.tick);
    Cell::Glyph(kind, glyph::scramble(ctx.glyphs, char_width(c), h))
}

const RAMP_LEN: usize = RAMP_NARROW.len();

/// Final, settled text. `armored` highlights `-----BEGIN/END` lines.
pub fn settled(text: &[char], view: View, armored: bool) -> Vec<FLine> {
    build(text, view, |_, _, _, info| {
        Cell::Orig(if armored && info.is_marker {
            CellKind::Header
        } else {
            CellKind::Plain
        })
    })
}

/// Encrypt phase 1: plaintext crumbles left to right into churning glyphs.
pub fn encrypt_scramble(src: &[char], view: View, ctx: Ctx) -> Vec<FLine> {
    let p = (ctx.t as f64 / ctx.len.max(1) as f64).min(1.0);
    // Overshoot slightly so the crumble band fully clears the last char.
    let boundary = p * (src.len() as f64 + 3.0);
    build(src, view, |idx, _, c, _| {
        let d = boundary - idx as f64;
        if d >= 3.0 {
            scramble_cell(&ctx, idx, c, CellKind::Glyph)
        } else if d > 0.0 {
            // sparse → dense as the band passes
            let level = RAMP_LEN - 1 - ((d / 3.0) * RAMP_LEN as f64) as usize;
            Cell::Ramp(level)
        } else {
            Cell::Orig(CellKind::Plain)
        }
    })
}

/// Encrypt phase 2: header typewriter, body fades in with per-char jitter.
pub fn encrypt_reveal(target: &[char], view: View, ctx: Ctx) -> Vec<FLine> {
    let len = ctx.len.max(1) as f64;
    let t = ctx.t as f64;
    let header_len = target
        .iter()
        .position(|&c| c == '\n')
        .unwrap_or(target.len());
    let typed = ((t / (0.35 * len)).min(1.0) * header_len as f64).ceil() as usize;
    let fade = (0.3 * len).max(2.0);
    build(target, view, |idx, col, c, info| {
        if info.no == 0 && info.is_marker {
            return if col < typed {
                Cell::Orig(CellKind::Header)
            } else {
                Cell::Blank
            };
        }
        let delay = unit(hash4(ctx.seed, ctx.run, idx as u64, u64::MAX)) * 0.55 * len;
        let tt = t - delay;
        if tt < 0.0 {
            scramble_cell(&ctx, idx, c, CellKind::Glyph)
        } else if tt < fade {
            Cell::Ramp(((tt / fade) * RAMP_LEN as f64) as usize)
        } else if info.is_marker {
            Cell::Orig(CellKind::Header)
        } else {
            Cell::Orig(CellKind::Plain)
        }
    })
}

/// Decrypt phase 1: the armored blob pulses with random glyphs.
pub fn decrypt_scramble(src: &[char], view: View, ctx: Ctx) -> Vec<FLine> {
    build(src, view, |idx, _, c, info| {
        if info.is_marker {
            return Cell::Orig(CellKind::Header);
        }
        let wave = (ctx.tick as f64 * 0.6 - idx as f64 * 0.11).sin();
        let p = 0.30 + 0.22 * wave;
        let h = hash4(ctx.seed, ctx.run, idx as u64, ctx.tick);
        if unit(h) < p {
            Cell::Glyph(
                CellKind::Glyph,
                glyph::scramble(ctx.glyphs, char_width(c), mix(h)),
            )
        } else {
            Cell::Orig(CellKind::Dim)
        }
    })
}

/// Decrypt phase 2: random glyphs flip to plaintext one by one, left to right.
pub fn decrypt_reveal(target: &[char], view: View, ctx: Ctx) -> Vec<FLine> {
    let len = ctx.len.max(1) as f64;
    let t = ctx.t as f64;
    let n = target.len().max(1) as f64;
    let flip = (0.1 * len).max(2.0);
    build(target, view, |idx, _, c, _| {
        let jitter = unit(hash4(ctx.seed, ctx.run, idx as u64, u64::MAX));
        let at = (idx as f64 / n) * 0.75 * len + jitter * 0.15 * len;
        let tt = t - at;
        if tt < 0.0 {
            scramble_cell(&ctx, idx, c, CellKind::Glyph)
        } else if tt < flip {
            Cell::Ramp(((tt / flip) * RAMP_LEN as f64) as usize)
        } else {
            Cell::Orig(CellKind::Plain)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: View = View {
        width: 80,
        max_rows: 1000,
    };

    fn ctx(t: u64, len: u64) -> Ctx {
        Ctx {
            seed: 7,
            run: 1,
            tick: 100 + t,
            t,
            len,
            glyphs: GlyphSet::Kana,
        }
    }

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    fn line_widths(lines: &[FLine]) -> Vec<usize> {
        lines
            .iter()
            .map(|l| l.iter().flat_map(|s| s.text.chars()).map(char_width).sum())
            .collect()
    }

    fn joined(lines: &[FLine]) -> String {
        lines
            .iter()
            .map(|l| l.iter().map(|s| s.text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    const PLAIN: &str = "今日19時に例の場所で\nmeet at 7pm 🙂\n\nend";
    const ARMOR: &str = "-----BEGIN PGP MESSAGE-----\n\nhF4Dvb3YcWSsJcASAQdA\nrMDPDpaQAtEPwwFF\n-----END PGP MESSAGE-----";

    #[test]
    fn every_frame_preserves_line_widths() {
        let plain = chars(PLAIN);
        let armor = chars(ARMOR);
        let pw = line_widths(&settled(&plain, VIEW, false));
        let aw = line_widths(&settled(&armor, VIEW, true));
        for set in [GlyphSet::Kana, GlyphSet::Ascii] {
            for t in 0..=30 {
                let mut c = ctx(t, 30);
                c.glyphs = set;
                assert_eq!(line_widths(&encrypt_scramble(&plain, VIEW, c)), pw);
                assert_eq!(line_widths(&decrypt_reveal(&plain, VIEW, c)), pw);
                assert_eq!(line_widths(&encrypt_reveal(&armor, VIEW, c)), aw);
                assert_eq!(line_widths(&decrypt_scramble(&armor, VIEW, c)), aw);
            }
        }
    }

    #[test]
    fn frames_are_reproducible_for_a_seed() {
        let plain = chars(PLAIN);
        let a = decrypt_reveal(&plain, VIEW, ctx(5, 20));
        let b = decrypt_reveal(&plain, VIEW, ctx(5, 20));
        assert_eq!(a, b);
        let mut other = ctx(5, 20);
        other.seed = 8;
        assert_ne!(joined(&a), joined(&decrypt_reveal(&plain, VIEW, other)));
    }

    #[test]
    fn reveals_end_on_the_real_text() {
        let plain = chars(PLAIN);
        let armor = chars(ARMOR);
        assert_eq!(joined(&decrypt_reveal(&plain, VIEW, ctx(20, 20))), PLAIN);
        assert_eq!(joined(&encrypt_reveal(&armor, VIEW, ctx(30, 30))), ARMOR);
    }

    #[test]
    fn scramble_starts_on_the_real_text_and_ends_fully_scrambled() {
        let plain = chars(PLAIN);
        assert_eq!(joined(&encrypt_scramble(&plain, VIEW, ctx(0, 6))), PLAIN);
        let end = encrypt_scramble(&plain, VIEW, ctx(6, 6));
        let kinds: Vec<CellKind> = end
            .iter()
            .flatten()
            .filter(|s| !s.text.trim().is_empty())
            .map(|s| s.kind)
            .collect();
        assert!(
            kinds
                .iter()
                .all(|&k| k == CellKind::Glyph || k == CellKind::Plain)
        );
        assert!(!joined(&end).contains('今'));
    }

    #[test]
    fn header_types_out_first() {
        let armor = chars(ARMOR);
        let first = encrypt_reveal(&armor, VIEW, ctx(0, 30));
        assert!(joined(&first).starts_with(' '));
        let mid = encrypt_reveal(&armor, VIEW, ctx(6, 30));
        let head: String = mid[0].iter().map(|s| s.text.as_str()).collect();
        assert!(head.starts_with("-----BEGIN"));
        assert!(!head.contains("MESSAGE-----"));
    }

    #[test]
    fn stops_after_visible_rows() {
        let many: Vec<char> = "x\n".repeat(500).chars().collect();
        let v = View {
            width: 10,
            max_rows: 20,
        };
        assert_eq!(settled(&many, v, false).len(), 20);
    }
}
