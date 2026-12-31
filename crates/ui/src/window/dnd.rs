//! Files dragged over the window and let go there. Who takes them does the work, moving included, and tells the source once it's done.

use super::*;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub(super) const FILES: &str = "text/uri-list";

/// What becomes of files let go over the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Take { Copy, Move }

/// What's known of an offer. Both are sets of actions as the protocol counts them: what its source allows, and what the compositor chose.
#[derive(Default)]
pub struct Offered { pub(super) mimes: Mutex<Vec<String>>, source: AtomicU32, action: AtomicU32, uris: OnceLock<String> }
impl Offered {
    fn allows(&self, a: DndAction) -> bool { self.source.load(Relaxed) & a.bits() != 0 }
    fn is(&self, a: DndAction) -> bool { self.action.load(Relaxed) == a.bits() }
}
type Data = Arc<Offered>;

impl Dispatch<wl_data_offer::WlDataOffer, Data> for Window {
    fn event(_: &mut Self, _: &wl_data_offer::WlDataOffer, e: wl_data_offer::Event, d: &Data, _: &Connection, _: &QueueHandle<Self>) {
        use wl_data_offer::Event as E;
        match e {
            E::Offer { mime_type } => d.mimes.lock().unwrap().push(mime_type),
            E::SourceActions { source_actions } => d.source.store(source_actions.into(), Relaxed),
            E::Action { dnd_action } => d.action.store(dnd_action.into(), Relaxed),
            _ => {}
        }
    }
}

/// All that may be done, and what's preferred. The compositor chooses: some go by the keys held, others only by this.
fn wanted(t: Option<Take>, either: bool) -> (DndAction, DndAction) {
    let Some(t) = t else { return (DndAction::None, DndAction::None) };
    let a = match t { Take::Copy => DndAction::Copy, Take::Move => DndAction::Move };
    (if either { DndAction::Copy | DndAction::Move } else { a }, a)
}

/// Files that were let go over the window. The source waits until `done`. If this goes without that, it hears that nothing came of it, and so has no reason to remove anything.
pub struct Landing { offer: wl_data_offer::WlDataOffer, data: Data, conn: Connection }
impl std::fmt::Debug for Landing { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "Landing({})", self.data.action.load(Relaxed)) } }
impl Landing {
    /// Whether source and compositor agreed on moving. Otherwise the files have to stay where they are.
    pub fn moves(&self) -> bool { self.offer.version() >= 3 && self.data.is(DndAction::Move) }
    /// All of it is copied, or moved. Not for a part: the source may remove its files after a move.
    pub fn done(self, t: Take) {
        let (a, ok) = match t { Take::Move => (DndAction::Move, self.moves()), Take::Copy => (DndAction::Copy, self.data.is(DndAction::Copy) || self.data.allows(DndAction::Copy)) };
        // Said once more, as an earlier wish may still be on its way.
        if ok && self.offer.version() >= 3 { self.offer.set_actions(a, a); self.offer.finish(); }
    }
}
impl Drop for Landing { fn drop(&mut self) { self.offer.destroy(); self.conn.flush().ok(); } }

/// One over the window. A serial of 0: it has nothing for us.
pub(super) struct Over { offer: wl_data_offer::WlDataOffer, serial: u32, take: Option<(Option<Take>, bool)> }
fn data(o: &wl_data_offer::WlDataOffer) -> Data { o.data::<Data>().cloned().unwrap_or_default() }

impl Dispatch<wl_data_device::WlDataDevice, u32> for Window {
    fn event(s: &mut Self, _: &wl_data_device::WlDataDevice, e: wl_data_device::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        use wl_data_device::Event as E;
        let Some(i) = s.seat(*name) else { return };
        let beside = matches!(&e, E::Enter { surface, .. } if s.rim(surface).is_some());
        let own = s.dragging.is_some();
        let t = &mut s.seats[i].2;
        match e {
            E::Selection { id } => if let Some(o) = std::mem::replace(&mut t.selection, id) { o.destroy(); },
            E::Enter { serial, x, y, id: Some(offer), .. } => {
                // Until the program wants them. Beside the window nothing can be let go, nor while others were and are still to be named.
                offer.accept(serial, None);
                let d = data(&offer);
                let files = !beside && !s.landing && d.mimes.lock().unwrap().iter().any(|m| m == FILES);
                if let Some(o) = t.drag.replace(Over { offer: offer.clone(), serial: if files { serial } else { 0 }, take: None }) { o.offer.destroy(); }
                if !files { return; }
                t.at = (x as f32, y as f32);
                s.events.push(Event::DragOver(x as f32, y as f32));
                // Where they are only matters if they may be moved. Some sources make files when asked, but those only offer copies.
                if own || !d.allows(DndAction::Move) { return; }
                let r = receive(&s.conn, |fd| offer.receive(FILES.into(), fd));
                let (tx, w) = (s.sent.clone(), s.waker.clone());
                std::thread::spawn(move || if let Some(v) = r.and_then(|r| r.read(SILENCE)).filter(|v| !v.is_empty()) { d.uris.set(String::from_utf8_lossy(&v).into_owned()).ok(); tx.send(Event::DragFiles).ok(); w.wake(); });
            }
            E::Motion { x, y, .. } => { t.at = (x as f32, y as f32); if t.drag.as_ref().is_some_and(|d| d.serial != 0) { s.events.push(Event::DragOver(x as f32, y as f32)); } }
            // This also comes after a drop, which isn't leaving.
            E::Leave => if let Some(o) = t.drag.take() { o.offer.destroy(); s.events.push(Event::DragLeave); },
            E::Drop => {
                let ((x, y), Some(o)) = (t.at, t.drag.take()) else { return };
                if o.serial == 0 || o.take.is_none_or(|t| t.0.is_none()) { o.offer.destroy(); s.events.push(Event::DragLeave); return; }
                let land = Landing { data: data(&o.offer), offer: o.offer, conn: s.conn.clone() };
                let known = land.data.uris.get().cloned();
                let r = if known.is_none() { receive(&s.conn, |fd| land.offer.receive(FILES.into(), fd)) } else { None };
                let (tx, w) = (s.sent.clone(), s.waker.clone());
                s.landing = true;
                std::thread::spawn(move || {
                    let uris = known.or_else(|| r.and_then(|b| b.read(SILENCE)).map(|v| String::from_utf8_lossy(&v).into_owned()));
                    // As if it had left, if nobody can tell what all of it was. Without `land` the source hears that too.
                    tx.send(match uris { Some(uris) => Event::Dropped { uris, x, y, land }, None => { drop(land); Event::DragLeave } }).ok();
                    w.wake();
                });
            }
            _ => {}
        }
    }
    event_created_child!(Window, wl_data_device::WlDataDevice, [wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, Data::default())]);
}

impl Window {
    fn over(&self) -> Option<&Over> { self.seats.iter().filter_map(|s| s.2.drag.as_ref()).find(|o| o.serial != 0) }
    /// Whether the source of what's held over the window lets its files be moved.
    pub fn drag_moves(&self) -> bool { self.over().is_some_and(|o| data(&o.offer).allows(DndAction::Move)) }
    /// The files held over the window as a list of URIs, once that's known. It's only asked for if they may be moved and come from another window.
    pub fn drag_files(&self) -> Option<String> { self.over().and_then(|o| data(&o.offer).uris.get().cloned()) }
    /// Copies are always safe.
    pub(super) fn take_unsaid(&mut self) { if self.over().is_some_and(|o| o.take.is_none()) { self.take_drop(Some(Take::Copy), false); } }
    /// What's to become of the files held over the window if they're let go now, and whether the other way would do too. `Landing` says what it came to. None refuses them. A program that never says it gets copies.
    pub fn take_drop(&mut self, t: Option<Take>, either: bool) {
        for o in self.seats.iter_mut().filter_map(|s| s.2.drag.as_mut()).filter(|o| o.serial != 0 && o.take != Some((t, either))) {
            o.take = Some((t, either));
            o.offer.accept(o.serial, t.map(|_| FILES.into()));
            let (all, one) = wanted(t, either);
            if o.offer.version() >= 3 { o.offer.set_actions(all, one); }
        }
    }
}

pub(super) fn mimes(o: &wl_data_offer::WlDataOffer) -> Vec<String> { data(o).mimes.lock().unwrap().clone() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_asked_for() {
        let (c, m, both) = (DndAction::Copy, DndAction::Move, DndAction::Copy | DndAction::Move);
        assert_eq!((wanted(None, false), wanted(None, true)), ((DndAction::None, DndAction::None), (DndAction::None, DndAction::None)));
        assert_eq!((wanted(Some(Take::Copy), false), wanted(Some(Take::Move), false)), ((c, c), (m, m)));
        assert_eq!((wanted(Some(Take::Copy), true), wanted(Some(Take::Move), true)), ((both, c), (both, m)));
    }
}
