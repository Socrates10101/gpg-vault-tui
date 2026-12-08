//! Vim-style modal editing for the INPUT pane.
//!
//! Covers the everyday subset: motions (`h j k l w b e W B E 0 ^ $ gg G`),
//! counts, operators `d c y` with motions and doubled (`dd cc yy`), `x X s S
//! D C Y p P r J`, insert commands (`i a I A o O`), undo/redo and charwise /
//! linewise visual mode. Keys this module doesn't use are reported back as
//! unhandled so the app can bind them (`:`, `Space`, `Enter`, `Z`, …).
//!
//! The yank register and the undo history hold input text, so they live in
//! zeroizing buffers, stay inside the app (never the OS clipboard) and are
//! wiped by [`Vim::reset`].

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::editor::Editor;
use crate::secret::SecretChars;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Insert,
    Normal,
    Visual,
    VisualLine,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Insert => "INSERT",
            Mode::Normal => "NORMAL",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "V-LINE",
        }
    }

    pub fn is_visual(self) -> bool {
        matches!(self, Mode::Visual | Mode::VisualLine)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Delete,
    Change,
    Yank,
}

impl Op {
    fn key(self) -> char {
        match self {
            Op::Delete => 'd',
            Op::Change => 'c',
            Op::Yank => 'y',
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    None,
    G,
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

#[derive(Debug, Clone, Copy)]
struct Motion {
    target: usize,
    kind: Kind,
}

/// Messages for the status bar.
pub const MSG_OLDEST: &str = "Already at oldest change";
pub const MSG_NEWEST: &str = "Already at newest change";
pub const MSG_LIMIT: &str = "input is limited to 1 MiB";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The key was consumed. If false, the app may bind it.
    pub handled: bool,
    /// The text changed.
    pub changed: bool,
    pub message: Option<&'static str>,
}

impl Outcome {
    fn done() -> Self {
        Self {
            handled: true,
            ..Self::default()
        }
    }
    fn changed() -> Self {
        Self {
            handled: true,
            changed: true,
            message: None,
        }
    }
    fn msg(m: &'static str) -> Self {
        Self {
            handled: true,
            changed: false,
            message: Some(m),
        }
    }
}

struct Snap {
    text: SecretChars,
    cursor: usize,
}

const MAX_UNDO: usize = 200;
/// Total chars kept across all undo/redo snapshots (4 bytes each).
const MAX_UNDO_CHARS: usize = 8 * 1024 * 1024;

pub struct Vim {
    pub mode: Mode,
    count: Option<usize>,
    /// Operator waiting for a motion, with the count typed before it.
    op: Option<(Op, usize)>,
    pending: Pending,
    anchor: usize,
    reg: SecretChars,
    reg_linewise: bool,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    /// State before the current insert session (None: already recorded).
    insert_snap: Option<Snap>,
}

impl Default for Vim {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Vim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Vim({:?}, <register and history redacted>)", self.mode)
    }
}

// ------------------------------------------------------------ char classes

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\n' || c == '\u{3000}'
}

/// Word class like Vim's: blanks, word chars, punctuation, and separate
/// classes for hiragana / katakana / kanji so Japanese splits sensibly.
fn class(c: char, big: bool) -> u8 {
    if is_blank(c) {
        return 0;
    }
    if big {
        return 1;
    }
    match c {
        'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => 1,
        '\u{3040}'..='\u{309F}' => 3,
        '\u{30A0}'..='\u{30FF}' | '\u{FF66}'..='\u{FF9F}' => 4,
        '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' => 5,
        '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FF65}' => 6,
        c if c.is_alphanumeric() => 1,
        _ => 2,
    }
}

fn next_word_start(b: &[char], mut i: usize, big: bool) -> usize {
    let n = b.len();
    if i >= n {
        return n;
    }
    let c0 = class(b[i], big);
    if c0 != 0 {
        while i < n && class(b[i], big) == c0 {
            i += 1;
        }
    }
    while i < n && class(b[i], big) == 0 {
        i += 1;
    }
    i
}

fn word_end(b: &[char], i: usize, big: bool) -> usize {
    let n = b.len();
    let mut i = i + 1;
    while i < n && class(b[i], big) == 0 {
        i += 1;
    }
    if i >= n {
        return n.saturating_sub(1);
    }
    let c = class(b[i], big);
    while i + 1 < n && class(b[i + 1], big) == c {
        i += 1;
    }
    i
}

fn word_back(b: &[char], i: usize, big: bool) -> usize {
    if i == 0 {
        return 0;
    }
    let mut i = i - 1;
    while i > 0 && class(b[i], big) == 0 {
        i -= 1;
    }
    let c = class(b[i], big);
    while i > 0 && class(b[i - 1], big) == c {
        i -= 1;
    }
    i
}

// ------------------------------------------------------------ line helpers

fn first_non_blank(ed: &Editor, idx: usize) -> usize {
    let b = ed.chars();
    let mut i = ed.line_start(idx);
    let end = ed.line_end(idx);
    while i < end && (b[i] == ' ' || b[i] == '\u{3000}') {
        i += 1;
    }
    i
}

/// Move `n` lines down (or up) keeping the display column. Returns the new
/// position and how many lines were actually moved.
fn vertical(ed: &Editor, idx: usize, n: usize, down: bool) -> (usize, usize) {
    let col = ed.col_width(ed.line_start(idx), idx);
    let mut start = ed.line_start(idx);
    let mut moved = 0;
    while moved < n {
        if down {
            let end = ed.line_end(start);
            if end >= ed.len() {
                break;
            }
            start = end + 1;
        } else {
            if start == 0 {
                break;
            }
            start = ed.line_start(start - 1);
        }
        moved += 1;
    }
    (ed.seek_col(start, ed.line_end(start), col), moved)
}

/// Start of line `n` (1-based), clamped to the last line.
fn line_number(ed: &Editor, n: usize) -> usize {
    let mut start = 0;
    for _ in 1..n.max(1) {
        let end = ed.line_end(start);
        if end >= ed.len() {
            break;
        }
        start = end + 1;
    }
    start
}

/// In NORMAL mode the cursor sits on a char, never after the last one.
fn clamp_normal(ed: &mut Editor) {
    let c = ed.cursor();
    if c > ed.line_start(c) && c == ed.line_end(c) {
        ed.set_cursor(c - 1);
    }
}

fn plain_key(k: &KeyEvent) -> Option<char> {
    match k.code {
        KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => Some(c),
        _ => None,
    }
}

fn ctrl_key(k: &KeyEvent) -> Option<char> {
    match k.code {
        KeyCode::Char(c) if k.modifiers.contains(KeyModifiers::CONTROL) => Some(c),
        _ => None,
    }
}

impl Vim {
    pub fn new() -> Self {
        Self {
            mode: Mode::Insert,
            count: None,
            op: None,
            pending: Pending::None,
            anchor: 0,
            reg: SecretChars::new(),
            reg_linewise: false,
            undo: Vec::new(),
            redo: Vec::new(),
            // The app starts in INSERT on an empty buffer.
            insert_snap: Some(Snap {
                text: SecretChars::new(),
                cursor: 0,
            }),
        }
    }

    /// NORMAL mode with nothing half-typed: app-level keys may apply.
    pub fn is_idle(&self) -> bool {
        self.mode == Mode::Normal
            && self.count.is_none()
            && self.op.is_none()
            && self.pending == Pending::None
    }

    /// Half-typed command, for the status bar (like Vim's `showcmd`).
    pub fn showcmd(&self) -> String {
        let mut s = String::new();
        if let Some((op, n)) = self.op {
            if n > 1 {
                s.push_str(&n.to_string());
            }
            s.push(op.key());
        }
        if let Some(n) = self.count {
            s.push_str(&n.to_string());
        }
        match self.pending {
            Pending::G => s.push('g'),
            Pending::Replace => s.push('r'),
            Pending::None => {}
        }
        s
    }

    /// Forget the register and all history (zeroized) and start in INSERT.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Record the current text as an undo point before an outside change
    /// (e.g. moving OUTPUT into INPUT).
    pub fn checkpoint(&mut self, ed: &Editor) {
        self.end_insert_session(ed);
        self.save_undo(ed);
    }

    /// Switch to INSERT from outside (e.g. a paste in NORMAL mode).
    pub fn enter_insert(&mut self, ed: &Editor) {
        if self.mode != Mode::Insert {
            self.cancel();
            self.mode = Mode::Insert;
            self.begin_insert_session(ed);
        }
    }

    /// Selected char range `[start, end)` in VISUAL modes.
    pub fn selection(&self, ed: &Editor) -> Option<(usize, usize)> {
        let (a, b) = (self.anchor.min(ed.len()), ed.cursor());
        let (lo, hi) = (a.min(b), a.max(b));
        match self.mode {
            Mode::Visual => Some((lo, (hi + 1).min(ed.len()))),
            Mode::VisualLine => Some((ed.line_start(lo), ed.line_end(hi))),
            _ => None,
        }
    }

    fn cancel(&mut self) {
        self.count = None;
        self.op = None;
        self.pending = Pending::None;
    }

    // -------------------------------------------------------------- undo

    fn push_undo(&mut self, snap: Snap) {
        self.undo.push(snap);
        self.redo.clear();
        self.trim_history();
    }

    fn save_undo(&mut self, ed: &Editor) {
        let (text, cursor) = ed.snapshot();
        self.push_undo(Snap { text, cursor });
    }

    fn trim_history(&mut self) {
        let total = |v: &Vec<Snap>| -> usize { v.iter().map(|s| s.text.len()).sum::<usize>() };
        while self.undo.len() > MAX_UNDO
            || (!self.undo.is_empty() && total(&self.undo) + total(&self.redo) > MAX_UNDO_CHARS)
        {
            self.undo.remove(0);
        }
    }

    fn begin_insert_session(&mut self, ed: &Editor) {
        let (text, cursor) = ed.snapshot();
        self.insert_snap = Some(Snap { text, cursor });
    }

    fn end_insert_session(&mut self, ed: &Editor) {
        if let Some(s) = self.insert_snap.take()
            && s.text.as_slice() != ed.chars()
        {
            self.push_undo(s);
        }
    }

    fn undo(&mut self, ed: &mut Editor, n: usize) -> Outcome {
        if self.undo.is_empty() {
            return Outcome::msg(MSG_OLDEST);
        }
        for _ in 0..n {
            let Some(s) = self.undo.pop() else { break };
            let (text, cursor) = ed.snapshot();
            self.redo.push(Snap { text, cursor });
            ed.restore(s.text, s.cursor);
        }
        clamp_normal(ed);
        Outcome::changed()
    }

    fn redo(&mut self, ed: &mut Editor, n: usize) -> Outcome {
        if self.redo.is_empty() {
            return Outcome::msg(MSG_NEWEST);
        }
        for _ in 0..n {
            let Some(s) = self.redo.pop() else { break };
            let (text, cursor) = ed.snapshot();
            self.undo.push(Snap { text, cursor });
            ed.restore(s.text, s.cursor);
        }
        clamp_normal(ed);
        Outcome::changed()
    }

    // ------------------------------------------------------------- entry

    pub fn handle(&mut self, ed: &mut Editor, k: KeyEvent) -> Outcome {
        match self.mode {
            Mode::Insert => self.insert_key(ed, k),
            _ => self.normal_key(ed, k),
        }
    }

    fn insert_key(&mut self, ed: &mut Editor, k: KeyEvent) -> Outcome {
        let limit = |ok: bool| {
            if ok {
                Outcome::changed()
            } else {
                Outcome {
                    handled: true,
                    changed: false,
                    message: Some(MSG_LIMIT),
                }
            }
        };
        if let Some(c) = ctrl_key(&k) {
            return match c {
                'h' => {
                    ed.backspace();
                    Outcome::changed()
                }
                'w' => {
                    let c = ed.cursor();
                    let start = word_back(ed.chars(), c, false).max(ed.line_start(c));
                    let start = if start == c && c > 0 { c - 1 } else { start };
                    ed.delete_range(start, c);
                    Outcome::changed()
                }
                'u' => {
                    let c = ed.cursor();
                    let start = ed.line_start(c);
                    ed.delete_range(if start == c && c > 0 { c - 1 } else { start }, c);
                    Outcome::changed()
                }
                '[' => self.leave_insert(ed),
                _ => Outcome::default(),
            };
        }
        match k.code {
            KeyCode::Esc => self.leave_insert(ed),
            KeyCode::Enter => limit(ed.insert_char('\n')),
            KeyCode::Char(c) => limit(ed.insert_char(c)),
            KeyCode::Backspace => {
                ed.backspace();
                Outcome::changed()
            }
            KeyCode::Delete => {
                ed.delete();
                Outcome::changed()
            }
            KeyCode::Left => {
                ed.left();
                Outcome::done()
            }
            KeyCode::Right => {
                ed.right();
                Outcome::done()
            }
            KeyCode::Up => {
                ed.up();
                Outcome::done()
            }
            KeyCode::Down => {
                ed.down();
                Outcome::done()
            }
            KeyCode::Home => {
                ed.home();
                Outcome::done()
            }
            KeyCode::End => {
                ed.end();
                Outcome::done()
            }
            _ => Outcome::default(),
        }
    }

    fn leave_insert(&mut self, ed: &mut Editor) -> Outcome {
        self.end_insert_session(ed);
        self.mode = Mode::Normal;
        let c = ed.cursor();
        if c > ed.line_start(c) {
            ed.set_cursor(c - 1);
        }
        Outcome::done()
    }

    fn start_insert(&mut self, ed: &Editor, recorded: bool) -> Outcome {
        self.mode = Mode::Insert;
        if recorded {
            self.insert_snap = None;
        } else {
            self.begin_insert_session(ed);
        }
        Outcome::done()
    }

    // ------------------------------------------------------------ motions

    /// Resolve a motion. `given`: a count was typed. `op`: target of an operator.
    fn motion(
        &self,
        ed: &Editor,
        key: char,
        n: usize,
        given: bool,
        op: Option<Op>,
    ) -> Option<Motion> {
        let b = ed.chars();
        let cur = ed.cursor();
        let ls = ed.line_start(cur);
        let le = ed.line_end(cur);
        let excl = |target| {
            Some(Motion {
                target,
                kind: Kind::Exclusive,
            })
        };
        let linewise_if_op = if op.is_some() {
            Kind::Linewise
        } else {
            Kind::Exclusive
        };
        match key {
            'h' => excl(cur.saturating_sub(n).max(ls)),
            'l' | ' ' if key == 'l' || op.is_some() => {
                let max = if op.is_some() {
                    le
                } else {
                    le.saturating_sub(1).max(ls)
                };
                excl((cur + n).min(max))
            }
            'j' | 'k' => {
                let (target, moved) = vertical(ed, cur, n, key == 'j');
                if op.is_some() && moved == 0 {
                    return None;
                }
                Some(Motion {
                    target,
                    kind: linewise_if_op,
                })
            }
            'w' | 'W' => {
                let big = key == 'W';
                if op == Some(Op::Change) && cur < b.len() && !is_blank(b[cur]) {
                    // `cw` on a word acts like `ce`.
                    let mut e = cur;
                    for i in 0..n {
                        let at_end = e + 1 >= b.len() || class(b[e + 1], big) != class(b[e], big);
                        if !(i == 0 && at_end) {
                            e = word_end(b, e, big);
                        }
                    }
                    return Some(Motion {
                        target: e,
                        kind: Kind::Inclusive,
                    });
                }
                let mut t = cur;
                for _ in 0..n {
                    t = next_word_start(b, t, big);
                }
                // An operator stops at the end of the start line.
                if op.is_some() && cur < t && b[cur..t].contains(&'\n') {
                    t = le;
                }
                if op.is_none() && t >= b.len() {
                    t = b.len().saturating_sub(1);
                }
                excl(t)
            }
            'b' | 'B' => {
                let mut t = cur;
                for _ in 0..n {
                    t = word_back(b, t, key == 'B');
                }
                excl(t)
            }
            'e' | 'E' => {
                let mut t = cur;
                for _ in 0..n {
                    t = word_end(b, t, key == 'E');
                }
                Some(Motion {
                    target: t,
                    kind: Kind::Inclusive,
                })
            }
            '0' => excl(ls),
            '^' => excl(first_non_blank(ed, cur)),
            '$' => {
                let (p, _) = vertical(ed, cur, n - 1, true);
                let (s, e) = (ed.line_start(p), ed.line_end(p));
                if e > s {
                    Some(Motion {
                        target: e - 1,
                        kind: Kind::Inclusive,
                    })
                } else {
                    excl(s)
                }
            }
            'G' | 'g' => {
                // 'g' stands for `gg`: first line unless a count is given.
                let line = match (given, key) {
                    (true, _) => n,
                    (false, 'g') => 1,
                    (false, _) => usize::MAX,
                };
                let s = line_number(ed, line);
                Some(Motion {
                    target: first_non_blank(ed, s),
                    kind: linewise_if_op,
                })
            }
            _ => None,
        }
    }

    fn key_char(k: &KeyEvent) -> Option<char> {
        Some(match k.code {
            KeyCode::Left | KeyCode::Backspace => 'h',
            KeyCode::Right => 'l',
            KeyCode::Up => 'k',
            KeyCode::Down => 'j',
            KeyCode::Home => '0',
            KeyCode::End => '$',
            _ => return plain_key(k),
        })
    }

    // ------------------------------------------------------------- NORMAL

    fn normal_key(&mut self, ed: &mut Editor, k: KeyEvent) -> Outcome {
        if k.code == KeyCode::Esc {
            let was_idle = self.is_idle();
            self.cancel();
            if self.mode.is_visual() {
                self.mode = Mode::Normal;
                return Outcome::done();
            }
            return Outcome {
                handled: !was_idle,
                ..Outcome::default()
            };
        }
        if let Some(c) = ctrl_key(&k) {
            let n = self.count.take().unwrap_or(1);
            self.cancel();
            return match c {
                'r' if self.mode == Mode::Normal => self.redo(ed, n),
                _ => Outcome::default(),
            };
        }
        let Some(key) = Self::key_char(&k) else {
            self.cancel();
            return Outcome::default();
        };

        match self.pending {
            Pending::Replace => {
                self.pending = Pending::None;
                let n = self.count.take().unwrap_or(1);
                return match k.code {
                    KeyCode::Char(c) => self.replace(ed, c, n),
                    _ => Outcome::done(),
                };
            }
            Pending::G => {
                self.pending = Pending::None;
                if key != 'g' {
                    self.cancel();
                    return Outcome::done();
                }
                return self.apply_motion(ed, 'g');
            }
            Pending::None => {}
        }

        // Counts. A leading 0 is the motion.
        if let Some(d) = key.to_digit(10)
            && (d != 0 || self.count.is_some())
            && matches!(k.code, KeyCode::Char(_))
        {
            let n = self
                .count
                .unwrap_or(0)
                .saturating_mul(10)
                .saturating_add(d as usize);
            self.count = Some(n.min(99_999));
            return Outcome::done();
        }

        if key == 'g' {
            self.pending = Pending::G;
            return Outcome::done();
        }

        if self.mode.is_visual() {
            return self.visual_key(ed, key);
        }

        // Operator pending: doubled operator, or a motion.
        if let Some((op, _)) = self.op {
            if key == op.key() {
                let (_, n1) = self.op.take().unwrap_or((op, 1));
                let n = n1 * self.count.take().unwrap_or(1);
                let (target, _) = vertical(ed, ed.cursor(), n - 1, true);
                let m = Motion {
                    target,
                    kind: Kind::Linewise,
                };
                return self.operate(ed, op, m);
            }
            return self.apply_motion(ed, key);
        }

        let given = self.count.is_some();
        let n = self.count.take().unwrap_or(1);
        let line = |ed: &Editor| (ed.line_start(ed.cursor()), ed.line_end(ed.cursor()));
        match key {
            'd' | 'c' | 'y' => {
                let op = match key {
                    'd' => Op::Delete,
                    'c' => Op::Change,
                    _ => Op::Yank,
                };
                self.op = Some((op, n));
                Outcome::done()
            }
            'x' | 'X' | 's' => {
                let (op, m) = match key {
                    'x' => (Op::Delete, 'l'),
                    'X' => (Op::Delete, 'h'),
                    _ => (Op::Change, 'l'),
                };
                self.op = Some((op, 1));
                self.count = Some(n);
                self.apply_motion(ed, m)
            }
            'D' | 'C' => {
                self.op = Some((if key == 'D' { Op::Delete } else { Op::Change }, 1));
                self.count = Some(n);
                self.apply_motion(ed, '$')
            }
            'S' | 'Y' => {
                let op = if key == 'S' { Op::Change } else { Op::Yank };
                let (target, _) = vertical(ed, ed.cursor(), n - 1, true);
                self.operate(
                    ed,
                    op,
                    Motion {
                        target,
                        kind: Kind::Linewise,
                    },
                )
            }
            'p' | 'P' => self.put(ed, key == 'p', n),
            'r' => {
                self.pending = Pending::Replace;
                self.count = Some(n);
                Outcome::done()
            }
            'J' => self.join(ed, n.max(2) - 1),
            'u' => self.undo(ed, n),
            'i' => self.start_insert(ed, false),
            'a' => {
                let (s, e) = line(ed);
                if e > s {
                    ed.set_cursor(ed.cursor() + 1);
                }
                self.start_insert(ed, false)
            }
            'I' => {
                ed.set_cursor(first_non_blank(ed, ed.cursor()));
                self.start_insert(ed, false)
            }
            'A' => {
                ed.set_cursor(line(ed).1);
                self.start_insert(ed, false)
            }
            'o' | 'O' => {
                self.save_undo(ed);
                let (s, e) = line(ed);
                let at = if key == 'o' { e } else { s };
                if !ed.insert_at(at, &['\n']) {
                    self.undo.pop();
                    return Outcome::msg(MSG_LIMIT);
                }
                if key == 'O' {
                    ed.set_cursor(at);
                }
                self.start_insert(ed, true);
                Outcome::changed()
            }
            'v' | 'V' => {
                self.anchor = ed.cursor();
                self.mode = if key == 'v' {
                    Mode::Visual
                } else {
                    Mode::VisualLine
                };
                Outcome::done()
            }
            _ => {
                self.count = given.then_some(n);
                match self.motion(ed, key, n, given, None) {
                    Some(m) => {
                        self.count = None;
                        ed.set_cursor(m.target);
                        clamp_normal(ed);
                        Outcome::done()
                    }
                    None => {
                        self.cancel();
                        Outcome::default()
                    }
                }
            }
        }
    }

    /// A motion key typed after an operator, in VISUAL mode, or plain.
    fn apply_motion(&mut self, ed: &mut Editor, key: char) -> Outcome {
        let given = self.count.is_some() || self.op.is_some_and(|(_, n)| n > 1);
        let op = self.op.take();
        let n = op.map_or(1, |(_, n)| n) * self.count.take().unwrap_or(1);
        let Some(m) = self.motion(ed, key, n, given, op.map(|(o, _)| o)) else {
            self.cancel();
            // Not a motion: an operator is just cancelled.
            return if op.is_some() {
                Outcome::done()
            } else {
                Outcome::default()
            };
        };
        match op {
            Some((o, _)) => self.operate(ed, o, m),
            None => {
                ed.set_cursor(m.target);
                if !self.mode.is_visual() || m.target >= ed.len() {
                    clamp_normal(ed);
                }
                Outcome::done()
            }
        }
    }

    /// Range for an operator from the cursor to a motion target.
    fn range(ed: &Editor, m: Motion) -> (usize, usize, bool) {
        let cur = ed.cursor();
        let (lo, hi) = (cur.min(m.target), cur.max(m.target));
        match m.kind {
            Kind::Exclusive => (lo, hi, false),
            Kind::Inclusive => (lo, (hi + 1).min(ed.len()), false),
            Kind::Linewise => (ed.line_start(lo), ed.line_end(hi), true),
        }
    }

    fn operate(&mut self, ed: &mut Editor, op: Op, m: Motion) -> Outcome {
        let (s, e, linewise) = Self::range(ed, m);
        self.apply_op(ed, op, s, e, linewise)
    }

    /// Run `op` on `[s, e)`. For linewise ranges `e` is the end of the last
    /// line (before its newline).
    fn apply_op(&mut self, ed: &mut Editor, op: Op, s: usize, e: usize, linewise: bool) -> Outcome {
        self.cancel();
        self.mode = Mode::Normal;
        self.reg.clear();
        self.reg.extend_from_slice(&ed.chars()[s..e]);
        if linewise {
            self.reg.extend_from_slice(&['\n']);
        }
        self.reg_linewise = linewise;
        match op {
            Op::Yank => {
                if !linewise {
                    ed.set_cursor(s);
                } else if ed.line_start(ed.cursor()) != s {
                    ed.set_cursor(first_non_blank(ed, s));
                }
                clamp_normal(ed);
                Outcome::done()
            }
            Op::Delete => {
                if s == e && !linewise {
                    return Outcome::done();
                }
                self.save_undo(ed);
                if linewise {
                    let (mut ds, mut de) = (s, e);
                    if de < ed.len() {
                        de += 1;
                    } else {
                        ds = ds.saturating_sub(1);
                    }
                    ed.delete_range(ds, de);
                    let at = ed.cursor().min(ed.len());
                    let at = if ds < s { ed.line_start(at) } else { at };
                    ed.set_cursor(first_non_blank(ed, at));
                } else {
                    ed.delete_range(s, e);
                }
                clamp_normal(ed);
                Outcome::changed()
            }
            Op::Change => {
                self.save_undo(ed);
                ed.delete_range(s, e);
                self.start_insert(ed, true);
                Outcome::changed()
            }
        }
    }

    fn put(&mut self, ed: &mut Editor, after: bool, n: usize) -> Outcome {
        if self.reg.is_empty() {
            return Outcome::done();
        }
        let mut text = SecretChars::new();
        for _ in 0..n {
            text.extend_from_slice(self.reg.as_slice());
        }
        self.save_undo(ed);
        let cur = ed.cursor();
        let ok = if self.reg_linewise {
            let body = &text.as_slice()[..text.len() - 1]; // without the last newline
            if after {
                let e = ed.line_end(cur);
                let mut ins = SecretChars::new();
                ins.extend_from_slice(&['\n']);
                ins.extend_from_slice(body);
                let ok = ed.insert_at(e, ins.as_slice());
                ed.set_cursor(e + 1);
                ok
            } else {
                let s = ed.line_start(cur);
                let ok = ed.insert_at(s, text.as_slice());
                ed.set_cursor(s);
                ok
            }
        } else {
            let at = if after && ed.line_end(cur) > cur {
                cur + 1
            } else {
                cur
            };
            let ok = ed.insert_at(at, text.as_slice());
            ed.set_cursor((at + text.len()).saturating_sub(1));
            ok
        };
        if !ok {
            self.undo.pop();
            return Outcome::msg(MSG_LIMIT);
        }
        if self.reg_linewise {
            ed.set_cursor(first_non_blank(ed, ed.cursor()));
        }
        clamp_normal(ed);
        Outcome::changed()
    }

    fn replace(&mut self, ed: &mut Editor, c: char, n: usize) -> Outcome {
        let cur = ed.cursor();
        if c == '\n' || c.is_control() || cur + n > ed.line_end(cur) {
            return Outcome::done();
        }
        self.save_undo(ed);
        for i in cur..cur + n {
            if !ed.replace_char(i, c) {
                return Outcome::msg(MSG_LIMIT);
            }
        }
        ed.set_cursor(cur + n - 1);
        Outcome::changed()
    }

    /// `J`: join `n` following lines onto the current one.
    fn join(&mut self, ed: &mut Editor, n: usize) -> Outcome {
        let mut saved = false;
        for _ in 0..n {
            let e = ed.line_end(ed.cursor());
            if e >= ed.len() {
                break;
            }
            if !saved {
                self.save_undo(ed);
                saved = true;
            }
            let b = ed.chars();
            let mut next = e + 1;
            while next < b.len() && b[next] == ' ' {
                next += 1;
            }
            let next_empty = next >= b.len() || b[next] == '\n';
            let ends_blank = e > ed.line_start(e) && b[e - 1] == ' ';
            ed.delete_range(e, next);
            if !next_empty && !ends_blank && e > ed.line_start(e) {
                ed.insert_at(e, &[' ']);
            }
            ed.set_cursor(e);
        }
        clamp_normal(ed);
        if saved {
            Outcome::changed()
        } else {
            Outcome::done()
        }
    }

    // ------------------------------------------------------------- VISUAL

    fn visual_key(&mut self, ed: &mut Editor, key: char) -> Outcome {
        let op = match key {
            'd' | 'x' | 'X' | 'D' => Some(Op::Delete),
            'c' | 's' | 'S' | 'C' => Some(Op::Change),
            'y' | 'Y' => Some(Op::Yank),
            _ => None,
        };
        if let Some(op) = op {
            let (lo, hi) = {
                let (a, c) = (self.anchor.min(ed.len()), ed.cursor());
                (a.min(c), a.max(c))
            };
            let linewise =
                self.mode == Mode::VisualLine || matches!(key, 'X' | 'D' | 'S' | 'C' | 'Y');
            let (s, e) = if linewise {
                (ed.line_start(lo), ed.line_end(hi))
            } else {
                (lo, (hi + 1).min(ed.len()))
            };
            if op == Op::Yank {
                ed.set_cursor(lo);
            }
            return self.apply_op(ed, op, s, e, linewise);
        }
        match key {
            'v' | 'V' => {
                let m = if key == 'v' {
                    Mode::Visual
                } else {
                    Mode::VisualLine
                };
                self.mode = if self.mode == m { Mode::Normal } else { m };
                self.cancel();
                if self.mode == Mode::Normal {
                    clamp_normal(ed);
                }
                Outcome::done()
            }
            'o' => {
                let c = ed.cursor();
                ed.set_cursor(self.anchor);
                self.anchor = c;
                Outcome::done()
            }
            ':' => {
                // Leave VISUAL; the app opens the command line.
                self.cancel();
                self.mode = Mode::Normal;
                clamp_normal(ed);
                Outcome::default()
            }
            _ => self.apply_motion(ed, key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed keys written as `ihello<Esc>dd<C-r>`; returns the vim state.
    fn feed(v: &mut Vim, ed: &mut Editor, keys: &str) -> Outcome {
        let mut out = Outcome::default();
        let mut rest = keys;
        while let Some(c) = rest.chars().next() {
            let (ev, len) = if c == '<' {
                let end = rest.find('>').expect("unclosed <");
                let name = &rest[1..end];
                let ev = match name {
                    "Esc" => KeyEvent::from(KeyCode::Esc),
                    "CR" => KeyEvent::from(KeyCode::Enter),
                    "BS" => KeyEvent::from(KeyCode::Backspace),
                    "Up" => KeyEvent::from(KeyCode::Up),
                    "Down" => KeyEvent::from(KeyCode::Down),
                    "lt" => KeyEvent::from(KeyCode::Char('<')),
                    n if n.starts_with("C-") => KeyEvent::new(
                        KeyCode::Char(n.chars().nth(2).unwrap()),
                        KeyModifiers::CONTROL,
                    ),
                    n => panic!("unknown key <{n}>"),
                };
                (ev, end + 1)
            } else {
                (KeyEvent::from(KeyCode::Char(c)), c.len_utf8())
            };
            out = v.handle(ed, ev);
            rest = &rest[len..];
        }
        out
    }

    /// Start in NORMAL with `text` and the cursor at `cur`.
    fn setup(text: &str, cur: usize) -> (Vim, Editor) {
        let mut ed = Editor::new();
        ed.insert_str(text);
        ed.set_cursor(cur);
        let mut v = Vim::new();
        v.insert_snap = None;
        v.mode = Mode::Normal;
        (v, ed)
    }

    fn check(text: &str, cur: usize, keys: &str, want: &str, want_cur: usize) {
        let (mut v, mut ed) = setup(text, cur);
        feed(&mut v, &mut ed, keys);
        assert_eq!(
            (ed.text().as_str(), ed.cursor()),
            (want, want_cur),
            "{text:?} @{cur} + {keys}"
        );
    }

    #[test]
    fn motions() {
        let (mut v, mut ed) = setup("foo bar.baz\n  qux", 0);
        let mut at = |keys: &str| {
            feed(&mut v, &mut ed, keys);
            ed.cursor()
        };
        assert_eq!(at("w"), 4);
        assert_eq!(at("w"), 7); // punctuation is its own word
        assert_eq!(at("W"), 14); // across the line break, to "qux"
        assert_eq!(at("b"), 8);
        assert_eq!(at("B"), 4);
        assert_eq!(at("e"), 6);
        assert_eq!(at("$"), 10);
        assert_eq!(at("0"), 0);
        assert_eq!(at("j"), 12);
        assert_eq!(at("^"), 14);
        assert_eq!(at("gg"), 0);
        assert_eq!(at("G"), 14);
        assert_eq!(at("1G"), 0);
        assert_eq!(at("2w"), 7);
        assert_eq!(at("l"), 8);
        assert_eq!(at("10l"), 10); // stays on the last char
        assert_eq!(at("3h"), 7);
    }

    #[test]
    fn japanese_words_split_by_script() {
        let (mut v, mut ed) = setup("日本語のテキスト", 0);
        feed(&mut v, &mut ed, "w");
        assert_eq!(ed.cursor(), 3);
        feed(&mut v, &mut ed, "w");
        assert_eq!(ed.cursor(), 4);
        feed(&mut v, &mut ed, "e");
        assert_eq!(ed.cursor(), 7);
    }

    #[test]
    fn delete_change_yank() {
        check("hello world", 0, "dw", "world", 0);
        check("hello world", 0, "de", " world", 0);
        check("hello world", 0, "d2w", "", 0);
        check("hello world", 6, "d0", "world", 0);
        check("hello world", 3, "D", "hel", 2);
        check("hello world", 0, "3x", "lo world", 0);
        check("hello", 4, "X", "helo", 3);
        check("foo bar\nbaz", 4, "dw", "foo \nbaz", 3); // stops at line end
        check("hello world", 0, "cwbye<Esc>", "bye world", 2);
        check("hello world", 6, "Cthere<Esc>", "hello there", 10);
        check("hello", 0, "sj<Esc>", "jello", 0);
        check("abc", 0, "x<Esc>", "bc", 0);
        check("abc", 0, "d<Esc>x", "bc", 0); // Esc cancels the operator
        check("abc", 0, "dz", "abc", 0); // unknown motion cancels
    }

    #[test]
    fn linewise() {
        check("one\ntwo\nthree", 4, "dd", "one\nthree", 4);
        check("one\ntwo\nthree", 9, "dd", "one\ntwo", 4); // last line
        check("one\ntwo\nthree", 0, "2dd", "three", 0);
        check("one\ntwo\nthree", 4, "dj", "one", 0);
        check("one\ntwo\nthree", 4, "dk", "three", 0);
        check("one\ntwo\nthree", 0, "dG", "", 0);
        check("one\ntwo", 0, "yyp", "one\none\ntwo", 4);
        check("one\ntwo", 4, "yyP", "one\ntwo\ntwo", 4);
        check("one\ntwo", 4, "yyp", "one\ntwo\ntwo", 8);
        check("  one\ntwo", 6, "ccx<Esc>", "  one\nx", 6);
        check("one\ntwo", 0, "Yjp", "one\ntwo\none", 8);
        check("one\ntwo", 4, "dj", "one\ntwo", 4); // no line below: nothing
    }

    #[test]
    fn put_charwise() {
        check("hello world", 0, "ywP", "hello hello world", 5);
        check("ab", 0, "xp", "ba", 1);
        check("ab", 0, "x3p", "baaa", 3);
    }

    #[test]
    fn insert_commands() {
        check("abc", 1, "iX<Esc>", "aXbc", 1);
        check("abc", 1, "aX<Esc>", "abXc", 2);
        check("  abc", 4, "IX<Esc>", "  Xabc", 2);
        check("abc", 0, "AX<Esc>", "abcX", 3);
        check("abc\ndef", 0, "oX<Esc>", "abc\nX\ndef", 4);
        check("abc\ndef", 4, "OX<Esc>", "abc\nX\ndef", 4);
        check("", 0, "ihello<C-w>x<Esc>", "x", 0);
        check("ab cd", 5, "A<C-u>z<Esc>", "z", 0);
    }

    #[test]
    fn replace_and_join() {
        check("abcd", 1, "rx", "axcd", 1);
        check("abcd", 1, "3rx", "axxx", 3);
        check("abcd", 2, "5rx", "abcd", 2); // not enough chars: nothing
        check("one\n  two\nthree", 0, "J", "one two\nthree", 3);
        check("one\n  two\nthree", 0, "3J", "one two three", 7);
        check("one\n\ntwo", 0, "J", "one\ntwo", 2);
    }

    #[test]
    fn undo_redo() {
        let (mut v, mut ed) = setup("one\ntwo", 0);
        feed(&mut v, &mut ed, "ddx");
        assert_eq!(&*ed.text(), "wo");
        feed(&mut v, &mut ed, "u");
        assert_eq!(&*ed.text(), "two");
        feed(&mut v, &mut ed, "u");
        assert_eq!(&*ed.text(), "one\ntwo");
        assert_eq!(feed(&mut v, &mut ed, "u").message, Some(MSG_OLDEST));
        feed(&mut v, &mut ed, "<C-r><C-r>");
        assert_eq!(&*ed.text(), "wo");
        assert_eq!(feed(&mut v, &mut ed, "<C-r>").message, Some(MSG_NEWEST));
        // a whole insert session is one change, `cw…` included
        feed(&mut v, &mut ed, "Aabc<Esc>0cwX<Esc>");
        assert_eq!(&*ed.text(), "X");
        feed(&mut v, &mut ed, "u");
        assert_eq!(&*ed.text(), "woabc");
        feed(&mut v, &mut ed, "u");
        assert_eq!(&*ed.text(), "wo");
    }

    #[test]
    fn first_insert_session_is_undoable() {
        let mut v = Vim::new();
        let mut ed = Editor::new();
        feed(&mut v, &mut ed, "hello<Esc>");
        assert_eq!((v.mode, ed.cursor()), (Mode::Normal, 4));
        feed(&mut v, &mut ed, "u");
        assert!(ed.is_empty());
    }

    #[test]
    fn visual() {
        check("hello world", 0, "ved", " world", 0);
        check("hello world", 6, "vbd", "orld", 0);
        check("one\ntwo\nthree", 0, "Vjd", "three", 0);
        check("one\ntwo\nthree", 4, "vjd", "one\nhree", 4);
        check("hello world", 0, "veyP", "hellohello world", 4);
        check("hello", 0, "vlcX<Esc>", "Xllo", 0);
        check("one\ntwo", 0, "vjD", "", 0); // D is linewise in VISUAL
        let (mut v, mut ed) = setup("abc", 0);
        feed(&mut v, &mut ed, "vl");
        assert_eq!(v.selection(&ed), Some((0, 2)));
        feed(&mut v, &mut ed, "o");
        assert_eq!(ed.cursor(), 0);
        feed(&mut v, &mut ed, "V");
        assert_eq!(v.mode, Mode::VisualLine);
        feed(&mut v, &mut ed, "<Esc>");
        assert_eq!(v.mode, Mode::Normal);
    }

    #[test]
    fn app_keys_are_left_alone() {
        let (mut v, mut ed) = setup("abc", 0);
        for k in [
            KeyCode::Char(':'),
            KeyCode::Char(' '),
            KeyCode::Enter,
            KeyCode::Char('Z'),
            KeyCode::Tab,
        ] {
            assert!(!v.handle(&mut ed, KeyEvent::from(k)).handled, "{k:?}");
        }
        // but Space after an operator is a motion (`d<Space>` = `dl`)
        feed(&mut v, &mut ed, "d ");
        assert_eq!(&*ed.text(), "bc");
        // a count is dropped when the next key isn't a vim key
        feed(&mut v, &mut ed, "3");
        assert!(!v.is_idle());
        assert_eq!(v.showcmd(), "3");
        assert!(!v.handle(&mut ed, KeyEvent::from(KeyCode::Enter)).handled);
        assert!(v.is_idle());
    }

    #[test]
    fn reset_wipes_register_and_history() {
        let (mut v, mut ed) = setup("secret", 0);
        feed(&mut v, &mut ed, "yyx");
        v.reset();
        assert!(v.reg.is_empty() && v.undo.is_empty());
        assert_eq!(v.mode, Mode::Insert);
    }
}
