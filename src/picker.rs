//! fzf-style recipient picker state.

use std::collections::BTreeSet;

use crate::gpg::Key;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerResult {
    Pending,
    Confirm(Vec<Key>),
    Cancel,
}

#[derive(Debug, Clone)]
pub struct Picker {
    pub keys: Vec<Key>,
    pub filter: String,
    pub cursor: usize,
    pub selected: BTreeSet<String>,
}

impl Picker {
    /// `keys` is the full keyring; only listable keys are shown.
    pub fn new(keys: &[Key], preselected: &[String]) -> Self {
        let keys: Vec<Key> = keys.iter().filter(|k| k.listable()).cloned().collect();
        let selected = preselected
            .iter()
            .filter(|f| keys.iter().any(|k| &k.fpr == *f && k.usable()))
            .cloned()
            .collect();
        let mut p = Self {
            keys,
            filter: String::new(),
            cursor: 0,
            selected,
        };
        p.clamp();
        p
    }

    /// Indices into `keys` that match the filter.
    pub fn visible(&self) -> Vec<usize> {
        (0..self.keys.len())
            .filter(|&i| self.keys[i].matches(&self.filter))
            .collect()
    }

    fn clamp(&mut self) {
        let n = self.visible().len();
        self.cursor = self.cursor.min(n.saturating_sub(1));
    }

    pub fn up(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn down(&mut self) {
        self.cursor += 1;
        self.clamp();
    }

    pub fn type_char(&mut self, c: char) {
        self.filter.push(c);
        self.cursor = 0;
        self.clamp();
    }

    pub fn backspace(&mut self) {
        self.filter.pop();
        self.clamp();
    }

    fn current(&self) -> Option<&Key> {
        self.visible().get(self.cursor).map(|&i| &self.keys[i])
    }

    pub fn toggle(&mut self) {
        let Some(k) = self.current() else { return };
        if !k.usable() {
            return;
        }
        let fpr = k.fpr.clone();
        if !self.selected.remove(&fpr) {
            self.selected.insert(fpr);
        }
    }

    /// Enter: confirm the selection, or the highlighted key if none selected.
    pub fn confirm(&self) -> PickerResult {
        if self.selected.is_empty() {
            return match self.current() {
                Some(k) if k.usable() => PickerResult::Confirm(vec![k.clone()]),
                _ => PickerResult::Pending,
            };
        }
        PickerResult::Confirm(
            self.keys
                .iter()
                .filter(|k| self.selected.contains(&k.fpr))
                .cloned()
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(fpr: &str, uid: &str, validity: char, enc: bool) -> Key {
        Key {
            fpr: fpr.into(),
            keyid: fpr[fpr.len() - 4..].into(),
            uid: uid.into(),
            uids: vec![uid.into()],
            expires: None,
            validity,
            can_encrypt: enc,
            disabled: false,
            has_secret: false,
        }
    }

    fn keys() -> Vec<Key> {
        vec![
            key("AAAA1111", "Alice <alice@example.com>", 'u', true),
            key("BBBB2222", "Bob <bob@example.com>", 'f', true),
            key("CCCC3333", "Carol <carol@example.com>", 'e', true),
            key("DDDD4444", "Revoked <r@example.com>", 'r', true),
            key("EEEE5555", "SignOnly <s@example.com>", 'u', false),
        ]
    }

    #[test]
    fn hides_unlistable_keys() {
        let p = Picker::new(&keys(), &[]);
        assert_eq!(p.keys.len(), 3);
    }

    #[test]
    fn filter_and_confirm_current() {
        let mut p = Picker::new(&keys(), &[]);
        for c in "bob".chars() {
            p.type_char(c);
        }
        assert_eq!(p.visible().len(), 1);
        match p.confirm() {
            PickerResult::Confirm(k) => assert_eq!(k[0].fpr, "BBBB2222"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn multi_select_skips_expired() {
        let mut p = Picker::new(&keys(), &[]);
        p.toggle(); // alice
        p.down();
        p.toggle(); // bob
        p.down();
        p.toggle(); // carol (expired) is ignored
        p.down(); // clamps
        assert_eq!(p.cursor, 2);
        match p.confirm() {
            PickerResult::Confirm(k) => {
                let f: Vec<_> = k.iter().map(|k| k.fpr.as_str()).collect();
                assert_eq!(f, ["AAAA1111", "BBBB2222"]);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn expired_cannot_be_confirmed_alone() {
        let mut p = Picker::new(&keys(), &[]);
        p.type_char('c');
        p.type_char('a');
        p.type_char('r');
        assert_eq!(p.confirm(), PickerResult::Pending);
    }

    #[test]
    fn preselection_is_kept() {
        let p = Picker::new(&keys(), &["BBBB2222".into(), "CCCC3333".into()]);
        assert_eq!(p.selected.len(), 1);
    }
}
