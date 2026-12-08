//! A small multi-line text editor backed by [`SecretChars`].

use unicode_width::UnicodeWidthChar;

use crate::secret::SecretChars;

/// Hard cap on input size (bytes of UTF-8).
pub const MAX_INPUT_BYTES: usize = 1024 * 1024;

pub fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// One wrapped row: `[start, end)` char range, and whether it is the last row
/// of its logical line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualRow {
    pub start: usize,
    pub end: usize,
    pub last_of_line: bool,
}

#[derive(Debug, Default)]
pub struct Editor {
    buf: SecretChars,
    cursor: usize,
    bytes: usize,
}

impl Editor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn chars(&self) -> &[char] {
        self.buf.as_slice()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn text(&self) -> zeroize::Zeroizing<String> {
        self.buf.to_string()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.cursor = 0;
        self.bytes = 0;
    }

    /// Replace the whole buffer. Returns false if the text was truncated.
    pub fn set_text(&mut self, s: &str) -> bool {
        self.clear();
        self.insert_str(s)
    }

    fn normalize(c: char) -> Option<char> {
        match c {
            '\r' => None,
            '\n' => Some('\n'),
            '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        }
    }

    /// Insert a single char at the cursor. Returns false if the size cap was hit.
    pub fn insert_char(&mut self, c: char) -> bool {
        let Some(c) = Self::normalize(c) else {
            return true;
        };
        if self.bytes + c.len_utf8() > MAX_INPUT_BYTES {
            return false;
        }
        self.buf.insert(self.cursor, c);
        self.cursor += 1;
        self.bytes += c.len_utf8();
        true
    }

    /// Insert pasted text at the cursor (CRLF folded, tabs to spaces).
    /// Returns false if the text was truncated by the size cap.
    pub fn insert_str(&mut self, s: &str) -> bool {
        let mut chars: Vec<char> = Vec::with_capacity(s.len());
        let mut complete = true;
        let mut added = 0;
        // Terminals often deliver pasted newlines as CR: fold CRLF and lone CR to LF.
        let mut src = s.chars().peekable();
        let folded = std::iter::from_fn(|| {
            let c = src.next()?;
            if c == '\r' {
                if src.peek() == Some(&'\n') {
                    src.next();
                }
                return Some('\n');
            }
            Some(c)
        });
        for c in folded.filter_map(Self::normalize) {
            if self.bytes + added + c.len_utf8() > MAX_INPUT_BYTES {
                complete = false;
                break;
            }
            added += c.len_utf8();
            chars.push(c);
        }
        self.buf.insert_slice(self.cursor, &chars);
        self.cursor += chars.len();
        self.bytes += added;
        zeroize::Zeroize::zeroize(&mut chars);
        complete
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn set_cursor(&mut self, idx: usize) {
        self.cursor = idx.min(self.buf.len());
    }

    /// Remove `[start, end)`, put the cursor at `start`, return the removed text.
    pub fn delete_range(&mut self, start: usize, end: usize) -> SecretChars {
        let end = end.min(self.buf.len());
        let start = start.min(end);
        let out = self.buf.remove_range(start, end);
        self.bytes -= out.byte_len();
        self.cursor = start;
        out
    }

    /// Insert `chars` at `idx` (already normalized). Leaves the cursor after
    /// them. Returns false, inserting nothing, if the size cap would be hit.
    pub fn insert_at(&mut self, idx: usize, chars: &[char]) -> bool {
        let add: usize = chars.iter().map(|c| c.len_utf8()).sum();
        if self.bytes + add > MAX_INPUT_BYTES {
            return false;
        }
        let idx = idx.min(self.buf.len());
        self.buf.insert_slice(idx, chars);
        self.bytes += add;
        self.cursor = idx + chars.len();
        true
    }

    /// Overwrite the char at `idx` (same line; `c` must not be a newline).
    pub fn replace_char(&mut self, idx: usize, c: char) -> bool {
        let old = self.buf.as_slice()[idx];
        if self.bytes - old.len_utf8() + c.len_utf8() > MAX_INPUT_BYTES {
            return false;
        }
        self.bytes = self.bytes - old.len_utf8() + c.len_utf8();
        self.buf.set(idx, c);
        true
    }

    /// A copy of the buffer and cursor, for undo.
    pub fn snapshot(&self) -> (SecretChars, usize) {
        (self.buf.clone(), self.cursor)
    }

    pub fn restore(&mut self, text: SecretChars, cursor: usize) {
        self.bytes = text.byte_len();
        self.buf = text;
        self.cursor = cursor.min(self.buf.len());
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            let c = self.buf.remove(self.cursor);
            self.bytes -= c.len_utf8();
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.buf.len() {
            let c = self.buf.remove(self.cursor);
            self.bytes -= c.len_utf8();
        }
    }

    pub fn move_to_start(&mut self) {
        self.cursor = 0;
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.buf.len());
    }

    pub fn line_start(&self, idx: usize) -> usize {
        let b = self.buf.as_slice();
        b[..idx]
            .iter()
            .rposition(|&c| c == '\n')
            .map_or(0, |p| p + 1)
    }

    pub fn line_end(&self, idx: usize) -> usize {
        let b = self.buf.as_slice();
        b[idx..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(b.len(), |p| idx + p)
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start(self.cursor);
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end(self.cursor);
    }

    pub fn col_width(&self, start: usize, idx: usize) -> usize {
        self.buf.as_slice()[start..idx]
            .iter()
            .map(|&c| char_width(c))
            .sum()
    }

    /// Move to the char in `[start, end)` closest to display column `col`.
    pub fn seek_col(&self, start: usize, end: usize, col: usize) -> usize {
        let mut w = 0;
        for i in start..end {
            let cw = char_width(self.buf.as_slice()[i]);
            if w + cw > col {
                return i;
            }
            w += cw;
        }
        end
    }

    pub fn up(&mut self) {
        let start = self.line_start(self.cursor);
        if start == 0 {
            self.cursor = 0;
            return;
        }
        let col = self.col_width(start, self.cursor);
        let prev_start = self.line_start(start - 1);
        self.cursor = self.seek_col(prev_start, start - 1, col);
    }

    pub fn down(&mut self) {
        let end = self.line_end(self.cursor);
        if end == self.buf.len() {
            self.cursor = end;
            return;
        }
        let col = self.col_width(self.line_start(self.cursor), self.cursor);
        let next_end = self.line_end(end + 1);
        self.cursor = self.seek_col(end + 1, next_end, col);
    }

    /// Soft-wrap the buffer to `width` columns.
    pub fn visual_rows(&self, width: usize) -> Vec<VisualRow> {
        wrap_rows(self.buf.as_slice(), width)
    }

    /// Cursor position as (visual row, display column) for the given wrap.
    pub fn cursor_visual(&self, rows: &[VisualRow]) -> (usize, usize) {
        let c = self.cursor;
        for (r, row) in rows.iter().enumerate() {
            if c >= row.start && (c < row.end || (c == row.end && row.last_of_line)) {
                return (r, self.col_width(row.start, c));
            }
        }
        (rows.len().saturating_sub(1), 0)
    }
}

/// Soft-wrap `chars` (with `\n` line breaks) to `width` display columns.
pub fn wrap_rows(chars: &[char], width: usize) -> Vec<VisualRow> {
    let width = width.max(2);
    let mut rows = Vec::new();
    let mut start = 0;
    let mut w = 0;
    for (i, &c) in chars.iter().enumerate() {
        if c == '\n' {
            rows.push(VisualRow {
                start,
                end: i,
                last_of_line: true,
            });
            start = i + 1;
            w = 0;
            continue;
        }
        let cw = char_width(c);
        if w + cw > width && i > start {
            rows.push(VisualRow {
                start,
                end: i,
                last_of_line: false,
            });
            start = i;
            w = 0;
        }
        w += cw;
    }
    rows.push(VisualRow {
        start,
        end: chars.len(),
        last_of_line: true,
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(s: &str) -> Editor {
        let mut e = Editor::new();
        e.insert_str(s);
        e
    }

    #[test]
    fn typing_and_backspace() {
        let mut e = Editor::new();
        for c in "今日19時".chars() {
            e.insert_char(c);
        }
        e.backspace();
        assert_eq!(&*e.text(), "今日19");
        e.left();
        e.left();
        e.delete();
        assert_eq!(&*e.text(), "今日9");
    }

    #[test]
    fn paste_normalizes() {
        let e = ed("a\r\nb\tc\x07\rd\r\re");
        assert_eq!(&*e.text(), "a\nb c\nd\n\ne");
    }

    #[test]
    fn vertical_movement_uses_display_columns() {
        let mut e = ed("日本語\nabcdef");
        // cursor at end of "abcdef" (col 6) -> up lands after 語 (col 6)
        e.up();
        assert_eq!(e.cursor(), 3);
        e.home();
        e.right(); // after 日 (col 2)
        e.down();
        assert_eq!(e.cursor(), 4 + 2);
    }

    #[test]
    fn wrapping_respects_wide_chars() {
        let e = ed("あいうえお");
        let rows = e.visual_rows(5);
        // 2 wide chars per 5-column row
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].start, rows[0].end), (0, 2));
        assert_eq!(e.cursor_visual(&rows), (2, 2));
    }

    #[test]
    fn size_cap() {
        let mut e = Editor::new();
        let big = "x".repeat(MAX_INPUT_BYTES + 10);
        assert!(!e.insert_str(&big));
        assert_eq!(e.text().len(), MAX_INPUT_BYTES);
        assert!(!e.insert_char('y'));
    }
}
