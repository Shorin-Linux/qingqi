//! A number that doesn't jump: a width, a place, how far something is open.

use std::time::Instant;

use crate::design::{bezier, get, motion};

/// On its way from where it was to where it belongs, as fast at first as the design's menus.
#[derive(Clone, Copy, Debug)]
pub struct Way { from: f32, to: f32, long: f32, since: Option<Instant> }
impl Way {
    /// It takes this many seconds, however far it is.
    pub fn new(at: f32, long: f32) -> Self { Way { from: at, to: at, long, since: None } }
    /// From wherever it is now.
    pub fn go(&mut self, to: f32) { if to != self.to { (self.from, self.to, self.since) = (self.now(), to, Some(Instant::now())); } }
    /// There at once, as when it follows the pointer.
    pub fn put(&mut self, at: f32) { *self = Way::new(at, self.long); }
    pub fn end(&self) -> f32 { self.to }
    pub fn now(&self) -> f32 { self.after(self.since.map_or(f32::MAX, |s| s.elapsed().as_secs_f32())) }
    fn after(&self, t: f32) -> f32 { if t >= self.long || !motion() { self.to } else { self.from + (self.to - self.from) * bezier(get().open_ease, t / self.long) } }
    pub fn moving(&self) -> bool { motion() && self.since.is_some_and(|s| s.elapsed().as_secs_f32() < self.long) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gets_there_from_wherever_it_is() {
        let mut w = Way::new(10.0, 0.2);
        assert!(w.now() == 10.0 && !w.moving());
        w.go(20.0);
        assert!(w.moving() && w.end() == 20.0 && (w.after(0.0) - 10.0).abs() < 0.1 && w.after(0.2) == 20.0);
        let v: Vec<f32> = (0..=10).map(|i| w.after(i as f32 * 0.02)).collect();
        assert!(v.windows(2).all(|p| p[0] < p[1]) && v[3] > 15.0, "{v:?}");
        // Back again before it was there: no jump.
        let at = w.now();
        w.go(10.0);
        assert!((w.after(0.0) - at).abs() < 2.0);
        w.go(10.0);
        w.put(3.0);
        assert!(w.now() == 3.0 && !w.moving());
    }
}
