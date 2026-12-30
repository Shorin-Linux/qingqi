//! Boxes, rows and columns: described anew for every frame, laid out in points, painted in pixels.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use crate::edit::TextEdit;
use crate::font::Style;
use crate::paint::{Fit, Line, Painter, Pixels};

pub type Rect = [f32; 4];
pub type Color = [u8; 4];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Cut { /** Runs past its box. */ No, End, Middle, /** In the folders of a path, and only then in the name at its end. */ Path, /** Up to this many lines. */ Wrap(usize) }
#[derive(Clone)]
pub struct Text { pub text: String, pub size: f32, pub bold: bool, pub mono: bool, pub color: Color, pub cut: Cut, pub center: bool, /** Its lines end at the right edge. */ pub end: bool, /** Points per line, or 0 for the font's own. */ pub line: f32 }

/// A text field's contents, and where they ended up.
#[derive(Clone)]
pub struct Field { pub text: String, hint: String, size: f32, color: Color, dim: Color, select: Color, sel: (usize, usize), pre: std::ops::Range<usize>, pub focused: bool, pub secret: bool, /** Places the caret can be: byte in the drawn text, and points from the left. */ stops: Vec<(usize, f32)>, shift: f32, /** The caret, for the input method. */ pub caret: Rect }

/// Whether a window can be moved by some place in it: not there, only by dragging since something else lies over it, only by dragging since a click there is something else's, or freely.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Grip { No, Covered, Lent, Free }

/// `S` is what a press does: the program's own command type, so a frame needs no boxed closures.
#[derive(Clone)]
pub struct El<S> {
    pub key: String, pub label: String, /** What explains it while the pointer rests on it, see `hint`. */ pub hint: Option<Box<str>>, pub action: Option<S>, pub text: Option<Text>, pub pic: Option<(Rc<Pixels>, Color)>, pub field: Option<Box<Field>>, pub kids: Vec<El<S>>,
    row: bool, w: Option<f32>, h: Option<f32>, full: (bool, bool), max_h: f32, grow: f32, gap: f32, /** Left, top, right, bottom. */ pad: Rect, center: (bool, bool),
    /// Out of the flow: distances from the left, top, right and bottom.
    pin: Option<[Option<f32>; 4]>,
    fill: Color, hover: Option<Color>, press: Option<Color>, border: Option<(Color, f32)>, shadow: f32, radius: f32,
    /// How far it has appeared, up to 1.
    shown: f32,
    /** Free parts of it move the window. */ grip: bool, /** It can be moved by this too. */ lends: bool, /** Lies over the window like a menu. */ floats: bool, /** It's what is left of something that has closed. */ pub(crate) gone: bool,
    /// How far it's scrolled, if it scrolls.
    pub scroll: Option<f32>, pub content: f32,
    pub rect: Rect,
}

pub fn el<S>() -> El<S> {
    El { key: String::new(), label: String::new(), hint: None, action: None, text: None, pic: None, field: None, kids: vec![], row: false, w: None, h: None, full: (false, false), max_h: f32::MAX, grow: 0.0, gap: 0.0, pad: [0.0; 4], center: (false, false), pin: None, fill: [0; 4], hover: None, press: None, border: None, shadow: 0.0, radius: 0.0, shown: 1.0, grip: false, lends: false, floats: false, gone: false, scroll: None, content: 0.0, rect: [0.0; 4] }
}
pub fn col<S>() -> El<S> { el() }
pub fn row<S>() -> El<S> { El { row: true, ..el() } }
pub fn text<S>(t: impl Into<String>, size: f32, color: Color) -> El<S> { El { text: Some(Text { text: t.into(), size, bold: false, mono: false, color, cut: Cut::No, center: false, end: false, line: 0.0 }), ..el() } }

pub fn picture<S>(p: Option<Rc<Pixels>>, size: f32, tint: Color) -> El<S> { El { pic: p.map(|p| (p, tint)), ..el() }.size(size, size) }
pub fn field<S>(e: &TextEdit, hint: &str, size: f32, color: Color, dim: Color, select: Color) -> El<S> {
    let (text, end) = e.shown();
    let at = |i: usize| if e.secret { e.text[..i].chars().count() * 3 } else { i };
    let pre = if e.preedit.is_empty() { 0..0 } else { at(e.sel.1)..end };
    let sel = if e.preedit.is_empty() { (at(e.sel.0), end) } else { (end, end) };
    El { field: Some(Box::new(Field { text, hint: hint.into(), size, color, dim, select, sel, pre, focused: e.focused, secret: e.secret, stops: vec![], shift: 0.0, caret: [0.0; 4] })), ..el() }
}

impl<S> El<S> {
    /// The byte of the edited text nearest to a point across.
    pub fn byte_at(&self, e: &TextEdit, x: f32) -> usize {
        let Some(f) = &self.field else { return 0 };
        let x = x - self.rect[0] + f.shift;
        let i = f.stops.iter().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map_or(0, |s| s.0);
        if f.secret { e.text.char_indices().nth(i / 3).map_or(e.text.len(), |c| c.0) } else { i.min(e.text.len()) }
    }
    pub fn find(&self, want: &impl Fn(&El<S>) -> bool) -> Option<&El<S>> { if want(self) { return Some(self); } self.kids.iter().find_map(|k| k.find(want)) }

    pub fn key(mut self, k: impl Into<String>) -> Self { self.key = k.into(); self }
    pub fn label(mut self, k: impl Into<String>) -> Self { self.label = k.into(); self }
    /// It needs a key of its own.
    pub fn hint(mut self, t: impl Into<Box<str>>) -> Self { self.hint = Some(t.into()).filter(|t: &Box<str>| !t.is_empty()); self }
    pub fn on_press(mut self, a: S) -> Self { self.action = Some(a); self }
    pub fn child(mut self, k: El<S>) -> Self { self.kids.push(k); self }
    pub fn children(mut self, k: impl IntoIterator<Item = El<S>>) -> Self { self.kids.extend(k); self }
    pub fn w(mut self, v: f32) -> Self { self.w = Some(v); self }
    pub fn h(mut self, v: f32) -> Self { self.h = Some(v); self }
    pub fn size(self, w: f32, h: f32) -> Self { self.w(w).h(h) }
    pub fn w_full(mut self) -> Self { self.full.0 = true; self }
    pub fn h_full(mut self) -> Self { self.full.1 = true; self }
    pub fn max_h(mut self, v: f32) -> Self { self.max_h = v; self }
    pub fn grow(mut self, v: f32) -> Self { self.grow = v; self }
    pub fn gap(mut self, v: f32) -> Self { self.gap = v; self }
    pub fn px(mut self, v: f32) -> Self { (self.pad[0], self.pad[2]) = (v, v); self }
    pub fn py(mut self, v: f32) -> Self { (self.pad[1], self.pad[3]) = (v, v); self }
    pub fn padding(self, v: f32) -> Self { self.px(v).py(v) }
    pub fn pl(mut self, v: f32) -> Self { self.pad[0] = v; self }
    pub fn pr(mut self, v: f32) -> Self { self.pad[2] = v; self }
    pub fn pt(mut self, v: f32) -> Self { self.pad[1] = v; self }
    pub fn pb(mut self, v: f32) -> Self { self.pad[3] = v; self }
    pub fn center_x(mut self) -> Self { self.center.0 = true; self }
    pub fn center_y(mut self) -> Self { self.center.1 = true; self }
    pub fn center(self) -> Self { self.center_x().center_y() }
    pub fn pin(mut self, l: Option<f32>, t: Option<f32>, r: Option<f32>, b: Option<f32>) -> Self { self.pin = Some([l, t, r, b]); self }
    pub fn fill(mut self, c: Color) -> Self { self.fill = c; self }
    pub fn hover(mut self, c: Color) -> Self { self.hover = Some(c); self }
    pub fn border(mut self, c: Color) -> Self { self.border = Some((c, 0.0)); self }
    /// An outline this many points wide.
    pub fn ring(mut self, c: Color, w: f32) -> Self { self.border = Some((c, w)); self }
    pub fn press(mut self, c: Color) -> Self { self.press = Some(c); self }
    pub fn shadow(mut self, v: f32) -> Self { self.shadow = v; self }
    /// Below 1 it's fainter. It doesn't move: whole pixels are too coarse for a last slow bit of movement, and something large visibly hops then.
    pub fn shown(mut self, v: f32) -> Self { self.shown = v; self }
    /// Where there's nothing else on it, the window is moved by it like by a title bar. See `grip_at`.
    pub fn grip(mut self) -> Self { self.grip = true; self }
    /// Something in the toolbar that the window can be dragged by as well, though a click on it stays what it is: a tab, or a text field, also with what's around it.
    /// Text isn't lent with a little around its end, from where it's often selected, nor anything else inside that takes presses, nor a field that's written in.
    pub fn lends(mut self) -> Self { self.lends = true; self }
    fn lent_at(&self, x: f32, y: f32) -> bool {
        let top = |e: &El<S>| e.lends || e.grip || e.action.is_some() || e.field.is_some();
        let (Some(e), Some(by)) = (self.hit(x, y, &top), self.hit(x, y, &|e| e.lends)) else { return false };
        // Something over it isn't part of it.
        if by.hit(x, y, &top).is_none_or(|i| !std::ptr::eq(i, e)) || by.find(&|e| e.field.as_ref().is_some_and(|f| f.focused)).is_some() { return false; }
        const NEAR: f32 = 8.0;
        match &e.field { Some(f) => f.text.is_empty() || f.stops.last().is_none_or(|s| x > e.rect[0] - f.shift + s.1 + NEAR), None => e.lends }
    }
    /// Whether the window can be moved by this place. Anything that's pressed, written in or has a ground or a name of its own is no free place, even if it does nothing right now.
    /// `ground` tells what takes presses only so that nothing below does, such as a dialog or what's around it. Everything else that takes them is a control wherever it is, also if it only lies over the bar.
    pub fn grip_at(&self, x: f32, y: f32, ground: &impl Fn(&El<S>) -> bool) -> Grip {
        let own = |e: &El<S>| e.action.is_some() || e.field.is_some() || e.pic.is_some() || e.fill[3] > 0 || e.hover.is_some() || !e.key.is_empty();
        let takes = |e: &El<S>| e.action.is_some() || e.field.is_some();
        if self.hit(x, y, &|e| e.grip || own(e)).is_some_and(|e| e.grip) { return Grip::Free; }
        if self.lent_at(x, y) { return Grip::Lent; }
        if self.hit(x, y, &|e| e.grip || takes(e)).is_some_and(|e| !e.grip && !ground(e)) { return Grip::No; }
        if self.hit(x, y, &|e| e.grip).is_some_and(|g| g.hit(x, y, &|e| !e.grip && own(e)).is_none()) { Grip::Covered } else { Grip::No }
    }
    /// Something that opens over the window and looks like a menu, though it's a part of the window. Where menus are seen through, it is as well, and it opens and closes like one.
    pub fn floats(mut self) -> Self { self.floats = true; self }
    pub fn radius(mut self, v: f32) -> Self { self.radius = v; self }
    pub fn scroll(mut self, at: f32) -> Self { self.scroll = Some(at); self }
    pub fn bold(mut self) -> Self { if let Some(t) = &mut self.text { t.bold = true; } self }
    /// In the user's fixed-width font.
    pub fn mono(mut self) -> Self { if let Some(t) = &mut self.text { t.mono = true; } self }
    pub fn cut(mut self, c: Cut) -> Self { if let Some(t) = &mut self.text { t.cut = c; } self }
    pub fn text_end(mut self) -> Self { if let Some(t) = &mut self.text { t.end = true; } self }
    pub fn text_center(mut self) -> Self { if let Some(t) = &mut self.text { t.center = true; } self }

    /// Only to look at: presses go to what's below, and what was under the pointer stays lit.
    pub fn still(mut self, hot: &str) -> Self {
        if let Some(h) = self.hover.take() && !hot.is_empty() && self.key == hot { self.fill = h; }
        (self.action, self.hint) = (None, None);
        self.key.clear();
        if let Some(f) = &mut self.field { f.focused = false; }
        self.kids = self.kids.into_iter().map(|k| k.still(hot)).collect();
        self
    }

    pub fn line(mut self, v: f32) -> Self { if let Some(t) = &mut self.text { t.line = v; } self }

    fn flow(&self) -> impl Iterator<Item = &El<S>> { self.kids.iter().filter(|k| k.pin.is_none()) }

    /// The size it wants when it can have at most `room` points across.
    fn measure(&self, p: &mut Painter, k: f32, room: f32) -> (f32, f32) {
        let w = self.w.unwrap_or(if self.full.0 { room } else { f32::NAN });
        let (pw, ph) = (self.pad[0] + self.pad[2], self.pad[1] + self.pad[3]);
        let inner = (if w.is_nan() { room } else { w } - pw).max(0.0);
        let (nw, nh) = if let Some(f) = &self.field {
            (inner, p.fonts.line(Style { size: (f.size * k * 64.0) as i32, bold: false, mono: false }).1 / k)
        } else if let Some(t) = &self.text {
            let st = style(t, k);
            let lines = fitted(p, &t.text, st, inner * k, t.cut);
            let wide = lines.iter().map(|l| l.width).fold(0.0, f32::max) / k;
            (wide.min(inner), lines.len() as f32 * if t.line > 0.0 { t.line } else { p.fonts.line(st).1 / k })
        } else {
            let n = self.flow().count();
            let gaps = self.gap * n.saturating_sub(1) as f32;
            if self.row {
                let s = self.across(p, k, inner, !w.is_nan());
                let tall = self.flow().zip(&s).map(|(c, s)| c.measure(p, k, *s).1).fold(0.0, f32::max);
                (s.iter().sum::<f32>() + gaps, tall)
            } else { self.flow().fold((0.0, gaps), |a, c| { let s = c.measure(p, k, inner); (s.0.max(a.0), a.1 + s.1) }) }
        };
        (if w.is_nan() { (nw + pw).min(room) } else { w }, self.h.unwrap_or(nh + ph).min(self.max_h))
    }

    /// How high it wants to be when it's this wide.
    pub fn high(&self, p: &mut Painter, k: f32, w: f32) -> f32 { self.measure(p, k, w).1 }
    /// And how wide in as much room.
    pub fn wide(&self, p: &mut Painter, k: f32, w: f32) -> f32 { self.measure(p, k, w).0 }

    /// How wide each child of a row is. Growing ones share what the others leave.
    fn across(&self, p: &mut Painter, k: f32, room: f32, share: bool) -> Vec<f32> {
        let n = self.flow().count();
        let mut left = room - self.gap * n.saturating_sub(1) as f32;
        let mut out: Vec<f32> = self.flow().map(|c| if c.grow > 0.0 && share { 0.0 } else { let w = c.measure(p, k, left.max(0.0)).0; left -= w; w }).collect();
        let all: f32 = self.flow().map(|c| c.grow).sum();
        if share && all > 0.0 { for (o, c) in out.iter_mut().zip(self.flow()) { if c.grow > 0.0 { *o = left.max(0.0) * c.grow / all; } } }
        out
    }

    pub fn layout(&mut self, p: &mut Painter, k: f32, r: Rect) {
        self.rect = r;
        if let Some(f) = &mut self.field {
            let st = Style { size: (f.size * k * 64.0) as i32, bold: false, mono: false };
            let l = p.line(&f.text, st);
            f.stops = starts(&l, f.text.len()).map(|s| (s.0, s.1 / k)).collect();
            let x = place(&f.stops, f.sel.1);
            f.shift = (x - r[2] + 2.0).max(0.0);
            f.caret = [r[0] + x - f.shift, r[1], 1.0, r[3]];
        }
        let i = [r[0] + self.pad[0], r[1] + self.pad[1], (r[2] - self.pad[0] - self.pad[2]).max(0.0), (r[3] - self.pad[1] - self.pad[3]).max(0.0)];
        let gaps = self.gap * self.flow().count().saturating_sub(1) as f32;
        let sizes: Vec<(f32, f32)> = if self.row {
            let ws = self.across(p, k, i[2], true);
            self.flow().zip(ws).map(|(c, w)| (w, if c.full.1 { i[3] } else { c.measure(p, k, w).1 })).collect()
        } else {
            let mut v: Vec<(f32, f32)> = self.flow().map(|c| { let s = c.measure(p, k, i[2]); if c.grow > 0.0 { (s.0, 0.0) } else { s } }).collect();
            let (used, all) = (v.iter().map(|s| s.1).sum::<f32>() + gaps, self.flow().map(|c| c.grow).sum::<f32>());
            for (s, c) in v.iter_mut().zip(self.flow()) { if c.grow > 0.0 { s.1 = (i[3] - used).max(0.0) * c.grow / all; } }
            v
        };
        let (main, cross) = if self.row { (0, 1) } else { (1, 0) };
        let get = |s: (f32, f32), a| if a == 0 { s.0 } else { s.1 };
        let total = sizes.iter().map(|s| get(*s, main)).sum::<f32>() + gaps;
        self.content = total + self.pad[1] + self.pad[3];
        let on = [self.center.0, self.center.1];
        let mut at = i[main] + if on[main] { ((i[main + 2] - total) / 2.0).max(0.0) } else { 0.0 };
        if let Some(s) = &mut self.scroll { *s = s.clamp(0.0, (self.content - r[3]).max(0.0)); at -= *s; }
        let mut sizes = sizes.into_iter();
        for c in &mut self.kids {
            if let Some([l, t, rt, b]) = c.pin {
                let s = c.measure(p, k, r[2] - l.unwrap_or(0.0) - rt.unwrap_or(0.0));
                let one = |a: Option<f32>, z: Option<f32>, room: f32, own: f32| match (a, z) { (Some(a), Some(z)) => (a, room - a - z), (None, Some(z)) => (room - z - own, own), (a, None) => (a.unwrap_or(0.0), own) };
                let ((x, w), (y, h)) = (one(l, rt, r[2], s.0), one(t, b, r[3], s.1));
                c.layout(p, k, [r[0] + x, r[1] + y, w, h]);
                continue;
            }
            let s = sizes.next().unwrap();
            let mut q = [0.0, 0.0, s.0, s.1];
            q[main] = at;
            q[cross] = i[cross] + if on[cross] { (i[cross + 2] - get(s, cross)) / 2.0 } else { 0.0 };
            at += get(s, main) + self.gap;
            c.layout(p, k, q);
        }
    }

    /// The topmost pressable, scrolling or keyed thing under a point that `want` accepts.
    pub fn hit(&self, x: f32, y: f32, want: &impl Fn(&El<S>) -> bool) -> Option<&El<S>> {
        let r = self.rect;
        let inside = x >= r[0] && y >= r[1] && x < r[0] + r[2] && y < r[1] + r[3];
        if self.scroll.is_some() && !inside { return None; }
        self.kids.iter().rev().find_map(|c| c.hit(x, y, want)).or_else(|| (inside && want(self)).then_some(self))
    }

    pub fn paint(&self, p: &mut Painter, k: f32, hot: &str, down: bool) {
        if self.floats && p.lifts { p.lift(k, self.rect, self.action.is_some(), self.shown, &self.key, !self.gone, |p, r| self.paint_at(p, k, r, hot, down)); } else { self.paint_at(p, k, self.rect, hot, down); }
    }
    fn paint_at(&self, p: &mut Painter, k: f32, r: Rect, hot: &str, down: bool) {
        let r = r.map(|v| (v * k).round());
        let (c, from) = (p.clip, p.quads.len());
        // Shadows and pinned children may reach outside, plain content doesn't.
        if self.scroll.is_some() && (r[1] >= c[3] || r[1] + r[3] <= c[1]) { return; }
        if self.shadow > 0.0 { p.shadow([r[0], r[1] + self.shadow * k / 4.0, r[2], r[3]], self.radius * k, self.shadow * k, [0, 0, 0, 102]); }
        p.rect(r, self.radius * k, self.fill);
        if let Some(h) = self.hover && !hot.is_empty() && self.key == hot { p.rect(r, self.radius * k, if down { self.press.unwrap_or(h) } else { h }); }
        if let Some((b, w)) = self.border { p.outline(r, self.radius * k, (w * k).round().max(k.round()).max(1.0), b); }
        if let Some(t) = &self.text {
            let st = style(t, k);
            let (mut up, mut high) = p.fonts.line(st);
            if t.line > 0.0 { up += (t.line * k - high) / 2.0; high = t.line * k; }
            for (i, l) in fitted(p, &t.text, st, r[2] - (self.pad[0] + self.pad[2]) * k, t.cut).iter().enumerate() {
                p.text(l, st, r[0] + self.pad[0] * k + if t.center { ((r[2] - l.width) / 2.0).max(0.0) } else if t.end { (r[2] - (self.pad[0] + self.pad[2]) * k - l.width).max(0.0) } else { 0.0 }, r[1] + self.pad[1] * k + up + high * i as f32, t.color);
            }
        }
        if let Some((i, tint)) = &self.pic { p.picture(i, r, *tint); }
        if let Some(f) = &self.field {
            let st = Style { size: (f.size * k * 64.0) as i32, bold: false, mono: false };
            let up = p.fonts.line(st).0;
            p.clip = [c[0].max(r[0]), c[1], c[2].min(r[0] + r[2] + k), c[3]];
            let at = |b: usize| r[0] + (place(&f.stops, b) - f.shift) * k;
            if f.focused && f.sel.0 != f.sel.1 { let (a, b) = (at(f.sel.0.min(f.sel.1)), at(f.sel.0.max(f.sel.1))); p.rect([a, r[1], b - a, r[3]], 3.0 * k, f.select); }
            let (s, colour) = if f.text.is_empty() { (&f.hint, f.dim) } else { (&f.text, f.color) };
            let l = p.line(s, st);
            p.text(&l, st, r[0] - f.shift * k, r[1] + up, colour);
            if !f.pre.is_empty() { let (a, b) = (at(f.pre.start), at(f.pre.end)); p.rect([a, r[1] + r[3] - k.round(), b - a, k.round().max(1.0)], 0.0, f.color); }
            if f.focused { p.rect([at(f.sel.1).round(), r[1], (1.2 * k).round().max(1.0), r[3]], 0.0, f.color); }
            p.clip = c;
        }
        if self.scroll.is_some() { p.clip = [c[0].max(r[0]), c[1].max(r[1]), c[2].min(r[0] + r[2]), c[3].min(r[1] + r[3])]; }
        for e in &self.kids { e.paint(p, k, hot, down); }
        p.clip = c;
        // Of what's lifted only what's written on it comes slowly. The painter sees to that.
        if self.shown < 1.0 && !(self.floats && p.lifts) {
            for q in &mut p.quads[from..] { q.color[3] = (q.color[3] as f32 * self.shown) as u8; }
        }
    }
}

fn place(stops: &[(usize, f32)], b: usize) -> f32 { stops.iter().filter(|s| s.0 >= b).map(|s| s.1).fold(f32::MAX, f32::min).min(stops.last().map_or(0.0, |s| s.1)) }
fn style(t: &Text, k: f32) -> Style { Style { size: (t.size * k * 64.0) as i32, bold: t.bold, mono: t.mono } }

/// `fit`, shaped, and kept for as long as every frame asks for it.
fn fitted(p: &mut Painter, s: &str, st: Style, room: f32, cut: Cut) -> Rc<[Rc<Line>]> {
    let mut h = DefaultHasher::new();
    (s, st, room.to_bits(), cut).hash(&mut h);
    let h = h.finish();
    if let Some(f) = p.fits.get_mut(&h) && *f.text == *s { f.used = true; return f.lines.clone(); }
    let v = fit(p, s, st, room, cut);
    let lines: Rc<[Rc<Line>]> = v.iter().map(|l| p.line(l, st)).collect();
    p.fits.insert(h, Fit { text: s.into(), lines: lines.clone(), used: true });
    lines
}

/// Splits or shortens text to fit `room` pixels.
pub fn fit(p: &mut Painter, s: &str, st: Style, room: f32, cut: Cut) -> Vec<String> {
    let room = room + 0.5;
    if let Cut::Wrap(most) = cut {
        let mut out = vec![];
        for part in s.split('\n') {
            let mut rest = part;
            loop {
                if out.len() + 1 >= most { out.extend(fit(p, rest, st, room, Cut::End)); return out; }
                let l = p.line(rest, st);
                if l.width <= room { out.push(rest.into()); break; }
                // At a space if there's one far enough along, otherwise anywhere, but always moving on.
                let first = rest.chars().next().map_or(0, char::len_utf8);
                let end = starts(&l, rest.len()).filter(|g| g.1 <= room).map(|g| g.0).max().unwrap_or(0).max(first);
                let at = rest[..end].rfind(' ').map(|i| i + 1).filter(|i| *i * 2 > end).unwrap_or(end);
                out.push(rest[..at].trim_end().into());
                rest = &rest[at..];
                if rest.is_empty() { break; }
            }
        }
        return out;
    }
    let l = p.line(s, st);
    if cut == Cut::No || l.width <= room { return vec![s.into()]; }
    let left = (room - p.line("…", st).width).max(0.0);
    let (head, tail) = match cut {
        Cut::Middle => (left * 0.6, left * 0.4),
        Cut::Path => {
            let name = s.rfind('/').unwrap_or(0);
            let own = l.width - starts(&l, s.len()).filter(|g| g.0 <= name).map(|g| g.1).fold(0.0, f32::max);
            // On its own it mustn't look like one that's in no folder.
            if own > left { return fit(p, s[name..].trim_start_matches('/'), st, room - 0.5, Cut::Middle); }
            // Parts measured on their own don't add up to the last bit.
            (left - own - 1.0, own + 0.01)
        }
        _ => (left, 0.0),
    };
    let a = starts(&l, s.len()).filter(|g| g.1 <= head).map(|g| g.0).max().unwrap_or(0);
    let b = if matches!(cut, Cut::Middle | Cut::Path) { starts(&l, s.len()).filter(|g| l.width - g.1 <= tail).map(|g| g.0).min().unwrap_or(s.len()).max(a) } else { s.len() };
    vec![format!("{}…{}", &s[..a], &s[b..])]
}

/// Each place the text can be cut, with the width before it.
fn starts(l: &crate::paint::Line, len: usize) -> impl Iterator<Item = (usize, f32)> { l.glyphs.iter().map(|g| (g.at as usize, g.x)).chain([(len, l.width)]) }

#[cfg(test)]
mod tests {
    use super::*;
    fn lay(mut e: El<u8>, w: f32, h: f32) -> El<u8> { let mut p = Painter::new("sans-serif"); p.begin(w, h); e.layout(&mut p, 1.0, [0.0, 0.0, w, h]); e }

    #[test]
    fn rows_share_what_is_left() {
        let e = lay(row().px(10.0).gap(5.0).center_y().child(el().size(20.0, 20.0)).child(el().grow(1.0).h(10.0)).child(el().grow(2.0).h_full()), 150.0, 40.0);
        assert_eq!(e.kids.iter().map(|k| k.rect).collect::<Vec<_>>(), [[10.0, 10.0, 20.0, 20.0], [35.0, 15.0, 100.0 / 3.0, 10.0], [35.0 + 100.0 / 3.0 + 5.0, 0.0, 200.0 / 3.0, 40.0]]);
    }
    #[test]
    fn columns_scroll_and_pins_float() {
        let e = lay(col().child(el().w_full().h(30.0)).child(col().w_full().grow(1.0).scroll(999.0).children((0..10).map(|i| el().key(format!("{i}")).w_full().h(20.0).on_press(i)))).child(el().size(8.0, 8.0).pin(None, None, Some(2.0), Some(3.0))), 100.0, 130.0);
        assert_eq!((e.kids[1].rect, e.kids[1].scroll), ([0.0, 30.0, 100.0, 100.0], Some(100.0)));
        assert_eq!(e.kids[2].rect, [90.0, 119.0, 8.0, 8.0]);
        assert_eq!(e.hit(5.0, 35.0, &|e| e.action.is_some()).unwrap().key, "5");
        assert!(e.hit(5.0, 10.0, &|e| e.action.is_some()).is_none());
    }
    #[test]
    fn what_appears_stays_in_its_place() {
        let mut p = Painter::new("sans-serif");
        let mut at = |shown: f32| {
            let mut e: El<u8> = col().size(80.0, 40.0).fill([9, 9, 9, 255]).shadow(24.0).child(text("Menu 菜单", 14.0, [255; 4]).w_full()).shown(shown);
            p.begin(200.0, 200.0);
            e.layout(&mut p, 1.3, [20.0, 48.0, 80.0, 40.0]);
            e.paint(&mut p, 1.3, "", false);
            p.quads.iter().map(|q| (q.rect, q.color[3])).collect::<Vec<_>>()
        };
        let rects = |v: &[([f32; 4], u8)]| v.iter().map(|q| q.0).collect::<Vec<_>>();
        let whole = at(1.0);
        for shown in [0.1, 0.5, 0.9] {
            let v = at(shown);
            assert_eq!(rects(&v), rects(&whole));
            assert!(v.iter().zip(&whole).all(|(a, b)| a.1 < b.1));
        }
    }
    #[test]
    fn what_floats_is_lifted_out_of_the_window() {
        let frame = |lifts: bool, veil: bool, gone: bool| {
            let mut p = Painter::new("sans-serif");
            p.begin(300.0, 200.0);
            p.lifts = lifts;
            // It reaches beyond the window, and isn't at a whole point.
            let mut f = col().key("list").floats().pin(Some(200.5), Some(20.0), None, None).size(120.0, 60.0).fill([9, 9, 9, 200]).shadow(24.0).on_press(1).child(text("字", 14.0, [255; 4])).shown(0.5);
            f.gone = gone;
            let mut e: El<u8> = col().size(300.0, 200.0).fill([50, 50, 50, 255]).child(f).children(veil.then(|| el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill([0, 0, 0, 90])));
            e.layout(&mut p, 1.0, [0.0, 0.0, 300.0, 200.0]);
            e.paint(&mut p, 1.0, "", false);
            let l = p.take_lifted();
            (p.quads, l)
        };
        let (whole, none) = frame(false, false, false);
        assert!(none.is_empty() && whole.len() == 4);
        let (rest, l) = frame(true, false, false);
        // The window is as if it weren't there. It's on a surface of its own in full, and only the text is still faint.
        assert_eq!((rest.len(), l.len(), &*l[0].key, l[0].at, l[0].pressed), (1, 1, "list", [200.0, 20.0, 121.0, 60.0], true));
        assert_eq!(l[0].quads.iter().map(|q| q.color[3]).collect::<Vec<_>>(), [102, 200, 127]);
        assert_eq!((l[0].quads[1].rect, l[0].quads[1].clip), ([40.0, 40.0, 121.0, 60.0], [0.0, 0.0, 201.0, 140.0]));
        // Under a dialog's veil it stays where it was, and looks the same as ever.
        let (back, l) = frame(true, true, false);
        let was = frame(false, true, false).0;
        assert!(l.is_empty() && back.len() == was.len() && back.iter().zip(&was).all(|(a, b)| (a.color, a.kind) == (b.color, b.kind) && a.rect.iter().zip(&b.rect).all(|(a, b)| (a - b).abs() <= 1.0) && a.clip[2] <= 300.0));
        // What has closed isn't there any more. How it goes is up to the surface.
        let (rest, l) = frame(true, false, true);
        assert!(rest.len() == 1 && l.is_empty() && frame(false, false, true).0.len() == 4);
    }
    #[test]
    fn long_names_are_cut_where_asked() {
        let mut p = Painter::new("sans-serif");
        let st = Style { size: 14 * 64, bold: false, mono: false };
        let s = "一个特别长的文件名 with words 报告最终版.txt";
        let m = fit(&mut p, s, st, 150.0, Cut::Middle);
        assert!(m[0].starts_with("一个") && m[0].contains('…') && m[0].ends_with(".txt"), "{m:?}");
        let w = fit(&mut p, s, st, 100.0, Cut::Wrap(3));
        assert_eq!(w.len(), 3);
        for l in m.iter().chain(&w) { let room = if m.contains(l) { 151.0 } else { 101.0 }; assert!(p.line(l, st).width <= room, "{l}"); }
        assert_eq!(fit(&mut p, "窄", st, 1.0, Cut::Wrap(9)), ["窄"]);
        // Of a path the name stays for as long as there's room for it.
        let s = "/usr/share/some/folders/name.theme";
        for room in 1..300 {
            let v = fit(&mut p, s, st, room as f32, Cut::Path).remove(0);
            let (whole, name) = (p.line(s, st).width, p.line("name.theme", st).width);
            assert!(p.line(&v, st).width <= room as f32 + 1.0 || room < 20, "{room} {v} {}", p.line(&v, st).width);
            if whole <= room as f32 { assert_eq!(v, s); } else if name <= room as f32 + 0.5 { assert!(v == "name.theme" || v.ends_with("…/name.theme"), "{room} {v}"); } else { assert!(v.contains('…'), "{room} {v}"); }
        }
        assert_eq!(fit(&mut p, "name without folders", st, 80.0, Cut::Path), fit(&mut p, "name without folders", st, 80.0, Cut::Middle));
    }
}
