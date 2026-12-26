//! A line of text being edited.

#[derive(Clone, Debug, Default)]
pub struct TextEdit { pub text: String, pub focused: bool, pub secret: bool, /** Where the selection starts, and the caret, in bytes. */ pub sel: (usize, usize), /** What an input method is composing, shown at the caret. */ pub preedit: String, past: Vec<(String, usize)>, future: Vec<(String, usize)> }

impl TextEdit {
    pub fn new(s: &str) -> Self { TextEdit { text: s.into(), sel: (s.len(), s.len()), ..Default::default() } }
    pub fn secure(mut self) -> Self { self.secret = true; self }
    pub fn set_selection(&mut self, a: usize, b: usize) { self.sel = (self.near(a), self.near(b)); }
    pub fn range(&self) -> std::ops::Range<usize> { self.sel.0.min(self.sel.1)..self.sel.0.max(self.sel.1) }
    pub fn selected(&self) -> &str { if self.secret { "" } else { &self.text[self.range()] } }
    fn near(&self, mut i: usize) -> usize { i = i.min(self.text.len()); while !self.text.is_char_boundary(i) { i -= 1; } i }

    /// Replaces the selection. Line breaks can't be in a single line.
    pub fn insert(&mut self, s: &str) {
        let (s, r) = (s.replace(['\n', '\r'], " "), self.range());
        if s.is_empty() && r.is_empty() { return; }
        self.past.push((self.text.clone(), self.sel.1));
        if self.past.len() > 50 { self.past.remove(0); }
        self.future.clear();
        self.text.replace_range(r.clone(), &s);
        self.sel = (r.start + s.len(), r.start + s.len());
    }
    pub fn undo(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.past, &mut self.future) } else { (&mut self.future, &mut self.past) };
        if let Some((t, c)) = from.pop() { to.push((std::mem::replace(&mut self.text, t), self.sel.1)); self.sel = (c, c); }
    }

    /// Where one step from the caret leads.
    pub fn step(&self, right: bool, word: bool) -> usize {
        let c = self.sel.1;
        // Showing where a password's words end would give some of it away.
        if word && self.secret { return if right { self.text.len() } else { 0 }; }
        let kind = |c: char| if c.is_whitespace() { 0 } else if c.is_alphanumeric() || c == '_' { 1 } else { 2 };
        // Marks and joined emoji go with the character before them.
        let joins = |c: char| matches!(c, '\u{300}'..='\u{36f}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}');
        if right {
            let mut it = self.text[c..].char_indices().peekable();
            let Some((_, mut last)) = it.next() else { return c };
            while let Some(&(i, n)) = it.peek() {
                let on = if word { kind(n) == kind(last) || kind(n) == 0 } else { joins(n) || last == '\u{200d}' };
                if !on { return c + i; }
                last = n;
                it.next();
            }
            self.text.len()
        } else {
            let mut it = self.text[..c].char_indices().rev().peekable();
            let Some((mut at, mut last)) = it.next() else { return 0 };
            while let Some(&(i, n)) = it.peek() {
                let on = if word { kind(last) == 0 || kind(n) == kind(last) } else { joins(last) || n == '\u{200d}' };
                if !on { break; }
                (at, last) = (i, n);
                it.next();
            }
            at
        }
    }
    pub fn go(&mut self, to: usize, extend: bool) { let to = self.near(to); self.sel = (if extend { self.sel.0 } else { to }, to); }
    pub fn erase(&mut self, right: bool, word: bool) { if self.range().is_empty() { self.sel.0 = self.step(right, word); } self.insert(""); }

    /// The text as drawn, and where the caret is in it.
    pub fn shown(&self) -> (String, usize) {
        if self.secret { let dots = |s: &str| "•".repeat(s.chars().count()); return (dots(&self.text) + &dots(&self.preedit), (self.text[..self.sel.1].chars().count() + self.preedit.chars().count()) * 3); }
        let (mut s, c) = (self.text.clone(), self.sel.1);
        s.insert_str(c, &self.preedit);
        (s, c + self.preedit.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moves_by_what_looks_like_one_character() {
        let mut e = TextEdit::new("a中e\u{301}👩‍🚀");
        let mut stops = vec![];
        while e.sel.1 > 0 { let to = e.step(false, false); e.go(to, false); stops.push(to); }
        assert_eq!(stops, [7, 4, 1, 0]);
        assert_eq!(e.step(true, false), 1);
    }
    #[test]
    fn edits_and_undoes() {
        let mut e = TextEdit::new("报告 final.txt");
        e.set_selection(0, 12);
        e.insert("新\n名");
        assert_eq!(e.text, "新 名.txt");
        e.undo(true);
        assert_eq!(e.text, "报告 final.txt");
        e.undo(false);
        e.erase(false, true);
        assert_eq!(e.text, "新 .txt");
    }
    #[test]
    fn passwords_stay_hidden() {
        let mut e = TextEdit::new("ab 中").secure();
        e.set_selection(0, 3);
        assert_eq!((e.selected(), e.shown()), ("", ("••••".into(), 9)));
        assert_eq!(e.step(false, true), 0);
    }
}
