//! A line of text being edited.

use crate::keys::{Key, Mods};

/// What came of a key: nothing, another place of the caret, another text, or what the clipboard is to get or give.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Did { No, Moved, Typed, Copy(String), Cut(String), Paste }

#[derive(Clone, Debug, Default)]
pub struct TextEdit { pub text: String, pub focused: bool, pub secret: bool, /** As many characters as it may have, or 0 if any number will do. */ pub most: usize, /** Where the selection starts, and the caret, in bytes. */ pub sel: (usize, usize), /** What an input method is composing, shown at the caret. */ pub preedit: String, past: Vec<(String, usize)>, future: Vec<(String, usize)> }

impl TextEdit {
    pub fn new(s: &str) -> Self { TextEdit { text: s.into(), sel: (s.len(), s.len()), ..Default::default() } }
    /// With at most so many characters. What's more than that is left out, however it comes in.
    pub fn upto(most: usize) -> Self { TextEdit { most, ..Default::default() } }
    pub fn secure(mut self) -> Self { self.secret = true; self }
    /// The same to look at, once nobody types in it any more.
    pub fn still(&self) -> Self { TextEdit { text: self.text.clone(), secret: self.secret, sel: (self.sel.1, self.sel.1), ..Default::default() } }
    pub fn set_selection(&mut self, a: usize, b: usize) { self.sel = (self.near(a), self.near(b)); }
    pub fn range(&self) -> std::ops::Range<usize> { self.sel.0.min(self.sel.1)..self.sel.0.max(self.sel.1) }
    pub fn selected(&self) -> &str { if self.secret { "" } else { &self.text[self.range()] } }
    fn near(&self, mut i: usize) -> usize { i = i.min(self.text.len()); while !self.text.is_char_boundary(i) { i -= 1; } i }

    /// Replaces the selection. Line breaks can't be in a single line.
    pub fn insert(&mut self, s: &str) {
        let r = self.range();
        let room = if self.most > 0 { self.most.saturating_sub(self.text.chars().count() - self.text[r.clone()].chars().count()) } else { usize::MAX };
        let s: String = s.chars().take(room).map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c }).collect();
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

    /// What a key does in any text field. Enter, Escape, Tab and the like are the program's.
    pub fn press(&mut self, k: &Key, m: Mods) -> Did {
        let old = self.text.len();
        match k {
            Key::Text(t) if !m.alt && !m.logo => { self.insert(t); return Did::Typed; }
            Key::Left | Key::Right if !m.alt => {
                let right = *k == Key::Right;
                let to = if !m.shift && !self.range().is_empty() { if right { self.range().end } else { self.range().start } } else { self.step(right, m.ctrl) };
                self.go(to, m.shift);
            }
            Key::Home | Key::End if !m.alt => { let to = if *k == Key::End { self.text.len() } else { 0 }; self.go(to, m.shift); }
            Key::Backspace | Key::Delete => self.erase(*k == Key::Delete, m.ctrl),
            Key::Command('a') => self.set_selection(0, self.text.len()),
            Key::Command('c') => return Did::Copy(self.selected().into()),
            Key::Command('x') => { let s = self.selected().to_owned(); if !s.is_empty() { self.insert(""); } return Did::Cut(s); }
            Key::Command('v') => return Did::Paste,
            Key::Command('z') => { self.undo(!m.shift); return Did::Typed; }
            Key::Command('y') => { self.undo(false); return Did::Typed; }
            _ => return Did::No,
        }
        if self.text.len() == old { Did::Moved } else { Did::Typed }
    }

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
    fn still_to_look_at() {
        let mut e = TextEdit::new("abc").secure();
        (e.focused, e.preedit) = (true, "x".into());
        e.set_selection(0, 2);
        let s = e.still();
        assert!(s.text == "abc" && s.secret && !s.focused && s.preedit.is_empty() && s.sel == (2, 2));
    }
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
    fn keys_in_a_field() {
        let mut e = TextEdit::new("one two");
        let (none, shift) = (Mods::default(), Mods { shift: true, ..Mods::default() });
        assert_eq!((e.press(&Key::Home, shift), e.press(&Key::Command('c'), none)), (Did::Moved, Did::Copy("one two".into())));
        assert_eq!((e.press(&Key::Right, none), e.sel), (Did::Moved, (7, 7)));
        assert_eq!((e.press(&Key::Text("!".into()), none), e.press(&Key::Backspace, none), &*e.text), (Did::Typed, Did::Typed, "one two"));
        assert_eq!((e.press(&Key::Command('a'), none), e.press(&Key::Command('x'), none), &*e.text), (Did::Moved, Did::Cut("one two".into()), ""));
        assert_eq!((e.press(&Key::Command('z'), none), &*e.text), (Did::Typed, "one two"));
        assert_eq!((e.press(&Key::Enter, none), e.press(&Key::Text("x".into()), Mods { alt: true, ..none })), (Did::No, Did::No));
    }
    #[test]
    fn passwords_stay_hidden() {
        let mut e = TextEdit::new("ab 中").secure();
        e.set_selection(0, 3);
        assert_eq!((e.selected(), e.shown()), ("", ("••••".into(), 9)));
        assert_eq!(e.step(false, true), 0);
    }
}
