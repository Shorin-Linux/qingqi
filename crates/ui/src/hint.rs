//! A short text that explains what the pointer rests on, for anything that carries one (`El::hint`). It comes after a moment,
//! for what's beside that right away, and goes with a press, a key or the pointer.
//!
//! Nothing runs while there's nothing to explain. How it looks and how long it takes is in `design::Hint`.

use std::time::{Duration, Instant};

use crate::design::{self, STEP, motion};
use crate::el::{Color, Cut, El, Rect, row, text};
use crate::font::Style;
use crate::paint::Painter;

/// What there's something to say about.
#[derive(Clone, PartialEq, Debug)]
pub struct About { /** Which one it is. */ pub key: String, pub text: Box<str>, /** Where it is, from the window's corner. */ pub at: Rect, /** What it's in that mustn't be covered, such as a menu. The text is beside that. */ pub within: Option<Rect> }
impl About { pub fn of<S>(e: &El<S>) -> Option<Self> { Some(About { key: e.key.clone(), text: e.hint.clone()?, at: e.rect, within: None }) } }

#[derive(Default)]
pub struct Hint { /** What's explained, or was until just now. */ on: Option<About>, up: bool, /** How far it has come in, up to 1. */ shown: f32, last: Option<Instant>, /** What's to be explained once this time comes. */ next: Option<(About, Instant)>, /** What isn't any more, until the pointer has been elsewhere. */ enough: Option<String> }

impl Hint {
    /// Says what the pointer rests on now, or what was chosen with the keys. True if it has to be drawn.
    pub fn over(&mut self, what: Option<About>) -> bool {
        if self.enough.is_some() && self.enough.as_ref() != what.as_ref().map(|a| &a.key) { self.enough = None; }
        let Some(a) = what.filter(|_| self.enough.is_none()) else { self.next = None; return std::mem::take(&mut self.up); };
        if self.up { let new = self.on.as_ref() != Some(&a); self.on = Some(a); return new; }
        match &mut self.next { Some((o, _)) if o.key == a.key => *o = a, n => *n = Some((a, Instant::now() + Duration::from_secs_f32(design::get().hint.after))) }
        false
    }
    /// To be asked whenever there's a new picture: what's under the pointer may have moved or gone without it. Nothing begins by that.
    pub fn still(&mut self, what: impl FnOnce() -> Option<About>) { if self.up || self.next.is_some() { self.over(what()); } }
    /// After a press or a key it's not wanted any more. True if it has to be drawn.
    pub fn enough(&mut self) -> bool {
        let up = std::mem::take(&mut self.up);
        if let Some(a) = self.next.take().map(|n| n.0).or_else(|| self.on.clone().filter(|_| up)) { self.enough = Some(a.key); }
        up
    }
    /// When it comes.
    pub fn next(&self) -> Option<Instant> { self.next.as_ref().map(|n| n.1) }
    /// Its time has come. True if it has to be drawn.
    pub fn due(&mut self, now: Instant) -> bool {
        if self.next().is_none_or(|t| t > now) { return false; }
        (self.on, self.up, self.shown, self.last) = (self.next.take().map(|n| n.0), true, 0.0, None);
        true
    }
    /// What it says, if anything can be seen of it.
    pub fn text(&self) -> Option<&str> { self.on.as_ref().filter(|_| self.up || self.shown > 0.0).map(|a| &*a.text) }
    /// Whether the next frame looks different by itself.
    pub fn moving(&self) -> bool { self.on.is_some() && self.shown != self.up as u8 as f32 }

    /// Moves on by a frame and puts it into its place in a window of this size. It's to be painted over everything else.
    pub fn view<S>(&mut self, p: &mut Painter, k: f32, size: (f32, f32), back: Color, ink: Color, edge: Color) -> Option<El<S>> {
        let (now, d) = (Instant::now(), design::get().hint);
        // The first frame already shows a little.
        let by = self.last.replace(now).map_or(0.016, |l| (now - l).as_secs_f32().min(STEP)) / d.fade.max(0.001);
        // One that's lifted closes like a menu, which isn't done here.
        self.shown = if !motion() || p.lifts && !self.up { self.up as u8 as f32 } else if self.up { (self.shown + by).min(1.0) } else { (self.shown - by).max(0.0) };
        if self.shown == 0.0 && !self.up { (self.on, self.last) = (None, None); }
        let a = self.on.as_ref()?;
        let most = d.widest.min(size.0 - d.edge * 2.0).max(d.pad.0 * 2.0 + d.text);
        let line = p.line(&a.text, Style { size: (d.text * k * 64.0) as i32, bold: false, mono: false }).width / k;
        let w = (line + d.pad.0 * 2.0).ceil().min(most);
        let mut e = row().w(w).px(d.pad.0).py(d.pad.1).radius(d.radius).fill(back).border(edge).shadow(d.shadow).shown(self.shown).key("hint").floats().child(text(&*a.text, d.text, ink).grow(1.0).line(d.line).cut(Cut::Wrap(20)));
        let h = e.high(p, k, w);
        let [x, y] = place(a, (w, h), size, d.gap, d.edge);
        e.layout(p, k, [x, y, w, h]);
        Some(e)
    }
}

/// Beside what it's in, and otherwise above what it's about and even with its right edge. Where that would leave the window, on the other side.
fn place(a: &About, (w, h): (f32, f32), size: (f32, f32), gap: f32, edge: f32) -> [f32; 2] {
    let within = |v: f32, len: f32, all: f32| v.min(all - edge - len).max(edge);
    let over = |r: Rect| if r[1] - gap - h >= edge { r[1] - gap - h } else { within(r[1] + r[3] + gap, h, size.1) };
    let r = a.at;
    let Some(m) = a.within else { return [within(r[0] + r[2] - w, w, size.0), over(r)] };
    let y = within(r[1] + (r[3] - h) / 2.0, h, size.1);
    if m[0] - gap - w >= edge { [m[0] - gap - w, y] } else if m[0] + m[2] + gap + w <= size.0 - edge { [m[0] + m[2] + gap, y] } else { [within(m[0] + m[2] - w, w, size.0), over(m)] }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn about(key: &str) -> Option<About> { Some(About { key: key.into(), text: format!("about {key}").into(), at: [100.0, 100.0, 50.0, 20.0], within: None }) }

    #[test]
    fn goes_with_what_its_about() {
        let mut h = Hint::default();
        h.still(|| about("a"));
        assert!(h.next().is_none());
        h.over(about("a"));
        h.still(|| None);
        assert!(h.next().is_none() && h.text().is_none());
        h.over(about("a"));
        assert!(h.due(h.next().unwrap()));
        h.still(|| about("b"));
        assert!(h.up && h.text() == Some("about b"));
        h.still(|| None);
        assert!(!h.up);
    }
    #[test]
    fn comes_after_a_moment_and_then_follows() {
        let mut h = Hint::default();
        assert!(!h.over(None) && h.next().is_none() && !h.moving());
        assert!(!h.over(about("a")));
        let t = h.next().unwrap();
        // Moving about on it doesn't start it anew.
        h.over(about("a"));
        assert!(h.next() == Some(t) && !h.due(t - Duration::from_millis(1)) && h.text().is_none());
        assert!(h.due(t) && h.moving() && h.text() == Some("about a") && h.next().is_none());
        // What's beside it is explained at once, and the same again changes nothing.
        assert!(h.over(about("b")) && h.text() == Some("about b") && h.next().is_none() && !h.over(about("b")));
        assert!(h.over(None) && h.next().is_none());
        // After that it takes its time again.
        assert!(!h.over(about("a")) && h.next().is_some());
    }
    #[test]
    fn a_press_ends_it_until_the_pointer_was_elsewhere() {
        let mut h = Hint::default();
        h.over(about("a"));
        assert!(!h.enough() && h.next().is_none());
        assert!(!h.over(about("a")) && h.next().is_none());
        assert!(!h.over(about("b")) && h.next().is_some());
        h.due(h.next().unwrap());
        assert!(h.enough() && !h.over(about("b")) && h.next().is_none());
        assert!(!h.over(None) && !h.over(about("b")) && h.next().is_some());
        // Nothing to end.
        let mut h = Hint::default();
        assert!(!h.enough() && !h.over(about("a")) && h.next().is_some());
    }
    #[test]
    fn stays_in_the_window_and_off_what_it_is_in() {
        let size = (600.0, 400.0);
        let at = |r: Rect, m: Option<Rect>, b: (f32, f32)| place(&About { key: String::new(), text: "".into(), at: r, within: m }, b, size, 6.0, 8.0);
        assert_eq!(at([500.0, 100.0, 80.0, 28.0], None, (200.0, 32.0)), [380.0, 62.0]);
        assert_eq!(at([10.0, 10.0, 34.0, 34.0], None, (200.0, 32.0)), [8.0, 50.0]);
        let m = [440.0, 100.0, 152.0, 76.0];
        assert_eq!(at([446.0, 106.0, 140.0, 32.0], Some(m), (300.0, 32.0)), [134.0, 106.0]);
        assert_eq!(at([26.0, 106.0, 140.0, 32.0], Some([20.0, 100.0, 152.0, 76.0]), (300.0, 32.0)), [178.0, 106.0]);
        // Room on neither side.
        assert_eq!(at([206.0, 106.0, 140.0, 32.0], Some([200.0, 100.0, 152.0, 76.0]), (300.0, 32.0)), [52.0, 62.0]);
        assert_eq!(at([206.0, 16.0, 140.0, 32.0], Some([200.0, 10.0, 152.0, 76.0]), (300.0, 32.0)), [52.0, 92.0]);
    }
    #[test]
    fn long_ones_take_several_lines() {
        let mut p = Painter::new("sans-serif");
        let mut h = Hint::default();
        let mut e = |t: &str| { h.over(None); h.over(Some(About { text: t.into(), key: t.into(), ..about("x").unwrap() })); h.due(h.next().unwrap()); p.begin(900.0, 900.0); h.view::<u8>(&mut p, 1.0, (900.0, 900.0), [1; 4], [2; 4], [3; 4]).unwrap().rect };
        let (short, long) = (e("短"), e(&"用户制作并上传的软件包".repeat(5)));
        assert!(short[2] < 40.0 && short[3] == 32.0, "{short:?}");
        assert!(long[2] == 300.0 && long[3] > 60.0, "{long:?}");
    }
}
