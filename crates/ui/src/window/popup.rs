//! Menus: surfaces of their own above the window, which may reach beyond it. There's one only while it's open.
//!
//! They're drawn by the CPU. A menu is small and rarely changes, so there's nothing to gain from a second swapchain, and
//! the driver would first have to be loaded for it.

use std::sync::atomic::{AtomicU64, Ordering};

use wayland_client::protocol::{wl_callback::WlCallback, wl_compositor::WlCompositor, wl_region::WlRegion, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1::{self, WpFractionalScaleV1}};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::shell::client::{xdg_popup::{self, XdgPopup}, xdg_positioner::{Anchor, ConstraintAdjustment, Gravity, XdgPositioner}, xdg_surface::{self, XdgSurface}};

use super::{Buffer, Event, Program, Window, paint, shm};
use crate::paint::{Painter, Quad};

/// Where a popup goes beside what it belongs to. The compositor puts it elsewhere if there's no room.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side { Below, Above, Beside }

/// What the program wants open. `at` is what it belongs to, in points from the window's corner, or from that of the popup before it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Popup { pub id: u64, pub at: [f32; 4], pub side: Side, pub size: (f32, f32) }

/// Room for the shadow. It's a whole number of pixels at every scale that's a multiple of 5 %, so that edges are where the
/// compositor expects them.
pub const AROUND: f32 = 40.0;

pub(super) struct Open {
    /** Its own for as long as it's there, while `id` is what it shows now. */ key: u64, id: u64, surface: WlSurface, view: Option<WpViewport>, fraction: Option<WpFractionalScaleV1>, xdg: XdgSurface, popup: XdgPopup,
    /// Where what it belongs to is, and where it is itself once that's known. Both from the window's corner.
    base: (f32, f32), next: Option<[f32; 4]>, place: Option<[f32; 4]>, /** Where what's on screen is. */ there: Option<[f32; 4]>,
    /// How often it was moved, the last move the compositor knows of, and whether it has given a place for the last one.
    moves: u32, moved: u32, settled: bool,
    scale: u32, acked: bool, pub(super) waiting: bool, pub(super) dirty: bool, shown: Option<(Vec<Quad>, u32, (u32, u32))>, pub(super) buffers: Vec<Buffer>,
}
impl Drop for Open {
    fn drop(&mut self) {
        self.popup.destroy();
        self.xdg.destroy();
        if let Some(f) = &self.fraction { f.destroy(); }
        if let Some(v) = &self.view { v.destroy(); }
        self.surface.destroy();
    }
}

impl Dispatch<XdgSurface, u64> for Window {
    fn event(s: &mut Self, x: &XdgSurface, e: xdg_surface::Event, id: &u64, _: &Connection, _: &QueueHandle<Self>) {
        let xdg_surface::Event::Configure { serial } = e else { return };
        x.ack_configure(serial);
        if let Some(o) = s.popup(*id) { (o.place, o.acked, o.dirty, o.settled) = (o.next, true, true, o.moves == o.moved); s.light = true; }
    }
}
impl Dispatch<XdgPopup, u64> for Window {
    fn event(s: &mut Self, _: &XdgPopup, e: xdg_popup::Event, id: &u64, _: &Connection, _: &QueueHandle<Self>) {
        match e {
            xdg_popup::Event::Configure { x, y, width, height } => if let Some(o) = s.popup(*id) { o.next = Some([o.base.0 + x as f32, o.base.1 + y as f32, width.max(1) as f32, height.max(1) as f32]); },
            xdg_popup::Event::Repositioned { token } => if let Some(o) = s.popup(*id) { o.moved = token; },
            // Pressed elsewhere, or it was never allowed. Those on it go as well, and the innermost first.
            xdg_popup::Event::PopupDone => if let Some(i) = s.popups.iter().position(|o| o.key == *id) { let id = s.popups[i].id; s.close_popups(i); s.events.push(Event::Dismissed(id)); },
            _ => {}
        }
    }
}
impl Dispatch<WlCallback, u64> for Window { fn event(s: &mut Self, _: &WlCallback, _: wayland_client::protocol::wl_callback::Event, id: &u64, _: &Connection, _: &QueueHandle<Self>) { if let Some(o) = s.popup(*id) { o.waiting = false; } } }
impl Dispatch<WpFractionalScaleV1, u64> for Window {
    fn event(s: &mut Self, _: &WpFractionalScaleV1, e: wp_fractional_scale_v1::Event, id: &u64, _: &Connection, _: &QueueHandle<Self>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e && let Some(o) = s.popup(*id) { (o.scale, o.dirty) = (scale, true); s.light = true; }
    }
}

impl Window {
    fn popup(&mut self, key: u64) -> Option<&mut Open> { self.popups.iter_mut().find(|o| o.key == key) }
    /// How far a surface's corner is from the window's.
    pub(super) fn origin(&self, s: &WlSurface) -> (f32, f32) { self.popups.iter().find(|o| o.surface == *s).and_then(|o| o.there).map_or((0.0, 0.0), |p| (p[0] - AROUND, p[1] - AROUND)) }
    /// Draws only what's open over the window again.
    pub fn redraw_popups(&mut self) { self.light = true; for o in &mut self.popups { o.dirty = true; } }

    pub(super) fn close_popups(&mut self, from: usize) { while self.popups.len() > from { self.popups.pop(); } }
    /// Closes what the program doesn't want any more, and opens what's new.
    pub(super) fn sync_popups(&mut self, app: &mut impl Program) {
        self.light = false;
        let want = app.popups();
        let same = self.popups.iter().zip(&want).take_while(|(o, w)| o.id == w.id).count();
        // Another one in the same place takes over what's there, so that nothing is gone in between. The first one can't, since its grab is for one press.
        if same > 0 && let Some(w) = want.get(same) && self.popups.get(same).is_some_and(|o| o.shown.is_some() && o.popup.version() >= 3) { self.close_popups(same + 1); self.move_popup(same, w); }
        else { self.close_popups(same); }
        // One goes on another only once that's on screen.
        for w in &want[self.popups.len()..] {
            if self.popups.last().is_some_and(|o| o.shown.is_none() || !o.settled) || self.open_popup(w).is_none() { break; }
        }
    }

    /// Where one goes on the one below it, and where that is.
    fn positioner(&self, below: Option<&Open>, p: &Popup) -> (XdgPositioner, (f32, f32)) {
        let (base, room) = below.and_then(|o| o.place).map_or(((0.0, 0.0), (self.size.0 as f32, self.size.1 as f32)), |r| ((r[0], r[1]), (r[2], r[3])));
        let at = within(p.at, room);
        let how = self.shell.create_positioner(&self.q, ());
        how.set_size(p.size.0.ceil().max(1.0) as i32, p.size.1.ceil().max(1.0) as i32);
        how.set_anchor_rect(at[0], at[1], at[2], at[3]);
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
        (how, base)
    }

    /// Shows another one in an open popup. What was there stays on screen until the compositor has said where the new one goes and that's drawn.
    fn move_popup(&mut self, i: usize, p: &Popup) {
        let (how, base) = self.positioner(i.checked_sub(1).map(|n| &self.popups[n]), p);
        let o = &mut self.popups[i];
        (o.id, o.base, o.moves, o.settled, o.dirty) = (p.id, base, o.moves.wrapping_add(1), false, true);
        o.popup.reposition(&how, o.moves);
        how.destroy();
    }

    fn open_popup(&mut self, p: &Popup) -> Option<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let key = NEXT.fetch_add(1, Ordering::Relaxed);
        let (g, q) = (&self.globals, &self.q);
        let surface = g.bind::<WlCompositor, _, _>(q, 4..=6, ()).ok()?.create_surface(q, ());
        let view = g.bind::<WpViewporter, _, _>(q, 1..=1, ()).ok().map(|v| v.get_viewport(&surface, q, ()));
        let fraction = view.as_ref().and_then(|_| Some(g.bind::<WpFractionalScaleManagerV1, _, _>(q, 1..=1, ()).ok()?.get_fractional_scale(&surface, q, key)));
        let xdg = self.shell.get_xdg_surface(&surface, q, key);
        let below = self.popups.last();
        let (how, base) = self.positioner(below, p);
        let popup = xdg.get_popup(Some(below.map_or(&self.xdg, |o| &o.xdg)), &how, q, key);
        how.destroy();
        // The first one has the keyboard and all presses. Others belong to it, and their events come here anyway.
        if below.is_none() && let Some((_, seat, t)) = self.seats.get(self.active) { popup.grab(seat, t.pressed); }
        surface.commit();
        self.popups.push(Open { key, id: p.id, surface, view, fraction, xdg, popup, base, next: None, place: None, there: None, moves: 0, moved: 0, settled: false, scale: self.scale, acked: false, waiting: false, dirty: true, shown: None, buffers: vec![] });
        Some(())
    }

    pub(super) fn draw_popups(&mut self, app: &mut impl Program, p: &mut Painter) {
        for i in 0..self.popups.len() {
            let o = &mut self.popups[i];
            let Some(place) = o.place.filter(|_| o.dirty && !o.waiting && o.settled) else { continue };
            let (id, k) = (o.id, o.scale as f32 / 120.0);
            o.dirty = false;
            let (w, h) = (place[2] + AROUND * 2.0, place[3] + AROUND * 2.0);
            let px = |v: f32| ((v * k).round() as u32).max(1);
            let size = (px(w), px(h));
            // What the window's last frame was made of is still needed.
            let (frame, apart, epoch) = (std::mem::take(&mut p.quads), std::mem::take(&mut p.apart), p.epoch);
            for _ in 0..8 {
                p.start(size.0 as f32, size.1 as f32);
                app.draw_popup(id, p, self, place, k);
                if !p.ran_out() { break; }
            }
            let ok = self.show_popup(i, p, size, (w, h)).is_some();
            (p.quads, p.apart) = (frame, apart);
            if p.epoch != epoch { self.dirty = true; }
            // Without room for its pixels it would hold the keyboard unseen.
            if !ok { self.close_popups(i); self.events.push(Event::Dismissed(id)); return; }
        }
    }

    fn show_popup(&mut self, i: usize, p: &Painter, size: (u32, u32), points: (f32, f32)) -> Option<()> {
        let o = &mut self.popups[i];
        let first = o.shown.is_none();
        o.there = o.place;
        if o.shown.as_ref().is_some_and(|s| s.0 == p.quads && s.1 == p.epoch && s.2 == size) { if std::mem::take(&mut o.acked) { o.surface.commit(); } return Some(()); }
        o.buffers.retain(|b| b.busy || b.size == size);
        let all = [0, 0, size.0 as i32, size.1 as i32];
        let n = match o.buffers.iter().position(|b| !b.busy) {
            Some(n) => n,
            None => { let (wl, fd) = shm(&self.globals, &self.q, size)?; o.buffers.push(Buffer { wl, fd, size, busy: false, old: all }); o.buffers.len() - 1 }
        };
        if !paint(&o.buffers[n].fd, size, p, all) { return None; }
        o.buffers[n].busy = true;
        if first || o.acked {
            // The menu without its shadow: what the compositor rounds, blurs and keeps on the screen, and what can be pressed.
            let (a, w, h) = (AROUND as i32, (points.0 - AROUND * 2.0) as i32, (points.1 - AROUND * 2.0) as i32);
            o.xdg.set_window_geometry(a, a, w, h);
            if let Ok(c) = self.globals.bind::<WlCompositor, _, _>(&self.q, 4..=6, ()) { let r: WlRegion = c.create_region(&self.q, ()); r.add(a, a, w, h); o.surface.set_input_region(Some(&r)); r.destroy(); }
        }
        if let Some(v) = &o.view { v.set_destination(points.0 as i32, points.1 as i32); }
        o.surface.attach(Some(&o.buffers[n].wl), 0, 0);
        o.surface.damage_buffer(0, 0, all[2], all[3]);
        o.surface.frame(&self.q, o.key);
        o.surface.commit();
        (o.waiting, o.acked) = (true, false);
        let s = o.shown.get_or_insert_default();
        s.0.clone_from(&p.quads);
        (s.1, s.2) = (p.epoch, size);
        // What's to open on it can come now.
        if first { self.light = true; }
        Some(())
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
    fn room_for_the_shadow_is_whole_pixels() {
        for percent in (100..=300).step_by(5) { let v = AROUND * (percent * 120 / 100) as f32 / 120.0; assert_eq!(v, v.round(), "{percent}"); }
    }
}
