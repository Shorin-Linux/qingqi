//! Text of several lines being edited, and where lines of any text may end. What a single line needs is in `edit`, and this builds on that.
//!
//! It draws itself with the painter: a program leaves room for it in its boxes and says where that ended up. So nothing else has to
//! know of it, and a program without such text carries none of this.
//!
//! Of the text that isn't in sight only the places where its lines begin are kept, so a long one costs little.

use std::ops::Range;

use crate::edit::{Did, TextEdit};
use crate::el::{Color, Rect};
use crate::font::Style;
use crate::keys::{Key, Mods};
use crate::paint::Painter;
use crate::scroll::Scroll;

/// How it's set: the size of its letters and the height of a line, in points.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Set { pub size: f32, pub line: f32 }
/// Its colours: text, what's there instead of any, and behind what's selected.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Ink { pub text: Color, pub hint: Color, pub select: Color }

/// One change: where, what went and what came, and what was selected before. `typed` ones that follow each other are undone together.
struct Change { at: usize, gone: String, new: String, sel: (usize, usize), typed: bool }
/// As many changes are kept, and as many bytes of them.
const PAST: usize = 200;
const BYTES: usize = 4 << 20;

/// A part of the text up to a line break, and where its lines begin.
struct Part { text: Box<str>, rows: Vec<u32> }

#[derive(Default)]
pub struct Area {
    /** The text, the caret and what's being composed. To be changed only through what's here. */ pub edit: TextEdit, past: Vec<Change>, future: Vec<Change>,
    parts: Vec<Part>, /** What they were laid out for: the width in pixels and the style. */ of: Option<(u32, Style)>, set: Option<Set>, /** Pixels per point. */ k: f32,
    pub scroll: Scroll, /** Where up and down lead to, across. */ x: Option<f32>, /** The caret is to be in sight. */ follow: bool, rect: Rect,
}

impl Area {
    pub fn text(&self) -> &str { &self.edit.text }
    pub fn is_empty(&self) -> bool { self.edit.text.is_empty() && self.edit.preedit.is_empty() }
    /// Another text, with the caret at its end and nothing to undo.
    pub fn set(&mut self, s: &str) { let focused = self.edit.focused; self.edit = TextEdit::new(&tidy(s)); self.edit.focused = focused; self.past.clear(); self.future.clear(); self.moved(); }
    fn moved(&mut self) { (self.x, self.follow) = (None, true); }

    fn change(&mut self, s: &str, typed: bool) {
        let r = self.edit.range();
        if s.is_empty() && r.is_empty() { return; }
        let (sel, gone) = (self.edit.sel, self.edit.text[r.clone()].to_owned());
        self.edit.text.replace_range(r.clone(), s);
        self.edit.sel = (r.start + s.len(), r.start + s.len());
        self.future.clear();
        self.moved();
        // Up to the start of the next word it's all one change, and so is what's erased bit by bit.
        if typed && let Some(l) = self.past.last_mut().filter(|l| l.typed) {
            if gone.is_empty() && r.start == l.at + l.new.len() && !(s.starts_with(char::is_whitespace) && !l.new.ends_with(char::is_whitespace)) { l.new += s; return; }
            if s.is_empty() && l.new.is_empty() && r.end == l.at { l.gone.insert_str(0, &gone); l.at = r.start; return; }
            if s.is_empty() && l.new.is_empty() && r.start == l.at { l.gone += &gone; return; }
        }
        self.past.push(Change { at: r.start, gone, new: s.into(), sel, typed });
        let mut all: usize = self.past.iter().map(|c| c.gone.len() + c.new.len()).sum();
        while self.past.len() > PAST || all > BYTES && self.past.len() > 1 { let c = self.past.remove(0); all -= c.gone.len() + c.new.len(); }
    }
    /// Puts this in place of what's selected.
    pub fn insert(&mut self, s: &str) { self.change(&tidy(s), false); }
    /// The same as it's typed, by keys or an input method.
    pub fn typed(&mut self, s: &str) { self.change(&tidy(s), true); }
    /// What an input method wants gone: bytes before and after the caret.
    pub fn erase_around(&mut self, before: usize, after: usize) { let c = self.edit.sel.1; self.edit.set_selection(c.saturating_sub(before), c + after); self.change("", true); }
    /// What an input method is composing.
    pub fn compose(&mut self, s: String) { if self.edit.preedit != s { self.edit.preedit = s; self.follow = true; } }
    pub fn undo(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.past, &mut self.future) } else { (&mut self.future, &mut self.past) };
        let Some(mut c) = from.pop() else { return };
        self.edit.text.replace_range(c.at..c.at + c.new.len(), &c.gone);
        std::mem::swap(&mut c.gone, &mut c.new);
        let end = c.at + c.new.len();
        let now = std::mem::replace(&mut c.sel, self.edit.sel);
        self.edit.sel = if back { now } else { (end, end) };
        c.typed = false;
        to.push(c);
        self.moved();
    }

    /// What a key does. Enter, Escape, Tab and the pages are the program's, and so is going up from the first line or down from the last.
    pub fn press(&mut self, p: &mut Painter, k: &Key, m: Mods) -> Did {
        match k {
            Key::Text(t) if !m.alt && !m.logo => { self.typed(t); Did::Typed }
            Key::Backspace | Key::Delete => { if self.edit.range().is_empty() { self.edit.sel.0 = self.edit.step(*k == Key::Delete, m.ctrl); } let had = !self.edit.range().is_empty(); self.change("", true); if had { Did::Typed } else { Did::No } }
            Key::Command('x') => { let s = self.edit.selected().to_owned(); self.change("", false); Did::Cut(s) }
            Key::Command('z') => { self.undo(!m.shift); Did::Typed }
            Key::Command('y') => { self.undo(false); Did::Typed }
            Key::Up | Key::Down if !m.alt && !m.ctrl => {
                self.lay(p);
                let (n, x) = self.row_of(p, self.edit.sel.1);
                let x = self.x.unwrap_or(x);
                let to = if *k == Key::Up { n.checked_sub(1) } else { Some(n + 1).filter(|n| *n < self.rows()) };
                let to = match to { Some(n) => self.byte_in(p, n, x), None if m.shift => if *k == Key::Up { 0 } else { self.edit.text.len() }, None => return Did::No };
                self.edit.go(to, m.shift);
                (self.x, self.follow) = (Some(x), true);
                self.over();
                Did::Moved
            }
            Key::Home | Key::End if !m.alt => {
                self.lay(p);
                let (n, _) = self.row_of(p, self.edit.sel.1);
                let to = match (*k == Key::End, m.ctrl) { (false, true) => 0, (true, true) => self.edit.text.len(), (false, _) => self.place(n).0.start, (true, _) => self.byte_in(p, n, f32::MAX) };
                self.edit.go(to, m.shift);
                self.moved();
                self.over();
                Did::Moved
            }
            Key::Left | Key::Right | Key::Command('a' | 'c' | 'v') => { let d = self.edit.press(k, m); if d == Did::Moved { if *k != Key::Command('a') { self.moved(); } self.over(); } d }
            _ => Did::No,
        }
    }
    /// What's typed from here on is another change.
    fn over(&mut self) { if let Some(l) = self.past.last_mut() { l.typed = false; } }

    /// Lays it out for this width and says how high all of it is, in points.
    pub fn fit(&mut self, p: &mut Painter, k: f32, w: f32, set: Set) -> f32 {
        let of = ((w * k).max(1.0) as u32, Style { size: (set.size * k * 64.0) as i32, bold: false, mono: false });
        if self.of != Some(of) { self.parts.clear(); self.of = Some(of); }
        (self.set, self.k) = (Some(set), k);
        self.lay(p);
        self.rows() as f32 * set.line
    }
    /// Whatever has to do with places needs this first: the text may have changed since they were known.
    fn lay(&mut self, p: &mut Painter) {
        let Some(of) = self.of else { return };
        let shown = if self.edit.preedit.is_empty() { None } else { Some(self.edit.shown().0) };
        let all: Vec<&str> = shown.as_deref().unwrap_or(&self.edit.text).split('\n').collect();
        // Mostly one part has changed, and those before and after it haven't.
        let first = self.parts.iter().zip(&all).take_while(|(a, b)| *a.text == ***b).count();
        let last = self.parts[first..].iter().rev().zip(all[first..].iter().rev()).take_while(|(a, b)| *a.text == ***b).count();
        let new: Vec<Part> = all[first..all.len() - last].iter().map(|s| {
            let mut g = vec![];
            let wide = p.fonts.shape(&plain(s), of.1, &mut g);
            let stops: Vec<(u32, f32)> = g.iter().map(|g| (g.at, g.x)).chain([(s.len() as u32, wide)]).collect();
            Part { text: (*s).into(), rows: lines(s, &stops, of.0 as f32) }
        }).collect();
        let end = self.parts.len() - last;
        self.parts.splice(first..end, new);
    }
    fn rows(&self) -> usize { self.parts.iter().map(|p| p.rows.len()).sum() }
    /// The `n`th line: its bytes in the text as it's drawn, and its part.
    fn place(&self, n: usize) -> (Range<usize>, usize) {
        let (mut left, mut at) = (n, 0);
        for (i, p) in self.parts.iter().enumerate() {
            if left < p.rows.len() { return (at + p.rows[left] as usize..at + p.rows.get(left + 1).map_or(p.text.len(), |r| *r as usize), i); }
            left -= p.rows.len();
            at += p.text.len() + 1;
        }
        let end = at.saturating_sub(1);
        (end..end, self.parts.len().saturating_sub(1))
    }
    fn line(&self, p: &mut Painter, r: Range<usize>, shown: &str) -> std::rc::Rc<crate::paint::Line> { p.line(&plain(&shown[r]), self.of.map_or(Style { size: 0, bold: false, mono: false }, |o| o.1)) }
    /// Which line a byte is on, and how far across, in points. At the end of one that goes on below it's there.
    fn row_of(&self, p: &mut Painter, b: usize) -> (usize, f32) {
        let (mut n, mut at) = (0, 0);
        for q in &self.parts {
            if b <= at + q.text.len() {
                let i = q.rows.partition_point(|r| *r as usize <= b - at).max(1) - 1;
                let (r, _) = self.place(n + i);
                let s = self.edit.shown().0;
                let l = self.line(p, r.clone(), &s);
                return (n + i, across(&l, b - r.start) / self.k);
            }
            n += q.rows.len();
            at += q.text.len() + 1;
        }
        (n.saturating_sub(1), 0.0)
    }
    /// The byte nearest to a point across on a line. The last place of one that goes on below is before its last letter, since after it is the next line's.
    fn byte_in(&self, p: &mut Painter, n: usize, x: f32) -> usize {
        let (r, i) = self.place(n);
        let s = self.edit.shown().0;
        let l = self.line(p, r.clone(), &s);
        let goes_on = self.place(n + 1).1 == i && n + 1 < self.rows();
        // Everything is as far from a place that's out of all reach.
        let x = (x * self.k).clamp(0.0, l.width);
        let to = l.glyphs.iter().map(|g| (g.at as usize, g.x)).chain((!goes_on).then_some((r.len(), l.width))).min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map_or(0, |g| g.0);
        r.start + to
    }

    /// The byte of the text nearest to a point in the window.
    pub fn at(&mut self, p: &mut Painter, x: f32, y: f32) -> usize {
        let Some(set) = self.set else { return 0 };
        self.lay(p);
        let n = ((y - self.rect[1] + self.scroll.at) / set.line).max(0.0) as usize;
        let b = self.byte_in(p, n.min(self.rows().saturating_sub(1)), x - self.rect[0]);
        // Not into what's being composed, which isn't in the text yet.
        let (c, pre) = (self.edit.sel.1, self.edit.preedit.len());
        if b <= c { b } else { b.saturating_sub(pre).max(c) }
    }
    /// Presses in there: `clicks` 2 takes a word, and 3 all up to the line breaks around it.
    pub fn down(&mut self, p: &mut Painter, x: f32, y: f32, clicks: u32, extend: bool) {
        let b = self.at(p, x, y);
        let t = &self.edit.text;
        let r = match clicks { 1 => None, 2 => Some(word(t, b)), _ => Some(t[..b].rfind('\n').map_or(0, |i| i + 1)..t[b..].find('\n').map_or(t.len(), |i| b + i)) };
        match r { Some(r) => self.edit.set_selection(r.start, r.end), None => self.edit.go(b, extend) }
        self.moved();
        self.over();
    }
    pub fn drag(&mut self, p: &mut Painter, x: f32, y: f32) { let b = self.at(p, x, y); self.edit.go(b, true); self.moved(); }

    /// Paints it into its place, scrolled so that the caret can be seen if that has moved. Returns where the caret is, for the input method.
    pub fn paint(&mut self, p: &mut Painter, r: Rect, ink: &Ink, hint: &str) -> Rect {
        let Some((set, (_, st))) = self.set.zip(self.of) else { return r };
        self.lay(p);
        let (k, high) = (self.k, set.line);
        self.rect = r;
        self.scroll.fit(r[3], self.rows() as f32 * high);
        let (s, c) = self.edit.shown();
        let (row, x) = self.row_of(p, c);
        if std::mem::take(&mut self.follow) { self.scroll.show(row as f32 * high, high, 0.0); }
        let clip = p.clip;
        let px = |v: f32| (v * k).round();
        p.clip = [clip[0].max(px(r[0] - 1.0)), clip[1].max(px(r[1])), clip[2].min(px(r[0] + r[2] + 2.0)), clip[3].min(px(r[1] + r[3]))];
        let (up, tall) = p.fonts.line(st);
        let base = |y: f32| (y * k).round() + up + (high * k - tall) / 2.0;
        let top = r[1] - self.scroll.at;
        if s.is_empty() { let l = p.line(hint, st); p.text(&l, st, r[0] * k, base(top), ink.hint); }
        let sel = if self.edit.preedit.is_empty() { self.edit.range() } else { 0..0 };
        let pre = c - self.edit.preedit.len()..c;
        let from = (self.scroll.at / high) as usize;
        for n in from..self.rows().min(from + (r[3] / high) as usize + 2) {
            let (b, part) = self.place(n);
            let y = top + n as f32 * high;
            let l = self.line(p, b.clone(), &s);
            let span = |of: &Range<usize>| { let (a, z) = (of.start.max(b.start), of.end.min(b.end)); (a < z).then(|| (r[0] * k + across(&l, a - b.start), r[0] * k + across(&l, z - b.start))) };
            // A line break that's selected too shows as a little more.
            let more = if sel.start <= b.end && sel.end > b.end && (n + 1 == self.rows() || self.place(n + 1).1 != part) { 4.0 * k } else { 0.0 };
            if let Some((a, z)) = span(&sel).or_else(|| (more > 0.0).then(|| { let e = r[0] * k + l.width; (e, e) })) { p.rect([a, px(y), z - a + more, px(y + high) - px(y)], 0.0, ink.select); }
            p.text(&l, st, r[0] * k, base(y), ink.text);
            if let Some((a, z)) = span(&pre) { let w = k.round().max(1.0); p.rect([a, px(y) + (high * k + tall) / 2.0, z - a, w], 0.0, ink.text); }
        }
        let caret = [r[0] + x, top + row as f32 * high + (high - tall / k) / 2.0, 1.0, tall / k];
        if self.edit.focused { p.rect([px(caret[0]), px(caret[1]), (1.2 * k).round().max(1.0), px(caret[3])], 0.0, ink.text); }
        p.clip = clip;
        caret
    }
}

/// Line breaks as they're to be, and none of what can't be seen.
fn tidy(s: &str) -> String {
    if !s.contains(|c: char| c.is_control() && c != '\n' && c != '\t') { return s.into(); }
    s.replace("\r\n", "\n").chars().map(|c| if c == '\r' { '\n' } else { c }).filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}
/// Fonts have nothing for a tab. As many bytes as before, so places stay the same.
fn plain(s: &str) -> std::borrow::Cow<'_, str> { if s.contains('\t') { s.replace('\t', " ").into() } else { s.into() } }

/// How far the place before this byte is from the start of a line, in pixels.
pub fn across(l: &crate::paint::Line, b: usize) -> f32 { l.glyphs.iter().filter(|g| g.at as usize >= b).map(|g| g.x).fold(l.width, f32::min) }

/// The word around a byte, or what's between words there.
pub fn word(t: &str, b: usize) -> Range<usize> {
    let kind = |c: char| if c == '\n' { 3 } else if c.is_whitespace() { 0 } else if c.is_alphanumeric() || c == '_' { 1 + wide(c) as u8 * 8 } else { 2 };
    let Some(own) = t[b..].chars().next().filter(|c| *c != '\n').or_else(|| t[..b].chars().next_back()).map(kind) else { return b..b };
    let from = t[..b].char_indices().rev().take_while(|c| kind(c.1) == own).last().map_or(b, |c| c.0);
    from..t[b..].char_indices().find(|c| kind(c.1) != own).map_or(t.len(), |c| b + c.0)
}

/// Letters that fill a square and can stand at the start of a line, whatever is before them.
pub fn wide(c: char) -> bool { matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}' | '\u{fe30}'..='\u{fe4f}' | '\u{ff00}'..='\u{ffef}' | '\u{1f300}'..='\u{1faff}' | '\u{20000}'..='\u{3ffff}') }
/// Signs that belong to what's before them, and to what's after them. Those of Chinese are written by their numbers, as they're no text that has to be said in English.
const ENDS: &str = "\u{ff0c}\u{3002}\u{3001}\u{ff1b}\u{ff1a}\u{ff1f}\u{ff01}…—\u{ff5e}·\u{ff09}\u{300d}\u{300f}\u{3011}\u{300b}\u{3009}\u{3015}”’\u{ff05}‰℃,.;:?!)]}%ー\u{3005}ぁぃぅぇぉっゃゅょァィゥェォッャュョ";
const STARTS: &str = "\u{ff08}\u{300c}\u{300e}\u{3010}\u{300a}\u{3008}\u{3014}“‘([{\u{ffe5}\u{ff04}$#\u{ff03}@";
/// Whether a line may end between two letters.
fn may_end(a: char, b: char) -> bool {
    if b.is_whitespace() { return false; }
    if a.is_whitespace() { return true; }
    // Marks and joined emoji stay with what they're on.
    if matches!(b, '\u{300}'..='\u{36f}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}') || a == '\u{200d}' { return false; }
    if ENDS.contains(b) || STARTS.contains(a) { return false; }
    wide(a) || wide(b) || a == '-' && b.is_alphabetic() || matches!(a, '…' | '—') || matches!(b, '“' | '‘')
}

/// Where the lines of a text without line breaks begin, so that each fits into `room`. `stops` are the bytes it can be cut at, with how far each is from the start, and its end as the last one. Spaces at the end of a line may stand out.
pub fn lines(t: &str, stops: &[(u32, f32)], room: f32) -> Vec<u32> {
    let mut out = vec![0];
    let (mut from, mut good) = (0.0, None);
    let mut before = None;
    for w in stops.windows(2) {
        let ((b, x), (_, end)) = (w[0], w[1]);
        let Some(c) = t[b as usize..].chars().next() else { continue };
        if before.is_some_and(|a| may_end(a, c)) { good = Some((b, x)); }
        // One letter that has several places is only passed once.
        before = t[..w[1].0 as usize].chars().next_back();
        if c.is_whitespace() { continue; }
        while end - from > room + 0.5 {
            let last = *out.last().unwrap();
            let Some((at, x)) = good.take().filter(|g: &(u32, f32)| g.0 > last).or((b > last).then_some((b, x))) else { break };
            out.push(at);
            from = x;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    const SET: Set = Set { size: 14.0, line: 22.0 };
    fn painter() -> Painter { let mut p = Painter::new("sans-serif"); p.begin(400.0, 400.0); p }
    fn area(s: &str, w: f32) -> (Area, Painter) { let (mut a, mut p) = (Area::default(), painter()); a.set(s); a.fit(&mut p, 1.0, w, SET); (a, p) }
    /// Every letter is one wide, and those that fill a square two.
    fn cut(t: &str, room: f32) -> Vec<&str> {
        let mut x = 0.0;
        let mut stops: Vec<(u32, f32)> = t.char_indices().map(|(i, c)| { let s = (i as u32, x); x += if wide(c) { 2.0 } else { 1.0 }; s }).collect();
        stops.push((t.len() as u32, x));
        let v = lines(t, &stops, room);
        v.iter().enumerate().map(|(i, a)| &t[*a as usize..v.get(i + 1).map_or(t.len(), |b| *b as usize)]).collect()
    }

    #[test]
    fn lines_end_where_they_may() {
        assert_eq!(cut("one two three", 8.0), ["one two ", "three"]);
        assert_eq!(cut("一二三四五", 6.0), ["一二三", "四五"]);
        assert_eq!(cut("一二三，四五", 6.0), ["一二", "三，四", "五"]);
        assert_eq!(cut("一二（三四）", 6.0), ["一二", "（三", "四）"]);
        assert_eq!(cut("用 cargo 编译", 8.0), ["用 cargo ", "编译"]);
        assert_eq!(cut("abcdefghij", 4.0), ["abcd", "efgh", "ij"]);
        assert_eq!(cut("", 4.0), [""]);
        // Too narrow for anything still moves on.
        assert_eq!(cut("一二", 1.0), ["一", "二"]);
        assert_eq!(cut("a     b", 3.0), ["a     ", "b"]);
    }
    #[test]
    fn words_and_lines_are_taken() {
        assert_eq!(["one", " ", "二三"], [(1, "one 二三"), (3, "one 二三"), (4, "one 二三")].map(|(b, t)| &t[word(t, b)]));
        assert_eq!((word("", 0), word("a\n", 1), word("ab", 2)), (0..0, 0..1, 0..2));
    }
    #[test]
    fn line_breaks_stay_and_others_go() {
        let (mut a, mut p) = area("", 200.0);
        a.insert("one\r\ntwo\rthree\u{1b}[0m\tx");
        assert_eq!(a.text(), "one\ntwo\nthree[0m\tx");
        assert_eq!((a.fit(&mut p, 1.0, 400.0, SET), a.rows()), (66.0, 3));
    }
    #[test]
    fn goes_up_and_down() {
        let (mut a, mut p) = area("first line\n\nthe third one", 400.0);
        let m = Mods::default();
        assert_eq!(a.press(&mut p, &Key::Down, m), Did::No);
        assert_eq!((a.press(&mut p, &Key::Up, m), a.edit.sel), (Did::Moved, (11, 11)));
        a.press(&mut p, &Key::Up, m);
        assert_eq!(a.edit.sel.1, 10);
        assert_eq!(a.press(&mut p, &Key::Up, m), Did::No);
        // It remembers where it came from, across a shorter line.
        for _ in 0..2 { a.press(&mut p, &Key::Down, m); }
        assert_eq!(a.edit.sel.1, a.text().len());
        a.press(&mut p, &Key::Home, m);
        assert_eq!(a.edit.sel.1, 12);
        a.press(&mut p, &Key::End, m);
        assert_eq!(a.edit.sel.1, a.text().len());
        a.press(&mut p, &Key::Home, m);
        a.press(&mut p, &Key::Home, Mods { ctrl: true, shift: true, ..m });
        assert_eq!(a.edit.range(), 0..12);
    }
    #[test]
    fn a_long_line_is_several() {
        let t = "一二三四五六七八九十".repeat(6);
        let (mut a, mut p) = area(&t, 150.0);
        assert!(a.rows() > 4);
        a.press(&mut p, &Key::Up, Mods::default());
        let (n, _) = a.row_of(&mut p, a.edit.sel.1);
        assert_eq!(n, a.rows() - 2);
        a.press(&mut p, &Key::End, Mods::default());
        assert_eq!(a.row_of(&mut p, a.edit.sel.1).0, n);
        let end = a.edit.sel.1;
        a.press(&mut p, &Key::Home, Mods::default());
        assert!(a.edit.sel.1 + 3 < end && a.row_of(&mut p, a.edit.sel.1).0 == n);
        a.paint(&mut p, [0.0, 0.0, 150.0, 66.0], &Ink { text: [0; 4], hint: [0; 4], select: [0; 4] }, "");
        assert!(a.scroll.at > 0.0 && a.at(&mut p, 0.0, -500.0) == 0 && a.at(&mut p, 900.0, 900.0) == t.len());
    }
    #[test]
    fn undone_word_by_word() {
        let (mut a, mut p) = area("", 200.0);
        for c in ["o", "n", "e", " ", "t", "w", "o"] { a.press(&mut p, &Key::Text(c.into()), Mods::default()); }
        a.undo(true);
        assert_eq!(a.text(), "one");
        a.undo(false);
        assert_eq!((a.text(), a.edit.sel), ("one two", (7, 7)));
        for _ in 0..4 { a.press(&mut p, &Key::Backspace, Mods::default()); }
        assert_eq!(a.text(), "one");
        a.undo(true);
        assert_eq!((a.text(), a.edit.sel.1), ("one two", 7));
        a.edit.set_selection(0, 3);
        a.insert("1\n");
        a.undo(true);
        assert_eq!((a.text(), a.edit.range()), ("one two", 0..3));
        for _ in 0..9 { a.undo(true); }
        assert_eq!(a.text(), "");
        for _ in 0..9 { a.undo(false); }
        assert_eq!(a.text(), "1\n two");
    }
    #[test]
    fn what_is_composed_is_not_in_the_text() {
        let (mut a, mut p) = area("ab", 200.0);
        a.edit.go(1, false);
        a.compose("ni hao".into());
        a.fit(&mut p, 1.0, 200.0, SET);
        a.paint(&mut p, [0.0, 0.0, 200.0, 22.0], &Ink { text: [0; 4], hint: [0; 4], select: [0; 4] }, "");
        assert_eq!((a.at(&mut p, 199.0, 1.0), a.text(), a.is_empty()), (2, "ab", false));
        a.compose(String::new());
        a.typed("你好");
        assert_eq!((a.text(), a.edit.sel.1), ("a你好b", 7));
        a.erase_around(3, 0);
        assert_eq!(a.text(), "a你b");
    }
    #[test]
    fn keys_that_come_before_it_is_drawn_again() {
        let (mut a, mut p) = area("第一行字\n第二行字", 400.0);
        let n = Mods::default();
        for k in [Key::Backspace, Key::Backspace, Key::Up] { a.press(&mut p, &k, n); }
        assert_eq!(&a.text()[..a.edit.sel.1], "第一");
        a.insert("短\n");
        a.press(&mut p, &Key::End, n);
        a.press(&mut p, &Key::Down, n);
        a.set("好");
        assert_eq!(a.at(&mut p, 300.0, 300.0), 3);
    }
    #[test]
    fn only_what_changed_is_laid_out_again() {
        let (mut a, mut p) = area("one\ntwo\nthree", 200.0);
        let at: Vec<_> = a.parts.iter().map(|p| p.text.as_ptr()).collect();
        a.edit.go(7, false);
        a.typed("!");
        a.fit(&mut p, 1.0, 200.0, SET);
        let now: Vec<_> = a.parts.iter().map(|p| p.text.as_ptr()).collect();
        assert!(at[0] == now[0] && at[2] == now[2] && *a.parts[1].text == *"two!");
        a.insert("\n\n");
        a.fit(&mut p, 1.0, 200.0, SET);
        assert_eq!(a.parts.iter().map(|p| &*p.text).collect::<Vec<_>>(), ["one", "two!", "", "", "three"]);
    }
}
