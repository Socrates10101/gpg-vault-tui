//! Memory hygiene helpers.
//!
//! Best effort only: the buffers that hold plaintext or passphrases are
//! zeroized when they are cleared, grown, or dropped. Intermediate strings
//! created for rendering, and the terminal emulator itself, are out of reach.

use zeroize::Zeroize;

/// A growable `char` buffer that zeroizes its old allocation when it grows
/// and its contents when it is cleared or dropped.
#[derive(Default)]
pub struct SecretChars {
    buf: Vec<char>,
}

impl SecretChars {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn from_text(s: &str) -> Self {
        let mut out = Self::new();
        out.reserve(s.chars().count());
        out.buf.extend(s.chars());
        out
    }

    pub fn as_slice(&self) -> &[char] {
        &self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Make room for `extra` more chars. On reallocation the old buffer is
    /// zeroized instead of being handed back to the allocator with secrets in it.
    pub fn reserve(&mut self, extra: usize) {
        let need = self.buf.len() + extra;
        if need <= self.buf.capacity() {
            return;
        }
        let cap = need.next_power_of_two().max(256);
        let mut fresh = Vec::with_capacity(cap);
        fresh.extend_from_slice(&self.buf);
        self.buf.zeroize();
        self.buf = fresh;
    }

    pub fn insert(&mut self, idx: usize, c: char) {
        self.reserve(1);
        self.buf.insert(idx, c);
    }

    pub fn insert_slice(&mut self, idx: usize, chars: &[char]) {
        self.reserve(chars.len());
        let tail_len = self.buf.len() - idx;
        self.buf.extend_from_slice(chars);
        // Rotate the inserted chars into place without allocating.
        self.buf[idx..].rotate_right(chars.len());
        debug_assert_eq!(self.buf.len() - idx - chars.len(), tail_len);
    }

    pub fn remove(&mut self, idx: usize) -> char {
        let c = self.buf.remove(idx);
        // `Vec::remove` shifts left; zero the now-unused trailing slot.
        let len = self.buf.len();
        // SAFETY-free approach: push a zero char and pop it to overwrite the slot.
        self.buf.push('\0');
        self.buf.truncate(len);
        c
    }

    pub fn clear(&mut self) {
        self.buf.zeroize();
    }

    /// Remove `[start, end)` and return it. The vacated tail is zeroed.
    pub fn remove_range(&mut self, start: usize, end: usize) -> SecretChars {
        let mut out = SecretChars::new();
        out.extend_from_slice(&self.buf[start..end]);
        let len = self.buf.len() - (end - start);
        self.buf.copy_within(end.., start);
        self.buf[len..].fill('\0');
        self.buf.truncate(len);
        out
    }

    pub fn extend_from_slice(&mut self, chars: &[char]) {
        self.reserve(chars.len());
        self.buf.extend_from_slice(chars);
    }

    pub fn set(&mut self, idx: usize, c: char) {
        self.buf[idx] = c;
    }

    /// Render the buffer into a zeroizing UTF-8 string.
    pub fn to_string(&self) -> zeroize::Zeroizing<String> {
        let bytes: usize = self.buf.iter().map(|c| c.len_utf8()).sum();
        let mut s = zeroize::Zeroizing::new(String::with_capacity(bytes));
        s.extend(self.buf.iter());
        s
    }

    pub fn byte_len(&self) -> usize {
        self.buf.iter().map(|c| c.len_utf8()).sum()
    }
}

impl Clone for SecretChars {
    fn clone(&self) -> Self {
        let mut out = SecretChars::new();
        out.extend_from_slice(&self.buf);
        out
    }
}

impl Drop for SecretChars {
    fn drop(&mut self) {
        self.buf.zeroize();
    }
}

impl std::fmt::Debug for SecretChars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretChars(<{} chars redacted>)", self.buf.len())
    }
}

/// Process hardening applied at startup: no core dumps, and on Linux the
/// process is marked non-dumpable (which also blocks same-user ptrace).
pub fn harden_process() {
    // SAFETY: plain libc calls with valid arguments; failure is non-fatal.
    unsafe {
        let rl = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        libc::setrlimit(libc::RLIMIT_CORE, &rl);
        #[cfg(target_os = "linux")]
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_and_remove() {
        let mut s = SecretChars::from_text("ace");
        s.insert(1, 'b');
        s.insert(3, 'd');
        assert_eq!(&*s.to_string(), "abcde");
        assert_eq!(s.remove(0), 'a');
        assert_eq!(&*s.to_string(), "bcde");
        s.insert_slice(2, &['X', 'Y']);
        assert_eq!(&*s.to_string(), "bcXYde");
        s.insert_slice(6, &['!']);
        assert_eq!(&*s.to_string(), "bcXYde!");
    }

    #[test]
    fn grows_past_initial_capacity() {
        let mut s = SecretChars::new();
        for i in 0..2000 {
            s.insert(i, '秘');
        }
        assert_eq!(s.len(), 2000);
        assert_eq!(s.byte_len(), 6000);
        s.clear();
        assert!(s.is_empty());
    }
}
