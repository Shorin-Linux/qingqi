//! The numbers of the desktop's design language that this toolkit draws with, and whether the desktop wants motion at all.
//!
//! The user can change them for all programs in `~/.config/qingqi/design.conf`, and for one in `~/.config/<its name>/design.conf`.
//! A system has the same for everybody in `XDG_CONFIG_DIRS`, which is `/etc/xdg` where nothing else is said.

mod file;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

pub use file::{KEYS, Key, read};
pub(crate) use file::Watch;

/// Seconds and shares. A program can start from others than these.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Design {
    /// How much further than its radius a corner reaches along each edge, in radii, from 0 to 1. A superellipse then goes over into the edges without a visible seam. At 0 it's a circle's.
    pub smoothing: f32,
    /// A menu that opens grows for this long, from this size, this quickly. Agreed is none of it: it's all there at once.
    pub open: f32, pub open_from: f32, pub open_ease: [f32; 4],
    /// Meanwhile what's written on it goes from this visible to fully visible.
    pub ink: f32, pub ink_from: f32,
    /// One that closes shrinks for this long, to this size, while what's written on it fades away.
    pub close: f32, pub close_to: f32, /** All of it fades, and not only what's written on it. Not where it's seen through. */ pub close_all: bool,
    /// How much of a menu's own ground there is, from 0 to 1, where the compositor blurs what's behind it. Elsewhere it's all there, and what's on it always is.
    pub ground: f32,
    /// The text that explains something the pointer rests on.
    pub hint: Hint,
}
/// How long the pointer has to rest, how fast the text comes in, and how it's set: its corners, its size, the height of a line, the
/// room around it, how wide it gets, how far it is from what it's about and from the window's edges, and its shadow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hint { pub after: f32, pub fade: f32, pub radius: f32, pub text: f32, pub line: f32, pub pad: (f32, f32), pub widest: f32, pub gap: f32, pub edge: f32, pub shadow: f32 }
impl Design { pub const AGREED: Self = Design { smoothing: 0.45, open: 0.0, open_from: 0.94, open_ease: [0.22, 1.0, 0.36, 1.0], ink: 0.0, ink_from: 0.4, close: 0.12, close_to: 0.95, close_all: true, ground: 1.0, hint: Hint { after: 0.35, fade: 0.1, radius: 10.0, text: 12.0, line: 18.0, pad: (11.0, 7.0), widest: 300.0, gap: 6.0, edge: 8.0, shadow: 20.0 } }; }
impl Default for Design { fn default() -> Self { Self::AGREED } }

/// The most time one frame moves things by. After a slow one they go on from where they were seen.
pub(crate) const STEP: f32 = 0.025;

thread_local! {
    static MOTION: Cell<bool> = const { Cell::new(true) };
    /// What's drawn with, and what of that comes from the program.
    static DESIGN: Cell<Design> = const { Cell::new(Design::AGREED) }; static BASE: Cell<Design> = const { Cell::new(Design::AGREED) };
    static FILES: RefCell<Option<file::Files>> = const { RefCell::new(None) };
}
/// What everything is drawn with from now on, as far as the user's files say nothing else. For the thread the window is on.
pub fn set(d: Design) { BASE.set(d); DESIGN.set(FILES.with_borrow(|f| f.as_ref().map_or(d, |f| f.over(d)))); }
/// Reads the user's files, or reads them again. The window does it when it opens and whenever they change. True if that changes how things look.
pub(crate) fn load() -> bool { load_unless(|| false) }
fn load_unless(came: impl Fn() -> bool) -> bool {
    let Some(wrong) = FILES.with_borrow_mut(|f| f.get_or_insert_with(file::Files::new).look(came)) else { return false };
    qingqi_core::config::tell(&wrong);
    let old = get();
    set(BASE.get());
    get() != old
}
fn paths() -> Vec<PathBuf> { FILES.with_borrow_mut(|f| f.get_or_insert_with(file::Files::new).paths()) }
pub fn get() -> Design { DESIGN.get() }
/// Whether menus grow and things fade. Without it everything is there, or gone, at once. For the thread the window is on.
pub fn set_motion(on: bool) { MOTION.set(on); }
pub fn motion() -> bool { MOTION.get() }

/// How far something is that takes `all`, up to 1. What takes no time is there at once.
fn part(t: f32, all: f32) -> f32 { if t < all { t / all } else { 1.0 } }
/// How large a menu is, and how visible what's on it, this many seconds after it opened. None once it's all there.
pub(crate) fn opening(t: f32) -> Option<(f32, f32)> { let d = get(); (t < d.open.max(d.ink)).then(|| (d.open_from + (1.0 - d.open_from) * bezier(d.open_ease, part(t, d.open)), d.ink_from + (1.0 - d.ink_from) * part(t, d.ink))) }
/// Whether menus are still seen for a moment as they close.
pub(crate) fn closes() -> bool { motion() && get().close > 0.0 }
/// The same as `opening` after it began to close, from how it was then. None once it's gone.
pub(crate) fn closing(from: (f32, f32), t: f32) -> Option<(f32, f32)> { let d = get(); (t < d.close).then(|| { let f = part(t, d.close); (from.0 * (1.0 - (1.0 - d.close_to) * f), from.1 * (1.0 - f)) }) }

/// The curve CSS calls `cubic-bezier`.
pub(crate) fn bezier([x1, y1, x2, y2]: [f32; 4], x: f32) -> f32 {
    if x >= 1.0 { return 1.0; }
    let at = |a: f32, b: f32, t: f32| { let u = 1.0 - t; 3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..16 { let t = (low + high) / 2.0; if at(x1, x2, t) < x { low = t; } else { high = t; } }
    at(y1, y2, (low + high) / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// With times to open in.
    fn grows() -> Design { Design { open: 0.13, ink: 0.08, ..Design::default() } }
    #[test]
    fn menus_are_there_at_once_and_shrink() {
        assert_eq!((opening(0.0), closing((1.0, 1.0), 0.0), closing((1.0, 1.0), 0.12), closes()), (None, Some((1.0, 1.0)), None, true));
    }
    #[test]
    fn menus_can_grow() {
        set(grows());
        assert_eq!(opening(0.0).map(|m| ((m.0 * 1000.0).round(), m.1)), Some((940.0, 0.4)));
        assert_eq!((opening(0.08).unwrap().1, opening(0.13), closing((1.0, 1.0), 0.12)), (1.0, None, None));
        // What browsers give for this curve.
        for (x, y) in [(0.1, 0.3976), (0.25, 0.7750), (0.5, 0.9670), (0.9, 0.9999)] { let v = bezier(Design::default().open_ease, x); assert!((v - y).abs() < 0.02, "{x}: {v}"); }
        let steps: Vec<_> = (0..13).map(|i| opening(i as f32 / 100.0).unwrap().0).collect();
        assert!(steps.is_sorted() && steps.iter().all(|s| (0.94..=1.0).contains(s)));
        // One that's closed while it opens goes on from there.
        let half = opening(0.02).unwrap();
        assert_eq!(closing(half, 0.0), Some(half));
        let end = closing(half, 0.1199).unwrap();
        assert!(end.0 < half.0 && end.0 > half.0 * 0.949 && end.1 < 0.01);
        set(Design::default());
    }
    #[test]
    fn what_takes_no_time_doesnt_move() {
        let with = |open, ink, close| set(Design { open, ink, close, ..Design::default() });
        with(0.0, 0.0, 0.0);
        assert_eq!((opening(0.0), closing((1.0, 1.0), 0.0), closes()), (None, None, false));
        // Only the text fades, or only the size changes.
        with(0.0, 0.08, 0.07);
        assert_eq!((opening(0.0), opening(0.08), closes()), (Some((1.0, 0.4)), None, true));
        with(0.13, 0.0, 0.07);
        assert_eq!(opening(0.0).map(|m| ((m.0 * 1000.0).round(), m.1)), Some((940.0, 1.0)));
        // Text that takes longer than the menu gets to its end too.
        with(0.05, 0.2, 0.07);
        assert!(opening(0.19).is_some_and(|m| m.0 == 1.0 && m.1 > 0.9 && m.1 < 1.0) && opening(0.2).is_none());
        for ease in [[0.0; 4], [1.0; 4], [1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 1.0, 0.0]] { set(Design { open_ease: ease, ..grows() }); for i in 0..13 { let m = opening(i as f32 / 100.0).unwrap(); assert!((0.93999..=1.0).contains(&m.0), "{ease:?} {i} {m:?}"); } }
        set(Design::default());
    }
}
