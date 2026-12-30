//! The buttons of a window that has to draw its own title bar, since the compositor leaves it to the program.
//!
//! There's no bar of its own: they go into the toolbar the program has anyway, and what's free there moves the window.
//! Which there are, and on which side, is up to the desktop's `button-layout`. A program without a toolbar gets a plain
//! one above its window, see `Program::bars`.

use std::cell::RefCell;
use std::rc::Rc;

use qingqi_core::lang::tr;
use qingqi_core::theme::Bars;

use crate::el::{Color, El, el, picture, row};
use crate::paint::Pixels;
use crate::widgets::{path, symbol};

/// How large a button is, its sign, what's between two of them, and between them and the window's edge.
pub const SIZE: f32 = 32.0;
const SIGN: f32 = 16.0;
const GAP: f32 = 2.0;
const EDGE: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control { Minimize, Maximize, Close }

/// What a press beside the buttons does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Does { Nothing, Maximize, Minimize, Menu }
/// `usual`: what it is where the desktop doesn't say.
pub(crate) fn does(s: &str, usual: Does) -> Does {
    match s { "" => usual, "minimize" => Does::Minimize, "menu" => Does::Menu, _ if s.starts_with("toggle-maximize") => Does::Maximize, _ => Does::Nothing }
}

/// The buttons there are right now, as `Window::bar` gives them.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Bar { /** At the left, and at the right. */ sides: [Vec<Control>; 2], /** It's as large as it gets, and goes back from there. */ large: bool, scale: f32 }

/// Which buttons there are on both sides. Only the one that closes is there if this can't be read.
fn sides(s: Option<&str>) -> [Vec<Control>; 2] {
    let usual = || [vec![], vec![Control::Close]];
    let Some(s) = s else { return usual() };
    let (mut any, mut odd) = (vec![], false);
    let (a, b) = s.split_once(':').unwrap_or((s, ""));
    let v = [a, b].map(|s| s.split(',').map(str::trim).filter(|n| !n.is_empty()).filter_map(|n| {
        let c = match n { "minimize" => Control::Minimize, "maximize" => Control::Maximize, "close" => Control::Close, "appmenu" | "menu" | "icon" | "spacer" => return None, _ => { odd = true; return None; } };
        (!any.contains(&c)).then(|| { any.push(c); c })
    }).collect::<Vec<_>>());
    if any.is_empty() && odd { usual() } else { v }
}

impl Bar {
    pub(crate) fn new(b: &Bars, can: impl Fn(Control) -> bool, large: bool, scale: f32) -> Self {
        Bar { sides: sides(b.layout.as_deref()).map(|v| v.into_iter().filter(|c| can(*c)).collect()), large, scale }
    }
    /// One as `button-layout` says, for tests without a window.
    pub fn like(layout: &str) -> Self { Self::new(&Bars { layout: Some(layout.into()), ..Bars::default() }, |_| true, false, 1.0) }
    /// How much of the window's width they take at the left and at the right, with what's between them and the edge.
    pub fn wide(&self) -> (f32, f32) {
        let one = |v: &[Control]| if v.is_empty() { 0.0 } else { v.len() as f32 * (SIZE + GAP) - GAP + EDGE };
        (one(&self.sides[0]), one(&self.sides[1]))
    }
    /// Those of one side. `act` is what a press does: `Window::control`, in the end.
    fn buttons<S>(&self, side: usize, ink: Color, hover: Color, act: &impl Fn(Control) -> S) -> Option<El<S>> {
        let v = &self.sides[side];
        if v.is_empty() { return None; }
        let one = |c: &Control| {
            let (key, name) = match c {
                Control::Minimize => ("bar-minimize", tr("Minimize", "最小化")),
                Control::Maximize if self.large => ("bar-maximize", tr("Restore", "还原")),
                Control::Maximize => ("bar-maximize", tr("Maximize", "最大化")),
                Control::Close => ("bar-close", tr("Close", "关闭")),
            };
            row().key(key).label(name).hint(name).size(SIZE, SIZE).center().radius(SIZE / 2.0).hover(hover).on_press(act(*c))
                .child(picture(Some(sign(*c, self.large, self.scale)), SIGN, ink))
        };
        let e = row().h(SIZE).gap(GAP).children(v.iter().map(one));
        Some(if side == 0 { e.pl(EDGE) } else { e.pr(EDGE) })
    }
    /// The program's toolbar with the buttons beside it. It has what `wide` leaves of the window.
    pub fn around<S>(&self, toolbar: El<S>, ink: Color, hover: Color, act: impl Fn(Control) -> S) -> El<S> {
        row().w_full().center_y().grip().children(self.buttons(0, ink, hover, &act)).child(toolbar.grow(1.0)).children(self.buttons(1, ink, hover, &act))
    }
    /// The bar of a window without a toolbar.
    pub(crate) fn plain(&self, title: El<Control>, ink: Color, hover: Color) -> El<Control> {
        let (a, b) = self.wide();
        let room = a.max(b) + EDGE;
        self.around(el().h(1.0), ink, hover, |c| c).h(crate::window::LID).child(row().pin(Some(room), Some(0.0), Some(room), Some(0.0)).center_y().child(title.grow(1.0)))
    }
}

/// The signs, for as long as they're wanted in that size.
fn sign(c: Control, large: bool, scale: f32) -> Rc<Pixels> {
    thread_local! { static MADE: RefCell<Vec<Rc<Pixels>>> = const { RefCell::new(vec![]) }; }
    let px = (SIGN * scale).round().max(1.0) as u32;
    let (n, d) = match c {
        Control::Minimize => (0, "M3 8h10"),
        Control::Maximize if large => (1, "M5.5 3.5h5a2 2 0 0 1 2 2v5M3.5 7.5a2 2 0 0 1 2-2h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2h-3a2 2 0 0 1-2-2z"),
        Control::Maximize => (2, "M3.5 5.5a2 2 0 0 1 2-2h5a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2h-5a2 2 0 0 1-2-2z"),
        Control::Close => (3, "M4 4l8 8M12 4l-8 8"),
    };
    // Numbers no program gives its own.
    let id = 0xf000_0000 | n << 16 | px;
    MADE.with_borrow_mut(|v| {
        v.retain(|p| p.w == px);
        if let Some(p) = v.iter().find(|p| p.id == id) { return p.clone(); }
        let lines = path(d);
        let p = Rc::new(symbol(id, px, SIGN, &lines.iter().map(|l| (&l[..], 1.7)).collect::<Vec<_>>()));
        v.push(p.clone());
        p
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Control::*;

    #[test]
    fn the_desktop_says_which_buttons() {
        let of = |s: &str| sides(Some(s));
        assert_eq!(of("appmenu:minimize,maximize,close"), [vec![], vec![Minimize, Maximize, Close]]);
        assert_eq!(of("close,minimize:maximize"), [vec![Close, Minimize], vec![Maximize]]);
        assert_eq!(of(" close , close :close,icon"), [vec![Close], vec![]]);
        assert_eq!(of("close"), [vec![Close], vec![]]);
        // None at all, if that's what's said.
        for s in ["", ":", "appmenu:", ":menu"] { assert_eq!(of(s), [vec![], vec![]], "{s}"); }
        // Something else altogether.
        for s in ["what", "a:b", "::::x"] { assert_eq!(of(s), [vec![], vec![Close]], "{s}"); }
        assert_eq!(of("what:maximize"), [vec![], vec![Maximize]]);
        assert_eq!(sides(None), [vec![], vec![Close]]);
    }
    #[test]
    fn presses_do_what_the_desktop_says() {
        assert_eq!(["", "toggle-maximize", "toggle-maximize-vertically", "minimize", "menu", "none", "lower"].map(|s| does(s, Does::Menu)), [Does::Menu, Does::Maximize, Does::Maximize, Does::Minimize, Does::Menu, Does::Nothing, Does::Nothing]);
    }
    #[test]
    fn buttons_are_never_pushed_out() {
        let bar = Bar::new(&Bars { layout: Some("close:minimize,maximize".into()), ..Bars::default() }, |c| c != Minimize, false, 1.0);
        assert_eq!(bar.wide(), (44.0, 44.0));
        let mut p = crate::paint::Painter::new("sans-serif");
        for w in [600.0, 120.0, 90.0] {
            let tool = row().h(54.0).child(el().size(400.0, 20.0).key("wide").fill([1; 4]));
            let mut e = bar.around(tool, [0; 4], [9; 4], |c| c);
            p.begin(w, 54.0);
            e.layout(&mut p, 1.0, [0.0, 0.0, w, 54.0]);
            let at = |k: &str| e.find(&|e| e.key == k).unwrap().rect;
            assert_eq!((at("bar-close"), at("bar-maximize")), ([12.0, 11.0, 32.0, 32.0], [w - 44.0, 11.0, 32.0, 32.0]), "{w}");
            // The edges and what's between the buttons are free, and what the toolbar has isn't.
            use crate::el::Grip::*;
            assert_eq!([(3.0, 20.0), (20.0, 20.0), (w - 6.0, 50.0), (50.0, 10.0), (50.0, 60.0)].map(|(x, y)| e.grip_at(x, y, &|_| false)), [Free, No, Free, No, No]);
        }
    }
    #[test]
    fn controls_over_the_bar_are_controls() {
        use crate::el::Grip::*;
        let (bar, mut p) = (Bar::like(":close"), crate::paint::Painter::new("sans-serif"));
        let sign = || el().size(20.0, 20.0).fill([1; 4]);
        // A button with a sign in it lies over the bar, but isn't one of its parts.
        let page = || crate::el::col().w_full().h_full().child(bar.around(el(), [0; 4], [9; 4], |_| 1).h(60.0).pin(Some(0.0), Some(0.0), Some(0.0), None))
            .child(row().h(60.0).pl(100.0).center_y().child(el().key("tab").size(80.0, 40.0).center().on_press(2).child(sign())));
        let mut at = |mut e: El<i32>, v: &[(f32, f32)]| { p.begin(400.0, 300.0); e.layout(&mut p, 1.0, [0.0, 0.0, 400.0, 300.0]); v.iter().map(|(x, y)| e.grip_at(*x, *y, &|e| e.action == Some(0))).collect::<Vec<_>>() };
        assert_eq!(at(page(), &[(110.0, 15.0), (140.0, 30.0), (50.0, 30.0), (375.0, 30.0), (50.0, 100.0)]), [No, No, Free, No, No]);
        // A dialog as high as the window: what's around it and its ground only cover the bar, and its buttons don't.
        let over = page().child(crate::el::col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().on_press(0).child(crate::el::col().key("dialog").size(300.0, 300.0).pt(20.0).on_press(0).child(el().key("ok").size(60.0, 20.0).on_press(3).child(sign()))));
        assert_eq!(at(over, &[(20.0, 30.0), (200.0, 10.0), (55.0, 30.0), (375.0, 30.0)]), [Covered, Covered, No, No]);
    }
    #[test]
    fn what_is_lent_moves_the_window_too() {
        use crate::{edit::TextEdit, el::{Grip::*, col, field}};
        let (bar, mut p) = (Bar::like(":close"), crate::paint::Painter::new("sans-serif"));
        let write = |t: &str, focused| { let mut e = TextEdit::new(t); e.focused = focused; field(&e, "hint", 11.0, [1; 4], [1; 4], [1; 4]).key("field").grow(1.0).on_press(1) };
        let page = |t: &str, focused: bool, lends: bool| {
            let path = row().key("path").h(40.0).grow(1.0).px(12.0).gap(8.0).center_y().fill([9; 4]);
            let path = if lends { path.lends() } else { path }.child(el().size(16.0, 16.0).fill([1; 4])).child(write(t, focused)).child(el().key("find").size(20.0, 20.0).on_press(2));
            let tab = row().key("tab").size(60.0, 40.0).on_press(3).lends().child(el().key("shut").size(10.0, 10.0).on_press(4));
            col().w_full().h_full().child(bar.around(row().h(54.0).center_y().child(tab).child(path), [0; 4], [9; 4], |_| 5))
        };
        // The padding, the sign, the text, right after it, the free part, the button, the tab and what's in it.
        let mut at = |mut e: El<i32>| {
            p.begin(600.0, 300.0);
            e.layout(&mut p, 1.0, [0.0, 0.0, 600.0, 300.0]);
            let (f, b) = (e.find(&|e| e.key == "field").unwrap(), e.find(&|e| e.key == "find").unwrap().rect);
            let (r, end) = (f.rect, f.byte_at(&TextEdit::new("/home/me"), 9999.0));
            assert!(end == 8 || end == 0);
            [(64.0, 27.0), (80.0, 27.0), (r[0] + 10.0, 27.0), (r[0] + r[2] - 5.0, 27.0), (b[0] + 5.0, 27.0), (40.0, 27.0), (5.0, 10.0)].map(|(x, y)| e.grip_at(x, y, &|_| false))
        };
        assert_eq!(at(page("/home/me", false, true)), [Lent, Lent, No, Lent, No, Lent, No]);
        // Only what the program lends, and nothing while it's written in.
        assert_eq!(at(page("/home/me", false, false)), [No, No, No, No, No, Lent, No]);
        assert_eq!(at(page("/home/me", true, true)), [No, No, No, No, No, Lent, No]);
        assert_eq!(at(page("", false, true))[2..4], [Lent, Lent]);
        // One that's longer than its room leaves nothing free.
        assert_eq!(at(page(&"/home/me".repeat(40), false, true))[2..4], [No, No]);
        // What's over it takes the press.
        let over = page("/home/me", false, true).child(col().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press(0));
        assert_eq!(at(over)[..4], [No; 4]);
    }
    #[test]
    fn signs_are_made_once() {
        assert!(Rc::ptr_eq(&sign(Close, false, 1.3), &sign(Close, true, 1.3)) && !Rc::ptr_eq(&sign(Maximize, false, 1.3), &sign(Maximize, true, 1.3)));
        assert_eq!(sign(Close, false, 1.3).w, 21);
    }
}
