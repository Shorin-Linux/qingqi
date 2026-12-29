//! A place that scrolls: with the wheel, with fingers on a touchpad and going on from there, and by its bar.

use std::time::{Duration, Instant};

use crate::fade::Bar;

#[derive(Default)]
pub struct Scroll { /** How far it's scrolled, in points. */ pub at: f32, /** How much is in sight. */ pub view: f32, /** How high all of it is. */ pub total: f32, /** Whether its bar shows. */ pub bar: Bar, target: Option<f32>, speed: f32, moved: Option<Instant>, tick: Option<Instant> }

impl Scroll {
    pub fn most(&self) -> f32 { (self.total - self.view).max(0.0) }
    /// Says how much there is and how much of it is in sight.
    pub fn fit(&mut self, view: f32, total: f32) { (self.view, self.total) = (view, total); self.at = self.at.clamp(0.0, self.most()); }
    fn stop(&mut self) { (self.target, self.speed, self.tick) = (None, 0.0, None); }
    /// Goes there at once.
    pub fn to(&mut self, at: f32) { self.stop(); self.at = at.clamp(0.0, self.most()); }
    /// Goes no further than it takes to have this part in sight, with some room around.
    pub fn show(&mut self, y: f32, h: f32, room: f32) { let at = self.at.min(y - room).max(y + h + room - self.view); self.to(at); }

    /// What the window's `Event::Scroll` says.
    pub fn wheel(&mut self, dy: f32, wheel: bool, end: bool) {
        let now = Instant::now();
        if wheel { let from = self.target.unwrap_or(self.at); self.speed = 0.0; self.target = Some((from + dy * 6.0).clamp(0.0, self.most())); }
        else if end { if self.speed.abs() < 80.0 || self.moved.is_none_or(|t| t.elapsed() > Duration::from_millis(60)) { self.speed = 0.0; } }
        else {
            let dt = self.moved.map_or(1.0, |t| (now - t).as_secs_f32()).clamp(0.002, 1.0);
            (self.target, self.tick) = (None, None);
            self.speed = self.speed * 0.6 + dy / dt * 0.4;
            self.at = (self.at + dy).clamp(0.0, self.most());
            self.moved = Some(now);
            return;
        }
        self.moved = None;
        if self.tick.is_none() { self.tick = Some(now); }
    }
    /// Moves on by a frame. True while there's more to do.
    pub fn glide(&mut self) -> bool {
        let Some(t) = self.tick else { return false };
        // The first step comes after any pause, and shouldn't jump.
        let (dt, most) = (t.elapsed().as_secs_f32().clamp(0.003, 0.02), self.most());
        self.tick = Some(Instant::now());
        let more = if let Some(to) = self.target { let to = to.min(most); self.at += (to - self.at) * (1.0 - (-dt * 18.0).exp()); if (to - self.at).abs() < 0.4 { self.at = to; false } else { true } }
            else { self.at += self.speed * dt; self.speed *= (-dt * 3.5).exp(); self.speed.abs() > 25.0 && self.at > 0.0 && self.at < most };
        self.at = self.at.clamp(0.0, most);
        if !more { self.stop(); }
        more
    }

    /// The bar's handle: its top and height, if there's anything to scroll.
    pub fn handle(&self) -> Option<(f32, f32)> {
        if self.most() < 1.0 { return None; }
        let h = (self.view * self.view / self.total).clamp(36.0, self.view.max(36.0));
        Some((self.at / self.most() * (self.view - h), h))
    }
    /// How far below the handle's top it's held when it's pressed at `y`. Beside it, it comes to there.
    pub fn grab(&self, y: f32) -> f32 { match self.handle() { Some((top, h)) if y < top || y > top + h => h / 2.0, Some((top, _)) => y - top, None => 0.0 } }
    pub fn drag(&mut self, y: f32, grab: f32) { if let Some((_, h)) = self.handle() { self.to((y - grab) / (self.view - h).max(1.0) * self.most()); } }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(v: f32) -> Scroll { let mut s = Scroll::default(); s.fit(100.0, 500.0); s.to(v); s }

    #[test]
    fn stays_within_what_there_is() {
        let mut s = at(900.0);
        assert_eq!(s.at, 400.0);
        s.fit(100.0, 300.0);
        assert_eq!(s.at, 200.0);
        s.fit(100.0, 50.0);
        assert_eq!((s.at, s.handle()), (0.0, None));
        s.wheel(9.0, false, false);
        assert_eq!(s.at, 0.0);
    }
    #[test]
    fn brings_things_into_sight() {
        let mut s = at(150.0);
        s.show(200.0, 20.0, 5.0);
        assert_eq!(s.at, 150.0);
        s.show(300.0, 20.0, 5.0);
        assert_eq!(s.at, 225.0);
        s.show(0.0, 20.0, 5.0);
        assert_eq!(s.at, 0.0);
    }
    #[test]
    fn the_wheel_gets_where_it_wants() {
        let mut s = at(0.0);
        s.wheel(10.0, true, false);
        s.wheel(10.0, true, false);
        let mut n = 0;
        while s.glide() { std::thread::sleep(Duration::from_millis(4)); n += 1; assert!(n < 500); }
        assert_eq!(s.at, 120.0);
    }
    #[test]
    fn the_handle_follows_the_pointer() {
        let mut s = at(0.0);
        let (top, h) = s.handle().unwrap();
        let g = s.grab(top + 5.0);
        s.drag(50.0, g);
        assert!((s.handle().unwrap().0 - 45.0).abs() < 0.01);
        let g = s.grab(99.0);
        assert_eq!(g, h / 2.0);
        s.drag(500.0, g);
        assert_eq!(s.at, 400.0);
    }
}
