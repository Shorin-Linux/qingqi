//! What a window has around it if the compositor leaves that to the program: buttons, a shadow, round corners, and edges to
//! resize it by. It says so itself (xdg-decoration), or knows no such thing. Otherwise nothing of this exists.
//!
//! The shadow is a surface of its own under the window's, so that the window's stays exactly what it is without one: its
//! places, its popups and its pixels. It's as smooth as anything gets, so a quarter of the pixels are plenty.

use std::os::fd::OwnedFd;
use std::sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}};

use qingqi_core::theme::{self, Bars};
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_region::WlRegion, wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::{decoration::zv1::client::zxdg_toplevel_decoration_v1::{self, Mode, ZxdgToplevelDecorationV1}, shell::client::xdg_toplevel::ResizeEdge};

use super::{Buffer, Button, Cursor, Event, Window, paint, shm};
use crate::bar::{Bar, Control, Does, does};
use crate::el::{El, Grip, text};
use crate::paint::{Painter, Quad};

/// The corners of a window.
const RADIUS: f32 = 16.0;
/// Its shadow: how far down it's cast, how soft it is and how dark.
const DROP: i32 = 14;
const BLUR: i32 = 40;
const DARK: u8 = 102;
/// How far outside of the window its edges can be held, and how far along them its corners reach.
const EDGE: i32 = 12;
const CORNER: i32 = 24;
/// How high the bar is above a window without a toolbar. A whole number of pixels at every scale that's a multiple of 5 %.
pub(crate) const LID: f32 = 40.0;
/// So far the pointer moves before the window comes along.
const PULL: f32 = 4.0;

/// A surface that goes with the window's.
struct Extra { surface: WlSurface, sub: WlSubsurface, view: Option<WpViewport>, /** Pixels the compositor may still read. What's committed here only counts with the window's next commit, so they can't go before it says so, or the surface goes. */ sent: Vec<Buffer> }
impl Extra {
    /// Shows these pixels from the window's next commit on.
    fn send(&mut self, (wl, fd): (WlBuffer, OwnedFd), size: (u32, u32)) {
        self.surface.attach(Some(&wl), 0, 0);
        self.surface.damage_buffer(0, 0, size.0 as i32, size.1 as i32);
        self.sent.push(Buffer { wl, fd, size, busy: true, old: [0; 4] });
    }
}
// The surface first: without it nobody reads the pixels any more, and nobody says so.
impl Drop for Extra { fn drop(&mut self) { if let Some(v) = &self.view { v.destroy(); } self.sub.destroy(); self.surface.destroy(); } }

/// Which of our own surfaces the pointer is on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Rim { Shade, Lid }

/// What the compositor says of the window. It counts from the next `xdg_surface.configure` on.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub(super) struct Says { /** The program draws it all. */ ours: bool, /** As large as it gets, or all of the screen. */ large: bool, full: bool, /** What's right beside it: at the left, the right, the top and the bottom. */ tiled: [bool; 4] }
impl Says {
    pub(super) fn states(&mut self, s: &[u8]) {
        let is = |n: u32| s.chunks_exact(4).any(|c| c == n.to_ne_bytes());
        (self.large, self.full, self.tiled) = (is(1), is(2), [5, 6, 7, 8].map(is));
    }
}

/// What the compositor last gave as the window's size, with all that's ours. How much of that is above the window is only known once it has said everything: it may say who draws the title bar after the size.
#[derive(Default, Debug)]
pub(super) struct Given { pub(super) size: (i32, i32), pub(super) states: Vec<u8>, /** What was above the window when it was taken. None if it's new. */ pub(super) above: Option<i32> }

/// A press on something that's lent to the bar, see `El::lends`. The program hears of it once it's let go where it was.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub(super) enum Lent { #[default] No, /** Nothing has moved yet. */ Held { x: f32, y: f32, clicks: u32 }, /** Let go, and the press is the program's now. */ Back }

/// Whether this press on the bar is the second of two, by how many quick ones there have been. Only presses on the bar count: one that closed a menu there was meant for that. `last` is the last one's number, and how many there were on the bar until then.
fn is_second(last: &mut (u32, u32), clicks: u32) -> bool {
    *last = (clicks, if clicks > 1 && last.0 == clicks - 1 { last.1 + 1 } else { 1 });
    last.1.is_multiple_of(2)
}

#[derive(Default)]
pub(super) struct Frame {
    pub(super) given: Option<Given>, /** The last quick presses on the bar. */ pub(super) gripped: (u32, u32),
    pub(super) next: Says, now: Says, /** What the compositor can't do, by its numbers. */ cannot: Vec<u32>,
    /// The program has the buttons in its own toolbar.
    pub(super) bars: bool,
    /// Its toolbar moves the window whoever draws the title bar.
    pub(super) moves: bool,
    pub(super) title: String, pub(super) min: (i32, i32),
    shade: Option<(Extra, Option<Shade>)>,
    lid: Option<(Extra, Vec<Quad>, (u32, u32))>, tree: Option<El<Control>>, hot: String,
    /// What the compositor was last told of where the window is.
    place: Option<[i32; 4]>,
    /// A press on a free place, which moves the window once the pointer moves. The place is in points.
    held: Option<(f32, f32)>,
    /// And if it may be the program's instead.
    pub(super) lent: Lent,
    /// The desktop has been asked for its settings, and whether they were others.
    learnt: Option<Arc<AtomicBool>>,
}
/// What the shadow was made for: the window's size, and which sides have one. Then whether it can be resized there.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Shade { size: (i32, i32), open: [bool; 4], edges: bool }

impl Dispatch<ZxdgToplevelDecorationV1, ()> for Window {
    fn event(s: &mut Self, _: &ZxdgToplevelDecorationV1, e: zxdg_toplevel_decoration_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zxdg_toplevel_decoration_v1::Event::Configure { mode } = e { s.frame.next.ours = mode == WEnum::Value(Mode::ClientSide); }
    }
}
impl Dispatch<WlSubcompositor, ()> for Window { fn event(_: &mut Self, _: &WlSubcompositor, _: <WlSubcompositor as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {} }
impl Dispatch<WlSubsurface, ()> for Window { fn event(_: &mut Self, _: &WlSubsurface, _: <WlSubsurface as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {} }

/// How much room the shadow takes on each side that has one: at the left, the right, the top and the bottom.
fn around(open: [bool; 4]) -> [i32; 4] { let r = [BLUR, BLUR, BLUR - DROP, BLUR + DROP]; std::array::from_fn(|i| if open[i] { r[i] } else { 0 }) }

/// Which edge or corner is at a place outside of a window of that size, counted from its corner.
fn edge(x: f32, y: f32, (w, h): (i32, i32), open: [bool; 4]) -> Option<ResizeEdge> {
    let (w, h, c) = (w as f32, h as f32, CORNER as f32);
    let (mut l, mut r, mut t, mut b) = (x < 0.0, x >= w, y < 0.0, y >= h);
    if l || r { (t, b) = (y < c, y >= h - c && y >= c); } else if t || b { (l, r) = (x < c, x >= w - c && x >= c); }
    let [l, r, t, b] = [l && open[0], r && open[1], t && open[2], b && open[3]];
    Some(match (l, r, t, b) {
        (true, _, true, _) => ResizeEdge::TopLeft, (_, true, true, _) => ResizeEdge::TopRight, (true, _, _, true) => ResizeEdge::BottomLeft, (_, true, _, true) => ResizeEdge::BottomRight,
        (true, ..) => ResizeEdge::Left, (_, true, ..) => ResizeEdge::Right, (_, _, true, _) => ResizeEdge::Top, (_, _, _, true) => ResizeEdge::Bottom, _ => return None,
    })
}
fn shape(e: Option<ResizeEdge>) -> Cursor {
    match e {
        Some(ResizeEdge::Top) => Cursor::NResize, Some(ResizeEdge::Bottom) => Cursor::SResize, Some(ResizeEdge::Left) => Cursor::WResize, Some(ResizeEdge::Right) => Cursor::EResize,
        Some(ResizeEdge::TopLeft) => Cursor::NwResize, Some(ResizeEdge::TopRight) => Cursor::NeResize, Some(ResizeEdge::BottomLeft) => Cursor::SwResize, Some(ResizeEdge::BottomRight) => Cursor::SeResize, _ => Cursor::Default,
    }
}

impl Frame {
    /// `ours`: the compositor knows no such thing.
    pub(super) fn new(ours: bool, bars: bool, title: &str, min: (i32, i32)) -> Self {
        let next = Says { ours, ..Says::default() };
        Frame { next, bars, title: title.into(), min, ..Frame::default() }
    }
    pub(super) fn can(&mut self, all: &[u8]) { self.cannot = (1..=4u32).filter(|n| !all.chunks_exact(4).any(|c| c == n.to_ne_bytes())).collect(); }
    fn drawn(&self) -> bool { self.now.ours && !self.now.full }
    fn grips(&self) -> bool { (self.now.ours || self.moves) && !self.now.full }
    /// How high the bar above the window is, if there's one.
    pub(super) fn above(&self) -> i32 { Self::lid_for(&self.now, self.bars) }
    fn lid_for(s: &Says, bars: bool) -> i32 { if s.ours && !s.full && !bars { LID as i32 } else { 0 } }
    /// The states and the window's own size, if the compositor has given another one or there's another height above the window now.
    pub(super) fn take_given(&mut self) -> Option<(Vec<u8>, (i32, i32))> {
        let above = self.above();
        let g = self.given.as_mut().filter(|g| g.above != Some(above))?;
        g.above = Some(above);
        Some((g.states.clone(), (g.size.0, if g.size.1 > 0 { (g.size.1 - above).max(1) } else { g.size.1 })))
    }
    /// The compositor doesn't read these pixels any more. False if they're none of these.
    pub(super) fn released(&mut self, b: &WlBuffer) -> bool {
        self.shade.iter_mut().map(|s| &mut s.0).chain(self.lid.iter_mut().map(|l| &mut l.0)).any(|e| { let n = e.sent.len(); e.sent.retain(|x| x.wl != *b); e.sent.len() < n })
    }
    /// Whether something isn't as it was since the last look.
    pub(super) fn learnt(&self) -> bool { self.learnt.as_ref().is_some_and(|l| l.swap(false, Relaxed)) }
}

impl Window {
    /// The buttons a program is to put into its toolbar, or None if the compositor draws them. For those with `Program::bars`.
    pub fn bar(&self) -> Option<Bar> { self.frame.drawn().then(|| self.buttons(&theme::bars())) }
    fn buttons(&self, b: &Bars) -> Bar { Bar::new(b, |c| self.can(c), self.frame.now.large, self.scale()) }
    fn can(&self, c: Control) -> bool { match c { Control::Close => true, Control::Minimize => !self.frame.cannot.contains(&4), Control::Maximize => self.fixed.is_none() && !self.frame.cannot.contains(&2) } }
    /// What one of the buttons does. Closing goes the same way as when the compositor wants it.
    pub fn control(&mut self, c: Control) {
        match c {
            Control::Close => self.events.push(Event::Close),
            _ if !self.can(c) => {}
            Control::Minimize => self.top.set_minimized(),
            Control::Maximize if self.frame.now.large => self.top.unset_maximized(),
            Control::Maximize => self.top.set_maximized(),
        }
    }
    /// A press on a free place of the toolbar, as `El::grip_at` says: it moves the window, or does what the desktop has such presses do.
    /// On something lent it moves the window too, but comes once more, as the program's, when it's let go without that. False if it's none of ours, and nothing has happened.
    pub fn grip(&mut self, on: Grip, button: Button, x: f32, y: f32, clicks: u32) -> bool {
        if on == Grip::No || !self.frame.grips() { return false; }
        if on == Grip::Lent {
            if button != Button::Left || self.frame.lent == Lent::Back { return false; }
            (self.frame.held, self.frame.lent) = (Some((x, y)), Lent::Held { x, y, clicks });
            return true;
        }
        let what = theme::bars();
        let what = match button {
            Button::Left if is_second(&mut self.frame.gripped, clicks) => does(&what.double, Does::Maximize),
            Button::Left => { self.frame.held = Some((x, y)); return true; }
            Button::Middle => does(&what.middle, Does::Nothing),
            Button::Right => does(&what.right, Does::Menu),
            _ => return false,
        };
        if on == Grip::Covered { return true; }
        match what {
            Does::Nothing => {}
            Does::Maximize => self.control(Control::Maximize),
            Does::Minimize => self.control(Control::Minimize),
            Does::Menu => if !self.frame.cannot.contains(&1) && let Some((_, seat, t)) = self.seats.get(self.active) { self.top.show_window_menu(seat, t.press, x as i32, y as i32 + self.frame.above()); },
        }
        true
    }
    /// The pointer is there now. Moves the window if it's held.
    pub(super) fn pull(&mut self, x: f32, y: f32) {
        let Some((from, on)) = self.frame.held else { return };
        if (x - from).hypot(y - on) <= PULL { return; }
        (self.frame.held, self.frame.lent) = (None, Lent::No);
        if let Some((_, seat, t)) = self.seats.get(self.active) { self.top._move(seat, t.press); }
    }
    /// A button is up again. What was lent and hasn't moved was meant for the program.
    pub(super) fn let_go(&mut self, button: Button) {
        self.frame.held = None;
        if button == Button::Left && let Lent::Held { x, y, clicks } = self.frame.lent { self.frame.lent = Lent::Back; self.events.push(Event::Down { button, x, y, clicks }); }
    }

    /// All of what the compositor said counts now. True if there's another height above the window.
    pub(super) fn take_says(&mut self) {
        let (old, was) = (self.frame.above(), self.frame.now);
        self.frame.now = self.frame.next;
        if was == self.frame.now { return; }
        if !self.frame.drawn() { self.frame.shade = None; }
        if !self.frame.grips() { self.frame.held = None; if self.frame.lent != Lent::Back { self.frame.lent = Lent::No; } }
        if self.frame.above() == 0 { (self.frame.lid, self.frame.tree) = (None, None); }
        if self.frame.above() != old {
            // They'd be somewhere else.
            self.parts.clear();
            if let Some(o) = self.popups.first().map(|o| o.id()) { self.close_popups(0, false); self.events.push(Event::Dismissed(o)); }
            self.limit();
        }
        if self.frame.now.ours && self.frame.learnt.is_none() {
            // What's known from last time will do until the desktop has answered.
            theme::bars();
            let (new, w) = (Arc::new(AtomicBool::new(false)), self.waker.clone());
            self.frame.learnt = Some(new.clone());
            std::thread::spawn(move || if theme::refresh_bars() { new.store(true, Relaxed); w.wake(); });
        }
        self.dirty = true;
    }
    /// Tells the compositor how small the window may get, and how large.
    pub(super) fn limit(&self) {
        let (min, more) = (self.fixed.unwrap_or(self.frame.min), self.frame.above());
        self.top.set_min_size(min.0, min.1 + more);
        if self.fixed.is_some() { self.top.set_max_size(min.0, min.1 + more); }
    }

    fn extra(&self, below: bool) -> Option<Extra> {
        let (g, q) = (&self.globals, &self.q);
        let c = g.bind::<WlSubcompositor, _, _>(q, 1..=1, ()).ok()?;
        let surface = self.comp.create_surface(q, ());
        let sub = c.get_subsurface(&surface, &self.surface, q, ());
        if below { sub.place_below(&self.surface); }
        c.destroy();
        let view = g.bind::<WpViewporter, _, _>(q, 1..=1, ()).ok().map(|v| v.get_viewport(&surface, q, ()));
        Some(Extra { surface, sub, view, sent: vec![] })
    }
    /// Which corners are the window's own: at the left and the right of the top, then of the bottom.
    pub(super) fn corners(&self) -> Option<[bool; 4]> {
        let Says { large, tiled: [l, r, t, b], .. } = self.frame.now;
        let v = [!t && !l, !t && !r, !b && !l, !b && !r];
        (self.frame.drawn() && !large && v.contains(&true)).then_some(v)
    }
    /// Takes the window's corners off the frame.
    pub(super) fn round(&self, p: &mut Painter, size: (u32, u32)) {
        let Some([a, b, c, d]) = self.corners() else { return };
        let top = self.frame.above() == 0;
        p.round((size.0 as f32, size.1 as f32), RADIUS * self.scale(), [a && top, b && top, c, d]);
    }

    /// Brings what's around the window up to date with the frame in the painter. True if the window's surface has to be committed for it.
    pub(super) fn dress(&mut self, p: &mut Painter) -> bool {
        let above = self.frame.above();
        let place = [0, -above, self.size.0, self.size.1 + above];
        let mut new = false;
        // Without a shadow the compositor finds it by itself, unless it has been told something else before.
        if self.frame.now.ours || self.frame.place.is_some() { new = self.frame.place != Some(place); if new { self.xdg.set_window_geometry(place[0], place[1], place[2], place[3]); self.frame.place = Some(place); } }
        if !self.frame.drawn() { return new; }
        let lid = above > 0 && self.draw_lid(p);
        self.draw_shade(p) || lid || new
    }
    fn draw_shade(&mut self, p: &mut Painter) -> bool {
        let Says { large, tiled, .. } = self.frame.now;
        let open = tiled.map(|t| !t && !large);
        if !open.contains(&true) { return self.frame.shade.take().is_some(); }
        let above = self.frame.above();
        let want = Shade { size: (self.size.0, self.size.1 + above), open, edges: self.fixed.is_none() };
        if self.frame.shade.is_none() { self.frame.shade = self.extra(true).map(|e| (e, None)); }
        let Some((on, last)) = &mut self.frame.shade else { return false };
        if *last == Some(want) { return false; }
        let ([l, r, t, b], (w, h)) = (around(open), want.size);
        // Four points for a pixel, as long as the compositor can stretch it.
        let k = if on.view.is_some() { 4 } else { 1 };
        let size = (((l + w + r + k - 1) / k).max(1) as u32, ((t + h + b + k - 1) / k).max(1) as u32);
        let Some((wl, fd)) = shm(&self.shm, &self.q, size) else { return false };
        let (frame, apart) = (std::mem::take(&mut p.quads), std::mem::take(&mut p.apart));
        p.start(size.0 as f32, size.1 as f32);
        // Where something is right beside it, it goes on behind that.
        let more = |i: usize| if open[i] { 0 } else { BLUR * 2 };
        let to = |v: i32| v as f32 / k as f32;
        p.shadow([to(l - more(0)), to(t - more(2) + DROP), to(w + more(0) + more(1)), to(h + more(2) + more(3))], to(RADIUS as i32), to(BLUR), [0, 0, 0, DARK]);
        paint(&fd, size, p, [0, 0, size.0 as i32, size.1 as i32], None);
        (p.quads, p.apart) = (frame, apart);
        on.sub.set_position(-l, -t - above);
        on.send((wl, fd), size);
        if let Some(v) = &on.view { v.set_destination(size.0 as i32 * k, size.1 as i32 * k); }
        let area: WlRegion = self.comp.create_region(&self.q, ());
        if want.edges {
            let [el, er, et, eb] = open.map(|o| if o { EDGE } else { 0 });
            area.add(l - el, t - et, w + el + er, h + et + eb);
            area.subtract(l, t, w, h);
        }
        on.surface.set_input_region(Some(&area));
        area.destroy();
        on.surface.commit();
        *last = Some(want);
        true
    }
    /// The bar of a window without a toolbar.
    fn draw_lid(&mut self, p: &mut Painter) -> bool {
        let (k, w) = (self.scale(), self.size.0 as f32);
        // It goes on from the top of the window.
        let (font, chrome) = theme::last();
        let ground = p.first().unwrap_or_else(|| chrome.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
        let light = ground[..3].iter().zip([3u32, 6, 1]).map(|(c, n)| *c as u32 * n).sum::<u32>() > 1280;
        let ink = |a: u8| if light { [0, 0, 0, a] } else { [255, 255, 255, a] };
        if self.frame.lid.is_none() { self.frame.lid = self.extra(false).map(|e| (e, vec![], (0, 0))); }
        let title = text(self.frame.title.clone(), font, ink(222)).text_center().cut(crate::el::Cut::End);
        let mut tree = self.buttons(&theme::bars()).plain(title, ink(222), ink(24)).fill(ground);
        let size = ((w * k).round().max(1.0) as u32, (LID * k).round() as u32);
        let (frame, apart, epoch) = (std::mem::take(&mut p.quads), std::mem::take(&mut p.apart), p.epoch);
        for _ in 0..8 {
            p.start(size.0 as f32, size.1 as f32);
            tree.layout(p, k, [0.0, 0.0, w, LID]);
            tree.paint(p, k, &self.frame.hot, false);
            if !p.ran_out() { break; }
        }
        if let Some([a, b, ..]) = self.corners() { p.round((size.0 as f32, size.1 as f32), RADIUS * k, [a, b, false, false]); }
        self.frame.tree = Some(tree);
        let mut new = false;
        if let Some((on, last, was)) = &mut self.frame.lid && (*last != p.quads || *was != size || p.epoch != epoch) && let Some((wl, fd)) = shm(&self.shm, &self.q, size) {
            new = paint(&fd, size, p, [0, 0, size.0 as i32, size.1 as i32], None);
            on.sub.set_position(0, -(LID as i32));
            on.send((wl, fd), size);
            if let Some(v) = &on.view { v.set_destination(self.size.0, LID as i32); }
            on.surface.commit();
            (*last, *was) = (std::mem::take(&mut p.quads), size);
        }
        (p.quads, p.apart) = (frame, apart);
        // What the window's own frame refers to isn't there any more.
        if p.epoch != epoch { self.dirty = true; }
        new
    }

    /// Which of them this is, if any.
    pub(super) fn rim(&self, s: &WlSurface) -> Option<Rim> {
        if self.frame.shade.as_ref().is_some_and(|x| x.0.surface == *s) { Some(Rim::Shade) } else if self.frame.lid.as_ref().is_some_and(|x| x.0.surface == *s) { Some(Rim::Lid) } else { None }
    }
    /// Where its corner is from the window's.
    pub(super) fn rim_from(&self, r: Rim) -> (f32, f32) {
        let above = self.frame.above() as f32;
        match (r, &self.frame.shade) { (Rim::Shade, Some((_, Some(s)))) => { let [l, _, t, _] = around(s.open); (-l as f32, -t as f32 - above) } _ => (0.0, -above) }
    }
    /// The pointer is at this place of one of them, counted from the window's corner.
    pub(super) fn rim_moved(&mut self, i: usize, r: Rim, x: f32, y: f32) {
        let above = self.frame.above() as f32;
        let c = match r {
            Rim::Shade => shape(self.rim_edge(x, y)),
            Rim::Lid => {
                let hot = self.frame.tree.as_ref().and_then(|t| t.hit(x, y + above, &|e| e.action.is_some())).map(|e| e.key.clone()).unwrap_or_default();
                if hot != self.frame.hot { (self.frame.hot, self.dirty) = (hot, true); }
                Cursor::Default
            }
        };
        let t = &mut self.seats[i].2;
        if t.rim != Some((r, c)) { t.rim = Some((r, c)); if let Some(d) = &t.shape { d.set_shape(t.enter, c); } }
    }
    fn rim_edge(&self, x: f32, y: f32) -> Option<ResizeEdge> { let above = self.frame.above(); let s = self.frame.shade.as_ref()?.1?; edge(x, y + above as f32, s.size, s.open) }
    pub(super) fn rim_left(&mut self) { if !self.frame.hot.is_empty() { self.frame.hot.clear(); self.dirty = true; } }
    pub(super) fn rim_pressed(&mut self, r: Rim, button: Button, x: f32, y: f32, clicks: u32) {
        match r {
            Rim::Shade => if button == Button::Left && let Some(e) = self.rim_edge(x, y) && let Some((_, seat, t)) = self.seats.get(self.active) { self.top.resize(seat, t.press, e); },
            Rim::Lid => {
                let at = y + self.frame.above() as f32;
                let Some(tree) = &self.frame.tree else { return };
                match tree.hit(x, at, &|e| e.action.is_some()).and_then(|e| e.action) {
                    Some(c) => if button == Button::Left { self.control(c); },
                    None => { let on = tree.grip_at(x, at, &|_| false); self.grip(on, button, x, y, clicks); }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_are_outside() {
        use ResizeEdge::{Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight};
        let at = |x: f32, y: f32| edge(x, y, (300, 200), [true; 4]);
        assert_eq!([at(-1.0, 100.0), at(300.0, 100.0), at(150.0, -5.0), at(150.0, 200.0)], [Some(Left), Some(Right), Some(Top), Some(Bottom)]);
        assert_eq!([at(-1.0, 10.0), at(10.0, -1.0), at(305.0, -5.0), at(290.0, 201.0), at(-3.0, 190.0), at(300.0, 199.0)], [Some(TopLeft), Some(TopLeft), Some(TopRight), Some(BottomRight), Some(BottomLeft), Some(BottomRight)]);
        assert_eq!(at(150.0, 100.0), None);
        // One side of the screen: there's no corner with that.
        let at = |x: f32, y: f32| edge(x, y, (300, 200), [false, true, false, false]);
        assert_eq!([at(301.0, 1.0), at(301.0, 100.0), at(-1.0, 100.0), at(5.0, 201.0)], [Some(Right), Some(Right), None, None]);
        // As small as its corners.
        assert_eq!(edge(-1.0, 12.0, (20, 20), [true; 4]), Some(TopLeft));
    }
    #[test]
    fn a_second_press_was_after_one_on_the_bar() {
        // `clicks` of the presses that came to the bar, after an earlier sequence.
        let of = |v: &[u32]| { let mut last = (0, 0); v.iter().map(|c| is_second(&mut last, *c)).collect::<Vec<_>>() };
        assert_eq!(of(&[1, 2, 3, 4]), [false, true, false, true]);
        // The first one closed a menu.
        assert_eq!(of(&[2, 3, 4]), [false, true, false]);
        assert_eq!(of(&[1, 1, 2]), [false, false, true]);
    }
    #[test]
    fn who_draws_the_title_bar_decides_unless_the_program_does() {
        let of = |ours, full, moves| { let mut f = Frame::new(ours, true, "", (0, 0)); (f.next.full, f.moves) = (full, moves); f.now = f.next; (f.drawn(), f.grips()) };
        assert_eq!([of(true, false, false), of(false, false, false), of(true, true, false)], [(true, true), (false, false), (false, false)]);
        // It can be moved, and still has nothing of ours around it.
        assert_eq!([of(false, false, true), of(false, true, true), of(true, false, true)], [(false, true), (false, false), (true, true)]);
    }
    #[test]
    fn sizes_count_once_all_is_said() {
        let four = 4u32.to_ne_bytes().to_vec();
        let given = |f: &mut Frame, h| f.given = Some(Given { size: (300, h), states: four.clone(), above: None });
        let mut f = Frame::new(false, false, "", (0, 0));
        // The size first, and only then that it's ours to draw.
        given(&mut f, 400);
        f.next.ours = true;
        f.now = f.next;
        assert_eq!(f.take_given(), Some((four.clone(), (300, 360))));
        assert_eq!(f.take_given(), None);
        // The other way round, and with no size at all.
        given(&mut f, 0);
        assert_eq!(f.take_given().unwrap().1, (300, 0));
        // Another mode without another size: together it's still what was given.
        given(&mut f, 400);
        f.take_given();
        f.now.ours = false;
        assert_eq!(f.take_given().unwrap().1, (300, 400));
        // With a toolbar of its own nothing is above.
        let mut f = Frame::new(true, true, "", (0, 0));
        f.now = f.next;
        given(&mut f, 400);
        assert_eq!(f.take_given().unwrap().1, (300, 400));
    }
    #[test]
    fn what_the_compositor_says() {
        let of = |v: &[u32]| { let mut s = Says { ours: true, ..Says::default() }; s.states(&v.iter().flat_map(|n| n.to_ne_bytes()).collect::<Vec<_>>()); s };
        assert_eq!((of(&[4]), of(&[1, 4]).large, of(&[2]).full), (Says { ours: true, ..Says::default() }, true, true));
        assert_eq!(of(&[5, 7, 8]).tiled, [true, false, true, true]);
        // Without a toolbar of the program's there's one above, but not over all of the screen, and not if it isn't ours.
        assert_eq!([(&[4][..], false), (&[4], true), (&[2], false), (&[1], false)].map(|(v, bars)| Frame::lid_for(&of(v), bars)), [40, 0, 0, 40]);
        assert_eq!(Frame::lid_for(&Says::default(), false), 0);
        let mut f = Frame::default();
        f.can(&[1u32, 2, 3].map(u32::to_ne_bytes).concat());
        assert_eq!(f.cannot, [4]);
        assert_eq!((around([true; 4]), around([false, true, false, true])), ([40, 40, 26, 54], [0, 40, 0, 54]));
    }
}
