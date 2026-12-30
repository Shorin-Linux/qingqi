//! Things that open over the window fade in, and what they were fades out.

use std::time::{Duration, Instant};

use crate::design::{STEP, motion};
use crate::el::El;

const IN: f32 = 0.18;
const OUT: f32 = 0.15;

/// One place where something may be open. `S` is what presses do.
pub struct Fade<S> { /** What's open, and for how many seconds. */ now: Option<(u64, f32)>, /** How it looked when it closed, for how long it's been going, and how visible it was. */ old: Option<(El<S>, f32, f32)>, /** The last frame. */ last: Option<Instant> }
impl<S> Default for Fade<S> { fn default() -> Self { Fade { now: None, old: None, last: None } } }

impl<S: Clone> Fade<S> {
    /// Moves on by a frame and notes what's open now. What was is copied from the last frame, where `key` finds it.
    /// True while there's something to animate.
    pub fn update(&mut self, open: Option<u64>, key: impl Fn(u64) -> String, last: &El<S>, hot: &str) -> bool {
        let t = Instant::now();
        let by = self.last.replace(t).map_or(0.0, |l| (t - l).as_secs_f32().min(STEP));
        if let Some(n) = &mut self.now { n.1 += by; }
        if let Some(o) = &mut self.old { o.1 += by; }
        if self.now.map(|n| n.0) != open {
            if let Some((id, _)) = self.now { let k = key(id); if let Some(e) = last.find(&|e| e.key == k) { self.old = Some((e.clone().still(hot), 0.0, self.shown())); } }
            self.now = open.map(|id| (id, 0.0));
        }
        if self.left() == 0.0 { self.old = None; }
        self.old.is_some() || self.shown() < 1.0
    }
    /// Whether this is the first frame of what's open.
    pub fn fresh(&self) -> bool { self.now.is_some_and(|n| n.1 == 0.0) }
    /// How visible what's open is: quickly at first, then settling.
    pub fn shown(&self) -> f32 {
        if !motion() { return 1.0; }
        // The first frame already shows a little, one screen refresh in.
        self.now.map_or(1.0, |(_, t)| 1.0 - (1.0 - ((t + 0.008) / IN).min(1.0)).powi(3))
    }
    /// How visible what was open still is.
    pub fn left(&self) -> f32 { if !motion() { return 0.0; } self.old.as_ref().map_or(0.0, |(_, t, from)| from * (1.0 - t / OUT).max(0.0).powi(2)) }
    pub fn old(&self) -> Option<El<S>> { self.old.as_ref().map(|o| { let mut e = o.0.clone().shown(self.left()); e.gone = true; e }) }
}

/// How long a scroll bar stays once nothing keeps it there.
const REST: Duration = Duration::from_secs(1);

/// Whether a scroll bar is to be seen: while things scroll, and while the pointer is on it. One for each place that scrolls.
#[derive(Default)]
pub struct Bar { /** Where it was scrolled to. None when that's about to be somewhere unrelated. */ at: Option<f32>, held: bool, until: Option<Instant>, /** How far it has come in, up to 1. */ shown: f32, last: Option<Instant>, moving: bool }

impl Bar {
    /// Moves on by a frame. `held` when the pointer is on it or has hold of it.
    pub fn update(&mut self, at: f32, held: bool) {
        let now = Instant::now();
        let by = self.last.replace(now).map_or(0.0, |l| (now - l).as_secs_f32().min(STEP));
        if held || self.held || self.at.is_some_and(|a| a != at) { self.until = Some(now + REST); }
        (self.at, self.held) = (Some(at), held);
        let on = self.until.is_some_and(|t| t > now);
        if !on { self.until = None; }
        self.shown = if !motion() { on as u8 as f32 } else if on { self.shown + by / IN } else { self.shown - by / OUT }.clamp(0.0, 1.0);
        self.moving = self.shown != on as u8 as f32;
    }
    /// How visible it is.
    pub fn shown(&self) -> f32 { 1.0 - (1.0 - self.shown).powi(3) }
    pub fn moving(&self) -> bool { self.moving }
    pub fn held(&self) -> bool { self.held }
    /// When to start fading, unless something happens first.
    pub fn next(&self) -> Option<Instant> { self.until.filter(|_| !self.held) }
    /// Something else is shown now, and its place isn't one that was scrolled to.
    pub fn turn(&mut self) { self.at = None; }
    /// There's nothing to scroll any more.
    pub fn off(&mut self) { *self = Bar::default(); }
    /// Its time has come. Said only once, so nobody is woken again and again if no frame follows it up.
    pub fn due(&mut self, now: Instant) -> bool { let due = self.next().is_some_and(|t| t <= now); if due { self.until = None; } due }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::el::el;
    #[test]
    fn comes_in_and_leaves() {
        let mut f = Fade::<()>::default();
        let tree = el().child(el().key("m-1").on_press(()));
        let at = |f: &mut Fade<()>, v| f.update(v, |i| format!("m-{i}"), &tree, "");
        let wait = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        assert!(!at(&mut f, None) && at(&mut f, Some(1)) && f.shown() < 0.5 && f.old().is_none() && f.fresh());
        // A slow frame doesn't skip it.
        wait(250);
        assert!(at(&mut f, Some(1)) && f.shown() < 0.6 && !f.fresh());
        for _ in 0..9 { wait(26); at(&mut f, Some(1)); }
        assert!(!at(&mut f, Some(1)) && f.shown() == 1.0);
        assert!(at(&mut f, None) && f.left() > 0.8 && f.old().unwrap().action.is_none());
        for _ in 0..8 { wait(26); at(&mut f, None); }
        assert!(!at(&mut f, None) && f.old().is_none());
    }
    #[test]
    fn without_motion_all_is_there_at_once() {
        crate::design::set_motion(false);
        let mut f = Fade::<()>::default();
        let tree = el().child(el().key("m-1").on_press(()));
        assert!(!f.update(Some(1), |i| format!("m-{i}"), &tree, "") && f.shown() == 1.0 && f.fresh());
        assert!(!f.update(None, |i| format!("m-{i}"), &tree, "") && f.old().is_none());
        let mut b = Bar::default();
        b.update(0.0, false);
        b.update(9.0, false);
        assert!(b.shown() == 1.0 && !b.moving() && b.next().is_some());
        crate::design::set_motion(true);
    }
    #[test]
    fn a_scroll_bar_calls_only_once() {
        let mut b = Bar::default();
        b.update(0.0, false);
        b.update(9.0, false);
        let end = Instant::now() + REST;
        assert!(!b.due(Instant::now()) && b.next().is_some());
        assert!(b.due(end) && !b.due(end) && b.next().is_none());
        b.update(20.0, false);
        b.off();
        assert!(b.next().is_none() && !b.moving() && b.shown() == 0.0);
    }
    #[test]
    fn a_scroll_bar_comes_with_scrolling_and_goes_by_itself() {
        let mut b = Bar::default();
        let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
        let settle = |b: &mut Bar, at, held| for _ in 0..12 { wait(26); b.update(at, held); };
        // Neither the first look nor another folder counts as scrolling.
        b.update(0.0, false);
        b.turn();
        b.update(50.0, false);
        assert!(b.shown() == 0.0 && !b.moving() && b.next().is_none());
        b.update(60.0, false);
        assert!(b.moving() && b.next().is_some());
        settle(&mut b, 60.0, false);
        assert!(b.shown() == 1.0 && !b.moving() && b.next().is_some());
        // The pointer on it needs no waking up.
        b.update(60.0, true);
        assert!(b.next().is_none());
        b.update(60.0, false);
        assert!(b.next().is_some_and(|t| t > Instant::now() + REST / 2));
        wait(1010);
        settle(&mut b, 60.0, false);
        assert!(b.shown() == 0.0 && !b.moving() && b.next().is_none());
    }
}
