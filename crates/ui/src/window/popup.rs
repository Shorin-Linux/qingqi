//! Menus: surfaces of their own above the window, which may reach beyond it. There's one only while it's open.
//!
//! They're drawn by the CPU. A menu is small and rarely changes, so there's nothing to gain from a second swapchain, and
//! the driver would first have to be loaded for it.
//!
//! One that's open has all presses and the keyboard, and only destroying it gives them back. So what's seen of it while it
//! closes is on another surface in the same place, which nothing can be pressed on. That one stands ready from the start,
//! since the compositor has to be asked for it, and takes over in the same moment.
//!
//! What floats in the window itself (`El::floats`) gets a surface too once menus are to be seen through, since nothing in the
//! window can be blurred by the compositor. It stays exactly where it would be in the window, and takes no keys and no presses
//! from elsewhere. If the compositor won't have it, it's drawn in the window as before.

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_callback::WlCallback, wl_compositor::WlCompositor, wl_region::WlRegion, wl_shm::WlShm, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::background_effect::v1::client::{ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1}, ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1::{self, WpFractionalScaleV1}};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::shell::client::{xdg_popup::{self, XdgPopup}, xdg_positioner::{Anchor, ConstraintAdjustment, Gravity, XdgPositioner}, xdg_surface::{self, XdgSurface}};

use super::{Buffer, Event, Program, Window, paint, shm};
use crate::design::{self, STEP, motion};
use crate::paint::{Apart, Kind, Lifted, Moved, Painter, Pixels, Quad, rows};

/// Where a popup goes beside what it belongs to. The compositor puts it elsewhere if there's no room.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side { Below, Above, Beside }

/// What the program wants open. `at` is what it belongs to, in points from the window's corner, or from that of the popup before it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Popup { pub id: u64, pub at: [f32; 4], pub side: Side, pub size: (f32, f32) }

/// Room for the shadow. It's a whole number of pixels at every scale that's a multiple of 5 %, so that edges are where the
/// compositor expects them.
pub const AROUND: f32 = 40.0;

/// Without a frame for this long nobody sees one that closes, and it's gone.
const UNSEEN: Duration = Duration::from_millis(100);

/// A surface that's a popup. Its number is its own for as long as it's there.
struct Sheet { /** Where it wants what's behind it blurred, as it was last said. */ blur: Option<(ExtBackgroundEffectSurfaceV1, Vec<[i32; 4]>)>, key: u64, /** Whether it can be pressed. */ pressed: bool, surface: WlSurface, view: Option<WpViewport>, fraction: Option<WpFractionalScaleV1>, xdg: XdgSurface, popup: XdgPopup }
impl Drop for Sheet {
    fn drop(&mut self) {
        // Asked for after its surface is gone, anything would be an error.
        if let Some((b, _)) = &self.blur { b.destroy(); }
        if let Some(f) = &self.fraction { f.destroy(); }
        self.popup.destroy();
        self.xdg.destroy();
        if let Some(v) = &self.view { v.destroy(); }
        self.surface.destroy();
    }
}

/// What's on one: its parts, the atlas they refer to, how big it is in pixels and in points, and pixels for it.
#[derive(Default)]
struct Shown { quads: Vec<Quad>, apart: Vec<Rc<Pixels>>, epoch: u32, size: (u32, u32), points: (f32, f32), /** Drawn at its own size. */ still: bool, /** How much of its ground there is. */ ground: f32, buffers: Vec<Buffer> }

pub(super) struct Open {
    sheet: Sheet, /** What it shows now. */ id: u64,
    /// Where the window is, or the popup it's on, then what it belongs to, and where it is itself once that's known. All from the window's corner.
    base: (f32, f32), at: [f32; 4], side: Side, next: Option<[f32; 4]>, place: Option<[f32; 4]>, /** Where what's on screen is. */ there: Option<[f32; 4]>,
    /// How often it was moved, the last move the compositor knows of, and whether it has given a place for the last one.
    moves: u32, moved: u32, settled: bool,
    scale: u32, acked: bool, waiting: bool, dirty: bool, shown: Option<Shown>,
    /// For how many seconds it has been opening, until that's over, and when it was last drawn.
    opens: Option<f32>, last: Instant,
    /// What takes over when it closes, where that is, and whether the compositor has agreed to it.
    after: Option<(Sheet, [f32; 4], bool)>,
    part: Option<Part>,
}
impl Open {
    pub(super) fn id(&self) -> u64 { self.id }
    fn new(sheet: Sheet, scale: u32) -> Self { Open { sheet, id: 0, base: (0.0, 0.0), at: [0.0; 4], side: Side::Below, next: None, place: None, there: None, moves: 0, moved: 0, settled: false, scale, acked: false, waiting: false, dirty: true, shown: None, opens: None, last: Instant::now(), after: None, part: None } }
    /// Which corner of it is at what it belongs to.
    fn corner(&self, place: [f32; 4]) -> (f32, f32) { self.part.as_ref().map_or_else(|| corner(self.at, self.side, place), |p| p.from) }
    /// Whether it's time for a frame of it, and how that looks. The first one is where the motion starts, and shows as soon as it would without one.
    fn step(&mut self, ground: f32) -> Option<Option<(f32, f32)>> {
        let now = Instant::now();
        if self.shown.is_none() { self.opens = Some(0.0); } else if let Some(t) = &mut self.opens { *t += (now - self.last).as_secs_f32().min(STEP); } else if !self.dirty && self.shown.as_ref().is_some_and(|s| s.ground == ground) { return None; }
        self.last = now;
        let look = self.opens.filter(|_| motion()).and_then(design::opening);
        if look.is_none() { self.opens = None; }
        Some(look)
    }
}
/// A part of the window with a surface of its own: which one, what it shows next, the atlas that refers to, and the corner it closes to.
struct Part { key: String, quads: Vec<Quad>, apart: Vec<Rc<Pixels>>, epoch: u32, from: (f32, f32) }

/// So often the compositor may close parts of the window before they stay in there.
const REFUSED: u8 = 3;

/// The atlas of what needs none.
const KEPT: u32 = u32::MAX;

/// One that closes: how it looked, around which point it shrinks, and for how many seconds it has.
pub(super) struct Leaving { sheet: Sheet, shown: Shown, from: (f32, f32), look: (f32, f32), gone: f32, last: Instant, waiting: bool }

impl Dispatch<XdgSurface, u64> for Window {
    fn event(s: &mut Self, x: &XdgSurface, e: xdg_surface::Event, id: &u64, _: &Connection, _: &QueueHandle<Self>) {
        let xdg_surface::Event::Configure { serial } = e else { return };
        x.ack_configure(serial);
        if let Some(o) = s.popup(*id) { (o.place, o.acked, o.dirty, o.settled) = (o.next, true, true, o.moves == o.moved); s.light = true; }
        else if let Some(a) = s.popups.iter_mut().chain(&mut s.parts).find_map(|o| o.after.as_mut().filter(|a| a.0.key == *id)) { a.2 = true; }
    }
}
impl Dispatch<XdgPopup, u64> for Window {
    fn event(s: &mut Self, _: &XdgPopup, e: xdg_popup::Event, id: &u64, _: &Connection, _: &QueueHandle<Self>) {
        match e {
            xdg_popup::Event::Configure { x, y, width, height } => if let Some(o) = s.popup(*id) { o.next = Some([o.base.0 + x as f32, o.base.1 + y as f32, width.max(1) as f32, height.max(1) as f32]); },
            xdg_popup::Event::Repositioned { token } => if let Some(o) = s.popup(*id) { o.moved = token; },
            // Pressed elsewhere, or it was never allowed. Those on it go as well, and the innermost first.
            xdg_popup::Event::PopupDone => if let Some(i) = s.popups.iter().position(|o| o.sheet.key == *id) { let id = s.popups[i].id; s.close_popups(i, true); s.events.push(Event::Dismissed(id)); } else if s.parts.iter().any(|o| o.sheet.key == *id) {
                // It goes back to where it is without this.
                // One that was never there won't be the next time either.
                s.refused = if s.parts.iter().any(|o| o.sheet.key == *id && o.place.is_none()) { REFUSED } else { s.refused + 1 };
                s.parts.clear();
                s.dirty = true;
            } else {
                s.leaving.retain(|l| l.sheet.key != *id);
                for o in s.popups.iter_mut().chain(&mut s.parts) { o.after.take_if(|a| a.0.key == *id); }
            },
            _ => {}
        }
    }
}
impl Dispatch<ExtBackgroundEffectManagerV1, ()> for Window {
    fn event(s: &mut Self, _: &ExtBackgroundEffectManagerV1, e: ext_background_effect_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = e { s.blurs = matches!(flags, WEnum::Value(c) if c.contains(Capability::Blur)); s.redraw(); }
    }
}
impl Dispatch<WlCallback, u64> for Window { fn event(s: &mut Self, _: &WlCallback, _: wayland_client::protocol::wl_callback::Event, id: &u64, _: &Connection, _: &QueueHandle<Self>) {
    // The next step of a motion comes with it, and what has changed since the last frame.
    if let Some(o) = s.popup(*id) { o.waiting = false; s.light |= o.opens.is_some() || o.dirty; } else if let Some(l) = s.leaving.iter_mut().find(|l| l.sheet.key == *id) { l.waiting = false; s.light = true; }
} }
impl Dispatch<WpFractionalScaleV1, u64> for Window {
    fn event(s: &mut Self, _: &WpFractionalScaleV1, e: wp_fractional_scale_v1::Event, id: &u64, _: &Connection, _: &QueueHandle<Self>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e && let Some(o) = s.popup(*id) { (o.scale, o.dirty) = (scale, true); s.light = true; }
    }
}

impl Window {
    fn popup(&mut self, key: u64) -> Option<&mut Open> { self.popups.iter_mut().chain(&mut self.parts).find(|o| o.sheet.key == key) }
    /// How far a surface's corner is from the window's.
    pub(super) fn origin(&self, s: &WlSurface) -> (f32, f32) { self.popups.iter().chain(&self.parts).find(|o| o.sheet.surface == *s).and_then(|o| if o.part.is_some() { Some(o.at) } else { o.there }).map_or((0.0, 0.0), |p| (p[0] - AROUND, p[1] - AROUND)) }
    /// Asks whether there's blur, but only once something is to be seen through.
    pub(super) fn want_blur(&mut self) {
        if design::get().ground >= 1.0 || self.effects.is_some() { return; }
        self.effects = self.globals.bind(&self.q, 1..=1, ()).ok().zip(self.globals.bind(&self.q, 4..=6, ()).ok());
    }
    /// Whoever offered it may be gone.
    pub(super) fn check_blur(&mut self) {
        if self.globals.contents().with_list(|l| l.iter().any(|g| g.interface == ExtBackgroundEffectManagerV1::interface().name)) { return; }
        if let Some((m, _)) = self.effects.take() { m.destroy(); self.blurs = false; self.redraw(); }
    }
    /// Draws only what's open over the window again.
    pub fn redraw_popups(&mut self) { self.light = true; for o in &mut self.popups { o.dirty = true; } }

    /// The pixels of all of them.
    pub(super) fn popup_buffers(&mut self) -> impl Iterator<Item = &mut Buffer> { self.popups.iter_mut().chain(&mut self.parts).filter_map(|o| o.shown.as_mut()).chain(self.leaving.iter_mut().map(|l| &mut l.shown)).flat_map(|s| &mut s.buffers) }
    /// Whether one of them is opening or closing.
    pub(super) fn popups_move(&self) -> bool { !self.leaving.is_empty() || self.popups.iter().chain(&self.parts).any(|o| o.opens.is_some()) }
    /// Whether there are any, open or closing.
    pub(super) fn has_popups(&self) -> bool { !self.popups.is_empty() || !self.leaving.is_empty() || !self.parts.is_empty() }
    /// How much of their own ground there is.
    fn ground(&self) -> f32 { if self.blurs { design::get().ground.clamp(0.0, 1.0) } else { 1.0 } }
    /// Whether parts of the window that look like menus get surfaces of their own.
    pub(super) fn lifts(&self) -> bool { self.ground() < 1.0 && self.refused < REFUSED }

    /// The innermost first. They're gone for every press and key at once, whether they're still seen for a moment or not.
    pub(super) fn close_popups(&mut self, from: usize, seen: bool) {
        while self.popups.len() > from && let Some(o) = self.popups.pop() { self.leave(o, seen); }
    }
    fn leave(&mut self, mut o: Open, seen: bool) {
            let look = o.opens.map_or(Some((1.0, 1.0)), design::opening).unwrap_or((1.0, 1.0));
            if seen && design::closes() && let Some(place) = o.there && let Some((sheet, _, true)) = o.after.take_if(|a| a.1 == place) && let Some(shown) = o.shown.take() {
                self.leaving.push(Leaving { sheet, shown, from: o.corner(place), look, gone: 0.0, last: Instant::now(), waiting: false });
                self.light = true;
            }
    }
    /// When to give up on one that closes, if there's no frame before.
    pub(super) fn leaving_until(&self) -> Option<Instant> { self.leaving.iter().map(|l| l.last + UNSEEN).min() }
    pub(super) fn drop_unseen(&mut self) { self.leaving.retain(|l| l.last.elapsed() < UNSEEN); }
    /// Closes what the program doesn't want any more, and opens what's new.
    pub(super) fn sync_popups(&mut self, app: &mut impl Program) {
        self.light = false;
        let want = app.popups();
        let same = self.popups.iter().zip(&want).take_while(|(o, w)| o.id == w.id).count();
        // Another one in the same place takes over what's there, so that nothing is gone in between. The first one can't, since its grab is for one press.
        if same > 0 && let Some(w) = want.get(same) && self.popups.get(same).is_some_and(|o| o.shown.is_some() && o.sheet.popup.version() >= 3) { self.close_popups(same + 1, true); self.move_popup(same, w); }
        else { self.close_popups(same, true); }
        // One goes on another only once that's on screen.
        for w in &want[self.popups.len()..] {
            if self.popups.last().is_some_and(|o| o.shown.is_none() || !o.settled) || self.open_popup(w).is_none() { break; }
        }
    }

    /// Where one goes on the one below it, where that is, and what it belongs to on it.
    fn positioner(&self, below: Option<&Open>, p: &Popup) -> (XdgPositioner, (f32, f32), [f32; 4]) {
        let (base, room) = below.and_then(|o| o.place).map_or(((0.0, 0.0), (self.size.0 as f32, self.size.1 as f32)), |r| ((r[0], r[1]), (r[2], r[3])));
        let at = within(p.at, room);
        // The compositor counts from what's above the window.
        let above = if below.is_some() { 0 } else { self.frame.above() };
        let base = (base.0, base.1 - above as f32);
        let how = self.shell.create_positioner(&self.q, ());
        how.set_size(p.size.0.ceil().max(1.0) as i32, p.size.1.ceil().max(1.0) as i32);
        how.set_anchor_rect(at[0], at[1] + above, at[2], at[3]);
        use ConstraintAdjustment as C;
        let (anchor, gravity, or) = match p.side {
            Side::Below => (Anchor::BottomLeft, Gravity::BottomRight, C::FlipX | C::FlipY),
            Side::Above => (Anchor::TopLeft, Gravity::TopRight, C::FlipX | C::FlipY),
            Side::Beside => (Anchor::TopRight, Gravity::BottomRight, C::FlipX),
        };
        how.set_anchor(anchor);
        how.set_gravity(gravity);
        how.set_constraint_adjustment(or | C::SlideX | C::SlideY | C::ResizeY);
        // It's put right again when the screen changes.
        if how.version() >= 3 { how.set_reactive(); }
        (how, base, [base.0 + at[0] as f32, base.1 + (at[1] + above) as f32, at[2] as f32, at[3] as f32])
    }

    /// Where a part of the window goes: right where it is, even if that's not on the screen.
    fn position(&self, r: [f32; 4]) -> XdgPositioner {
        let how = self.shell.create_positioner(&self.q, ());
        how.set_size((r[2] as i32).max(1), (r[3] as i32).max(1));
        how.set_anchor_rect(0, 0, 1, 1);
        how.set_anchor(Anchor::TopLeft);
        how.set_gravity(Gravity::BottomRight);
        how.set_offset(r[0] as i32, r[1] as i32 + self.frame.above());
        how
    }
    /// The parts of the window's new frame that have surfaces of their own.
    pub(super) fn sync_parts(&mut self, new: Vec<Lifted>, epoch: u32) {
        let (lifts, scale, pointer) = (self.lifts(), self.scale, self.seats.get(self.active).map_or((0.0, 0.0), |s| s.2.at));
        for i in (0..self.parts.len()).rev() { if !new.iter().any(|l| self.parts[i].part.as_ref().is_some_and(|p| p.key == l.key)) { let o = self.parts.remove(i); self.leave(o, lifts); } }
        for l in new {
            // The corner nearest to where it was asked for.
            let near = |at: f32, from: f32, len: f32| if at > from + len / 2.0 { len } else { 0.0 };
            let mut now = Part { from: (near(pointer.0, l.at[0], l.at[2]), near(pointer.1, l.at[1], l.at[3])), key: l.key, quads: l.quads, apart: l.apart, epoch };
            let i = self.parts.iter().position(|o| o.part.as_ref().is_some_and(|p| p.key == now.key));
            let Some(i) = i.filter(|i| self.parts[*i].at == l.at || self.parts[*i].sheet.popup.version() >= 3) else {
                if let Some(i) = i { self.parts.remove(i); }
                let how = self.position(l.at);
                let sheet = self.sheet(&self.xdg, &how, l.pressed);
                how.destroy();
                let Some(sheet) = sheet else { continue };
                sheet.surface.commit();
                self.parts.push(Open { part: Some(now), at: l.at, base: (0.0, -self.frame.above() as f32), ..Open::new(sheet, scale) });
                continue;
            };
            if self.parts[i].at != l.at {
                let how = self.position(l.at);
                let o = &mut self.parts[i];
                (o.at, o.moves, o.settled) = (l.at, o.moves.wrapping_add(1), false);
                o.sheet.popup.reposition(&how, o.moves);
                how.destroy();
            }
            let o = &mut self.parts[i];
            if let Some(p) = &o.part {
                now.from = (p.from.0.min(l.at[2]), p.from.1.min(l.at[3]));
                if p.epoch == now.epoch && p.quads == now.quads && o.scale == scale { continue; }
            }
            (o.part, o.scale, o.dirty, self.light) = (Some(now), scale, true, true);
        }
    }

    /// Shows another one in an open popup. What was there stays on screen until the compositor has said where the new one goes and that's drawn.
    fn move_popup(&mut self, i: usize, p: &Popup) {
        let (how, base, at) = self.positioner(i.checked_sub(1).map(|n| &self.popups[n]), p);
        let o = &mut self.popups[i];
        (o.id, o.base, o.at, o.side, o.moves, o.settled, o.dirty) = (p.id, base, at, p.side, o.moves.wrapping_add(1), false, true);
        o.sheet.popup.reposition(&how, o.moves);
        how.destroy();
    }

    /// A new surface at a place on the window, or on a popup.
    fn sheet(&self, on: &XdgSurface, how: &XdgPositioner, pressed: bool) -> Option<Sheet> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (g, q, key) = (&self.globals, &self.q, NEXT.fetch_add(1, Ordering::Relaxed));
        let surface = self.comp.create_surface(q, ());
        let view = g.bind::<WpViewporter, _, _>(q, 1..=1, ()).ok().map(|v| v.get_viewport(&surface, q, ()));
        let xdg = self.shell.get_xdg_surface(&surface, q, key);
        let popup = xdg.get_popup(Some(on), how, q, key);
        Some(Sheet { blur: None, key, pressed, surface, view, fraction: None, xdg, popup })
    }

    fn open_popup(&mut self, p: &Popup) -> Option<()> {
        let below = self.popups.last();
        let (how, base, at) = self.positioner(below, p);
        let sheet = self.sheet(below.map_or(&self.xdg, |o| &o.sheet.xdg), &how, true);
        how.destroy();
        let mut sheet = sheet?;
        sheet.fraction = sheet.view.as_ref().and_then(|_| Some(self.globals.bind::<WpFractionalScaleManagerV1, _, _>(&self.q, 1..=1, ()).ok()?.get_fractional_scale(&sheet.surface, &self.q, sheet.key)));
        // The first one has the keyboard and all presses. Others belong to it, and their events come here anyway.
        if below.is_none() && let Some((_, seat, t)) = self.seats.get(self.active) { sheet.popup.grab(seat, t.pressed); }
        sheet.surface.commit();
        self.popups.push(Open { id: p.id, base, at, side: p.side, ..Open::new(sheet, self.scale) });
        Some(())
    }

    /// Prepares what takes over when a popup closes. It's on the window, as the popup's own parent may close with it, and exactly in its place.
    fn prepare(&self, o: &mut Open) {
        let Some(place) = o.there.filter(|p| design::closes() && o.after.as_ref().is_none_or(|a| a.1 != *p)) else { return };
        let how = self.position(place);
        let sheet = self.sheet(&self.xdg, &how, false);
        how.destroy();
        if let Some(s) = &sheet { s.surface.commit(); }
        o.after = sheet.map(|s| (s, place, false));
    }

    pub(super) fn draw_popups(&mut self, app: &mut impl Program, p: &mut Painter) {
        self.draw_leaving(p);
        let ground = self.ground();
        self.draw_parts(p, ground);
        for i in 0..self.popups.len() {
            let o = &mut self.popups[i];
            let Some(place) = o.place.filter(|_| !o.waiting && o.settled) else { continue };
            let (id, k) = (o.id, o.scale as f32 / 120.0);
            let Some(look) = o.step(ground) else { continue };
            let (w, h) = (place[2] + AROUND * 2.0, place[3] + AROUND * 2.0);
            let px = |v: f32| ((v * k).round() as u32).max(1);
            let size = (px(w), px(h));
            let new = std::mem::take(&mut o.dirty) || o.shown.as_ref().is_some_and(|s| s.epoch != p.epoch || s.ground != ground);
            // What the window's last frame was made of is still needed.
            let (frame, apart, epoch) = (std::mem::take(&mut p.quads), std::mem::take(&mut p.apart), p.epoch);
            if new { for _ in 0..8 {
                p.start(size.0 as f32, size.1 as f32);
                app.draw_popup(id, p, self, place, k);
                if !p.ran_out() { break; }
            } }
            if new && ground < 1.0 { thin(&mut p.quads, [w - AROUND * 2.0, h - AROUND * 2.0].map(|v| v * k), ground); }
            let mut o = self.popups.remove(i);
            let ok = self.show_popup(&mut o, p, new.then_some((size, (w, h), ground)), look).is_some();
            if ok { self.prepare(&mut o); }
            self.popups.insert(i, o);
            (p.quads, p.apart) = (frame, apart);
            if p.epoch != epoch { self.dirty = true; }
            // Without room for its pixels it would hold the keyboard unseen.
            if !ok { self.close_popups(i, false); self.events.push(Event::Dismissed(id)); return; }
        }
    }
    /// The same for parts of the window. What's on them comes from its last frame.
    fn draw_parts(&mut self, p: &mut Painter, ground: f32) {
        for i in 0..self.parts.len() {
            let o = &mut self.parts[i];
            let (Some(place), Some(part)) = (o.place.filter(|_| !o.waiting && o.settled), &o.part) else { continue };
            let (k, epoch) = (o.scale as f32 / 120.0, part.epoch);
            let Some(look) = o.step(ground) else { continue };
            // Something else needed all of the atlas meanwhile.
            if epoch != p.epoch { (o.dirty, self.dirty) = (true, true); continue; }
            let new = std::mem::take(&mut o.dirty) || o.shown.as_ref().is_some_and(|s| s.ground != ground);
            let (w, h) = (place[2] + AROUND * 2.0, place[3] + AROUND * 2.0);
            let size = [w, h].map(|v| ((v * k).round() as u32).max(1));
            let (frame, apart) = (std::mem::take(&mut p.quads), std::mem::take(&mut p.apart));
            if new && let Some(n) = &o.part { p.quads.clone_from(&n.quads); p.apart.clone_from(&n.apart); thin(&mut p.quads, [place[2] * k, place[3] * k], ground); }
            let mut o = self.parts.remove(i);
            let ok = self.show_popup(&mut o, p, new.then_some(((size[0], size[1]), (w, h), ground)), look).is_some();
            if ok { self.prepare(&mut o); }
            self.parts.insert(i, o);
            (p.quads, p.apart) = (frame, apart);
            if !ok { self.parts.clear(); (self.refused, self.dirty) = (REFUSED, true); return; }
        }
    }

    /// `new` is how big it is in pixels and in points, and how much of its ground there is, if the painter has made it anew. Otherwise only its motion goes on.
    fn show_popup(&mut self, o: &mut Open, p: &mut Painter, new: Option<Drawn>, look: Option<(f32, f32)>) -> Option<()> {
        let (first, moves) = (o.shown.is_none(), look.is_some());
        o.there = o.place;
        let place = o.place?;
        let from = o.corner(place);
        let s = o.shown.get_or_insert_default();
        if let Some((size, points, ground)) = new {
            // The same as before, and at rest since then.
            let same = !first && s.still && !moves && s.quads == p.quads && s.epoch == p.epoch && s.size == size;
            std::mem::swap(&mut s.quads, &mut p.quads);
            std::mem::swap(&mut s.apart, &mut p.apart);
            (s.epoch, s.size, s.points, s.ground) = (p.epoch, size, points, ground);
            if same { if std::mem::take(&mut o.acked) { o.sheet.surface.commit(); } return Some(()); }
        }
        s.still = !moves;
        let k = s.size.0 as f32 / s.points.0;
        show((&self.comp, &self.shm), &self.q, self.effects.as_ref(), &mut o.sheet, s, p, look.map(|l| moved(l, from, k)), first || std::mem::take(&mut o.acked))?;
        o.waiting = true;
        // What's to open on it can come now.
        if first { self.light = true; }
        Some(())
    }

    /// Before the atlas goes: what's on them becomes a picture, so that they can still close as they should.
    pub(super) fn keep_parts(&mut self, p: &mut Painter) {
        for s in self.parts.iter_mut().filter_map(|o| o.shown.as_mut()).filter(|s| s.epoch == p.epoch && design::closes()) {
            let (w, h) = s.size;
            let on = |q: &Quad| !matches!(q.kind, Kind::Rect | Kind::Shadow);
            p.quads = s.quads.iter().filter(|q| on(q)).copied().collect();
            p.apart = std::mem::take(&mut s.apart);
            let mut px = vec![0u32; w as usize * h as usize];
            p.draw(&mut px, w as usize, [0, 0, w as i32, h as i32]);
            s.quads.retain(|q| !on(q));
            let all = [0.0, 0.0, w as f32, h as f32];
            s.quads.push(Quad { rect: all, clip: all, uv: all, color: [255; 4], radius: 0.0, line: 0.0, kind: Kind::Apart, apart: u32::MAX });
            s.apart = vec![Rc::new(Pixels { id: u32::MAX, w, h, mask: false, data: px.iter().flat_map(|c| c.to_ne_bytes()).collect::<Vec<u8>>().into(), apart: Some(Apart { row: w, solid: false }) })];
            s.epoch = KEPT;
        }
    }

    /// The next step of those that close.
    fn draw_leaving(&mut self, p: &mut Painter) {
        let (on, q, effects) = ((&self.comp, &self.shm), &self.q, self.effects.as_ref());
        self.leaving.retain_mut(|l| {
            if l.waiting { return true; }
            // The first step comes with the change itself.
            let first = l.gone == 0.0;
            l.gone += if first { 0.008 } else { l.last.elapsed().as_secs_f32().min(STEP) };
            l.last = Instant::now();
            let Some(look) = design::closing(l.look, l.gone).filter(|_| motion() && [p.epoch, KEPT].contains(&l.shown.epoch)) else { return false };
            let k = l.shown.size.0 as f32 / l.shown.points.0;
            l.waiting = true;
            let mut m = moved(look, l.from, k);
            // What's blurred behind it can't fade with it, and would be left alone at the end.
            if design::get().close_all && l.shown.ground >= 1.0 {
                (m.all, m.ink) = (m.ink, 1.0);
                // Its shadow would show through its ground meanwhile, and make it darker.
                if first { let (w, h) = l.shown.points; thin(&mut l.shown.quads, [w - AROUND * 2.0, h - AROUND * 2.0].map(|v| v * k), 1.0); }
            }
            show(on, q, effects, &mut l.sheet, &mut l.shown, p, Some(m), first).is_some()
        });
    }
}

fn moved((scale, ink): (f32, f32), from: (f32, f32), k: f32) -> Moved { Moved { scale, from: ((from.0 + AROUND) * k, (from.1 + AROUND) * k), ink, all: 1.0 } }

/// How big a popup is in pixels and in points, and how much of its ground there is.
type Drawn = ((u32, u32), (f32, f32), f32);

/// The ground of a popup: the first thing on it that's as large as all of it.
fn ground(v: &[Quad], [w, h]: [f32; 2]) -> Option<usize> { v.iter().position(|q| q.kind == Kind::Rect && q.line == 0.0 && (q.rect[2] - w).abs() < 2.0 && (q.rect[3] - h).abs() < 2.0) }
/// How much of the light that the compositor has along the edge of glass is covered.
const COVERS: f32 = 0.45;
/// Leaves only so much of that, and nothing of the shadow under it. The line around it goes too: glass has a light there of its own,
/// and both together are far brighter than either. What's there instead has the ground's colour, and dims that light.
fn thin(v: &mut [Quad], size: [f32; 2], left: f32) {
    let Some(i) = ground(v, size) else { return };
    let (at, own) = (v[i].rect, v[i].color);
    if let Some(l) = v[i + 1..].iter_mut().find(|q| q.kind == Kind::Rect && q.line > 0.0 && q.rect == at) { l.color = [own[0], own[1], own[2], (own[3] as f32 * COVERS).round() as u8]; }
    v[i].color[3] = (v[i].color[3] as f32 * left).round() as u8;
    if let Some(s) = i.checked_sub(1).map(|i| &mut v[i]).filter(|s| s.kind == Kind::Shadow) { s.uv[0] = 1.0; }
}
/// Where something shines through one, in points: where its ground is.
fn behind(s: &Shown, by: Option<&Moved>) -> Vec<[i32; 4]> {
    let (k, w, h) = (s.size.0 as f32 / s.points.0, s.points.0 - AROUND * 2.0, s.points.1 - AROUND * 2.0);
    let Some(i) = ground(&s.quads, [w * k, h * k]).filter(|_| s.ground < 1.0) else { return vec![] };
    // At rest it's where the compositor has put it, and not a rounded pixel beside that.
    let q = Quad { rect: [AROUND * k, AROUND * k, w * k, h * k], ..s.quads[i] };
    let q = by.map_or(q, |m| m.quad(&q));
    rows(q.rect.map(|v| v / k), q.radius / k)
}

/// Puts it on the screen. `new` when its place or size may be.
#[allow(clippy::too_many_arguments)]
fn show((comp, pool): (&WlCompositor, &WlShm), q: &QueueHandle<Window>, effects: Option<&(ExtBackgroundEffectManagerV1, WlCompositor)>, on: &mut Sheet, s: &mut Shown, p: &mut Painter, by: Option<Moved>, new: bool) -> Option<()> {
    let (size, points) = (s.size, s.points);
    s.buffers.retain(|b| b.busy || b.size == size);
    let all = [0, 0, size.0 as i32, size.1 as i32];
    let n = match s.buffers.iter().position(|b| !b.busy) {
        Some(n) => n,
        None => { let (wl, fd) = shm(pool, q, size)?; s.buffers.push(Buffer { wl, fd, size, busy: false, old: all }); s.buffers.len() - 1 }
    };
    let mut swap = |p: &mut Painter| { std::mem::swap(&mut s.quads, &mut p.quads); std::mem::swap(&mut s.apart, &mut p.apart); };
    swap(p);
    let done = paint(&s.buffers[n].fd, size, p, all, by.as_ref());
    swap(p);
    if !done { return None; }
    s.buffers[n].busy = true;
    if new {
        // The menu without its shadow: what the compositor rounds, blurs and keeps on the screen, and what can be pressed.
        let (a, w, h) = (AROUND as i32, (points.0 - AROUND * 2.0) as i32, (points.1 - AROUND * 2.0) as i32);
        on.xdg.set_window_geometry(a, a, w, h);
        { let r: WlRegion = comp.create_region(q, ()); if on.pressed { r.add(a, a, w, h); } on.surface.set_input_region(Some(&r)); r.destroy(); }
    }
    // What's behind it is blurred where it is in this very frame.
    let area = behind(s, by.as_ref());
    if area.is_empty() { if let Some((b, _)) = on.blur.take() { b.destroy(); } }
    else if on.blur.as_ref().is_none_or(|b| b.1 != area) && let Some((m, c)) = effects {
        let (effect, last) = on.blur.get_or_insert_with(|| (m.get_background_effect(&on.surface, q, ()), vec![]));
        let r = c.create_region(q, ());
        for [x, y, w, h] in &area { r.add(*x, *y, *w, *h); }
        effect.set_blur_region(Some(&r));
        r.destroy();
        *last = area;
    }
    if let Some(v) = &on.view { v.set_destination(points.0 as i32, points.1 as i32); }
    on.surface.attach(Some(&s.buffers[n].wl), 0, 0);
    on.surface.damage_buffer(0, 0, all[2], all[3]);
    on.surface.frame(q, on.key);
    on.surface.commit();
    Some(())
}

/// The corner of a popup, from its own, that's at what it belongs to. The compositor may have put it on the other side.
fn corner(at: [f32; 4], side: Side, r: [f32; 4]) -> (f32, f32) {
    // Its near and its far edge, and what each of them would be at.
    let one = |r: f32, len: f32, near: f32, far: f32| if (r - near).abs() <= (r + len - far).abs() { 0.0 } else { len };
    let (left, right, top, bottom) = (at[0], at[0] + at[2], at[1], at[1] + at[3]);
    match side {
        Side::Below => (one(r[0], r[2], left, right), one(r[1], r[3], bottom, top)),
        Side::Above => (one(r[0], r[2], left, right), if (r[1] + r[3] - top).abs() <= (r[1] - bottom).abs() { r[3] } else { 0.0 }),
        Side::Beside => (one(r[0], r[2], right, left), one(r[1], r[3], top, bottom)),
    }
}

/// The nearest whole rectangle inside what it's in, at least one point big. A compositor may refuse any other.
fn within(r: [f32; 4], room: (f32, f32)) -> [i32; 4] {
    let one = |a: f32, len: f32, room: f32| { let room = (room as i32).max(1); let from = (a.floor() as i32).clamp(0, room - 1); (from, ((a + len).ceil() as i32).clamp(from + 1, room)) };
    let ((x0, x1), (y0, y1)) = (one(r[0], r[2], room.0), one(r[1], r[3], room.1));
    [x0, y0, x1 - x0, y1 - y0]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_a_popup_belongs_to_is_in_the_window() {
        assert_eq!(within([10.4, 20.6, 30.0, 5.0], (100.0, 100.0)), [10, 20, 31, 6]);
        assert_eq!(within([99.9, 100.0, 1.0, 1.0], (100.0, 100.0)), [99, 99, 1, 1]);
        assert_eq!(within([-9.0, -9.0, 4.0, 4.0], (100.0, 100.0)), [0, 0, 1, 1]);
        assert_eq!(within([50.0, 90.0, 900.0, 900.0], (100.0, 100.0)), [50, 90, 50, 10]);
        assert_eq!(within([0.0, 0.0, 0.0, 0.0], (0.0, 0.0)), [0, 0, 1, 1]);
    }
    #[test]
    fn a_menu_grows_from_what_it_belongs_to() {
        let press = [500.0, 300.0, 1.0, 1.0];
        let below = |x, y| corner(press, Side::Below, [x, y, 270.0, 400.0]);
        assert_eq!([below(500.0, 301.0), below(231.0, 301.0), below(500.0, -100.0), below(231.0, -100.0)], [(0.0, 0.0), (270.0, 0.0), (0.0, 400.0), (270.0, 400.0)]);
        // Pushed in where it fits on neither side.
        assert_eq!((below(480.0, 301.0), below(500.0, 20.0)), ((0.0, 0.0), (0.0, 400.0)));
        let button = [100.0, 500.0, 80.0, 40.0];
        assert_eq!((corner(button, Side::Above, [100.0, 100.0, 270.0, 400.0]), corner(button, Side::Above, [100.0, 540.0, 270.0, 400.0])), ((0.0, 400.0), (0.0, 0.0)));
        let entry = [104.0, 200.0, 262.0, 44.0];
        assert_eq!((corner(entry, Side::Beside, [366.0, 200.0, 270.0, 300.0]), corner(entry, Side::Beside, [-166.0, 200.0, 270.0, 300.0]), corner(entry, Side::Beside, [366.0, -50.0, 270.0, 300.0])), ((0.0, 0.0), (270.0, 0.0), (0.0, 300.0)));
    }
    #[test]
    fn blur_is_where_the_menu_is() {
        let quad = |kind, line| Quad { rect: [80.0, 80.0, 540.0, 400.0], clip: [0.0, 0.0, 700.0, 560.0], uv: [0.0; 4], color: [9, 9, 9, 240], radius: 32.0, line, kind, apart: 0 };
        let shown = |ground| { let mut quads = vec![quad(Kind::Shadow, 48.0), quad(Kind::Rect, 0.0), quad(Kind::Rect, 2.0), Quad { rect: [92.0, 92.0, 516.0, 64.0], ..quad(Kind::Rect, 0.0) }]; if ground < 1.0 { thin(&mut quads, [540.0, 400.0], ground); } Shown { quads, size: (700, 560), points: (350.0, 280.0), ground, ..Shown::default() } };
        // The ground is thinner, the shadow knows, and the line around it only dims the light there.
        assert_eq!((shown(0.5).quads.iter().map(|q| q.color[3]).collect::<Vec<_>>(), shown(0.5).quads[0].uv[0], shown(0.0).quads[1].color[3]), (vec![240, 120, 108, 240], 1.0, 0));
        let end = |v: &[[i32; 4]]| (v.iter().map(|r| r[0]).min(), v.first().map(|r| r[1]), v.iter().map(|r| r[0] + r[2]).max(), v.last().map(|r| r[1] + r[3]));
        for ground in [0.0, 0.5] { assert_eq!(end(&behind(&shown(ground), None)), (Some(40), Some(40), Some(310), Some(240))); }
        // It gets smaller with it, at the same corner.
        let m = moved((0.94, 0.4), (270.0, 0.0), 2.0);
        assert_eq!(end(&behind(&shown(0.5), Some(&m))), (Some(57), Some(40), Some(310), Some(228)));
        assert!(behind(&shown(1.0), None).is_empty() && behind(&Shown { quads: vec![], ..shown(0.5) }, None).is_empty());
        // Where a point isn't a whole number of pixels nothing is left out at the edges.
        for k in [1.25f32, 1.5, 1.1] {
            let px = |v: f32| (v * k).round();
            let s = Shown { quads: vec![Quad { rect: [px(40.0), px(40.0), px(271.0), px(333.0)], ..quad(Kind::Rect, 0.0) }], size: (px(351.0) as u32, px(413.0) as u32), points: (351.0, 413.0), ground: 0.5, ..Shown::default() };
            assert_eq!(end(&behind(&s, None)), (Some(40), Some(40), Some(311), Some(373)), "{k}");
        }
    }
    #[test]
    fn room_for_the_shadow_is_whole_pixels() {
        for percent in (100..=300).step_by(5) { let v = AROUND * (percent * 120 / 100) as f32 / 120.0; assert_eq!(v, v.round(), "{percent}"); }
    }
}
