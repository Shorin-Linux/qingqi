//! The numbers of the desktop's design language that this toolkit draws with, and whether the desktop wants motion at all.

use std::cell::Cell;

/// How much further than its radius a corner reaches along each edge, in radii. A superellipse then goes over into the edges without a visible seam.
pub const SMOOTH: f32 = 0.45;

/// A menu that opens grows from this size, in this many seconds, this quickly.
pub const OPEN: f32 = 0.13;
pub const OPEN_FROM: f32 = 0.94;
pub const OPEN_EASE: [f32; 4] = [0.22, 1.0, 0.36, 1.0];
/// Meanwhile what's written on it goes from this visible to fully visible.
pub const INK: f32 = 0.08;
pub const INK_FROM: f32 = 0.4;
/// One that closes shrinks to this size, while what's written on it fades away.
pub const CLOSE: f32 = 0.07;
pub const CLOSE_TO: f32 = 0.96;

/// The most time one frame moves things by. After a slow one they go on from where they were seen.
pub(crate) const STEP: f32 = 0.025;

thread_local! { static MOTION: Cell<bool> = const { Cell::new(true) }; }
/// Whether menus grow and things fade. Without it everything is there, or gone, at once. For the thread the window is on.
pub fn set_motion(on: bool) { MOTION.set(on); }
pub fn motion() -> bool { MOTION.get() }

/// How large a menu is, and how visible what's on it, this many seconds after it opened. None once it's all there.
pub(crate) fn opening(t: f32) -> Option<(f32, f32)> { (t < OPEN).then(|| (OPEN_FROM + (1.0 - OPEN_FROM) * bezier(OPEN_EASE, t / OPEN), INK_FROM + (1.0 - INK_FROM) * (t / INK).min(1.0))) }
/// The same after it began to close, from how it was then. None once it's gone.
pub(crate) fn closing(from: (f32, f32), t: f32) -> Option<(f32, f32)> { let f = t / CLOSE; (f < 1.0).then(|| (from.0 * (1.0 - (1.0 - CLOSE_TO) * f), from.1 * (1.0 - f))) }

/// The curve CSS calls `cubic-bezier`.
fn bezier([x1, y1, x2, y2]: [f32; 4], x: f32) -> f32 {
    let at = |a: f32, b: f32, t: f32| { let u = 1.0 - t; 3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..16 { let t = (low + high) / 2.0; if at(x1, x2, t) < x { low = t; } else { high = t; } }
    at(y1, y2, (low + high) / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menus_grow_and_shrink_as_agreed() {
        assert_eq!(opening(0.0).map(|m| ((m.0 * 1000.0).round(), m.1)), Some((940.0, 0.4)));
        assert_eq!((opening(0.08).unwrap().1, opening(OPEN), closing((1.0, 1.0), CLOSE)), (1.0, None, None));
        // What browsers give for this curve.
        for (x, y) in [(0.1, 0.3976), (0.25, 0.7750), (0.5, 0.9670), (0.9, 0.9999)] { let v = bezier(OPEN_EASE, x); assert!((v - y).abs() < 0.02, "{x}: {v}"); }
        let steps: Vec<_> = (0..13).map(|i| opening(i as f32 / 100.0).unwrap().0).collect();
        assert!(steps.is_sorted() && steps.iter().all(|s| (0.94..=1.0).contains(s)));
        // One that's closed while it opens goes on from there.
        let half = opening(0.02).unwrap();
        assert_eq!(closing(half, 0.0), Some(half));
        let end = closing(half, 0.0699).unwrap();
        assert!(end.0 < half.0 && end.0 > half.0 * 0.959 && end.1 < 0.01);
    }
}
