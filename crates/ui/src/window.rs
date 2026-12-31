//! One Wayland window: input, clipboard, dragging, and showing frames.
//!
//! Frames are drawn by the CPU until several follow each other closely. Then the graphics driver is
//! loaded in the background, and let go again once nothing has moved for a while.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use qingqi_core::apps::{Busy, Focus, own_token};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_data_device_manager::DndAction, *};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};
use wayland_protocols::ext::background_effect::v1::client::{ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1, ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1};
use wayland_protocols::wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1}, wp_cursor_shape_manager_v1::WpCursorShapeManagerV1};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1}, zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1};
use wayland_protocols::wp::text_input::zv3::client::{zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3::{self, ZwpTextInputV3}};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1::{self, XdgActivationTokenV1}, xdg_activation_v1::XdgActivationV1};
use wayland_protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1;
use wayland_protocols::xdg::foreign::zv2::client::{zxdg_exported_v2::{self, ZxdgExportedV2}, zxdg_exporter_v2::ZxdgExporterV2, zxdg_imported_v2::ZxdgImportedV2, zxdg_importer_v2::ZxdgImporterV2};
use wayland_protocols::xdg::shell::client::{xdg_positioner::XdgPositioner, xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::gpu::Gpu;
use crate::keys::{Key, Keymap, Mods};
use crate::paint::{Moved, Painter, Quad};

mod frame;
pub(crate) use frame::LID;
mod dnd;
use dnd::mimes;
pub use dnd::{Landing, Take};
mod popup;
pub use popup::{AROUND, Popup, Side};
pub use wp_cursor_shape_device_v1::Shape as Cursor;
pub type Formats = Vec<(String, Vec<u8>)>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button { Left, Right, Middle, Back, Forward }

#[derive(Debug)]
pub enum Event {
    /** `Window::waker` was called. */ Wake,
    /** What `Window::wake_after` asked for. */ Timer,
    Key(Key), /** The key held down is up again. */ Released, Mods(Mods), Focus(bool),
    Motion(f32, f32), Leave,
    /** `clicks` counts quick presses in one place. */ Down { button: Button, x: f32, y: f32, clicks: u32 },
    Up { button: Button, x: f32, y: f32 },
    /** In points. `end` means fingers left the touchpad. */ Scroll { dx: f32, dy: f32, wheel: bool, end: bool },
    Preedit(String), Commit(String), /** Bytes before and after the caret. */ Erase(usize, usize),
    /** Files held over the window. */ DragOver(f32, f32), DragLeave, /** `Window::drag_files` knows them now. */ DragFiles,
    /** `land` is to be told once they're where they belong. */ Dropped { uris: String, x: f32, y: f32, land: Landing },
    /** Our own drag is over. */ DragEnd, /** Whoever took it has finished with it. */ DragDone,
    /** The answer to `Window::read`. None if it couldn't be read to its end. */ Data(u64, Option<Vec<u8>>),
    /** The compositor closed this popup, and those on it. */ Dismissed(u64),
    Close,
}

pub trait Program {
    fn event(&mut self, e: Event, w: &mut Window);
    /// Whether `draw` puts the buttons of `Window::bar` into a toolbar of its own, if there are any. Otherwise they come above the window, with its title.
    fn bars(&self) -> bool { false }
    /// Whether `Window::grip` moves the window also where the title bar isn't ours. Compositors that say they draw it may well draw none, as tiling ones do, and then there'd be nothing to take the window by.
    fn moves(&self) -> bool { false }
    /// Whether to show the window by now. Asked again after whatever happens, until it's so: one that waits for a moment opens with the right content and in the right size. The compositor has said the scale by then.
    fn opens(&mut self, _: &mut Painter, _: &mut Window) -> bool { true }
    /// Describes the frame, in pixels. `scale` is pixels per point.
    fn draw(&mut self, p: &mut Painter, w: &mut Window, size: (f32, f32), scale: f32);
    /// What's to be open over the window, each on the one before it.
    fn popups(&mut self) -> Vec<Popup> { vec![] }
    /// Describes one of them. `place` is where it ended up from the window's corner, in points, maybe lower than asked for. It's drawn `AROUND` from the painter's.
    fn draw_popup(&mut self, _: u64, _: &mut Painter, _: &mut Window, _place: [f32; 4], _scale: f32) {}
    /// Paints what follows the pointer during a drag. Says how big that is, and where it starts from the pointer, in points.
    fn drag_image(&mut self, _: &mut Painter, _: f32) -> [f32; 4] { [0.0; 4] }
    /// Nothing has happened for a while, and the graphics driver is gone.
    fn idle(&mut self) {}
}

/// Wakes the window from any thread.
#[derive(Clone)]
pub struct Waker(Arc<OwnedFd>);
impl Waker {
    /// One that wakes nobody, for tests without a window.
    pub fn idle() -> Self { Waker(Arc::new(std::fs::File::options().write(true).open("/dev/null").expect("/dev/null").into())) }
    pub fn wake(&self) { let n = 1u64; unsafe { libc::write(self.0.as_raw_fd(), (&raw const n).cast(), 8); } }
}

#[derive(Default)]
struct Seat {
    pointer: Option<wl_pointer::WlPointer>, shape: Option<WpCursorShapeDeviceV1>, keyboard: Option<wl_keyboard::WlKeyboard>,
    device: Option<wl_data_device::WlDataDevice>, input: Option<ZwpTextInputV3>,
    keymap: Option<Keymap>, mods: Mods,
    at: (f32, f32), enter: u32, /** Serial of the last press, for a drag. */ press: u32, /** Serial of the last input, for the clipboard. */ serial: u32, /** Of the last button or key pressed, for a menu. */ pressed: u32, /** Which popup the pointer is on. */ on: Option<wl_surface::WlSurface>, /** Or what's around the window, and the pointer's shape there. */ rim: Option<(frame::Rim, Cursor)>,
    axis: (f32, f32), wheel: bool, stop: bool,
    /** The key held down, when it comes again, and whether it has. */ repeat: Option<(u32, Instant, bool)>, rate: (u32, u32),
    composing: bool, pre: String, commit: Option<String>, erase: (u32, u32),
    selection: Option<wl_data_offer::WlDataOffer>, drag: Option<dnd::Over>,
}

/// What was held with each key that waits to be handled, and whether it only came again. By then the seat may have moved on.
#[derive(Default)]
struct Keys { wait: VecDeque<(Mods, bool)>, now: (Mods, bool) }
impl Keys {
    fn came(&mut self, m: Mods, again: bool) { self.wait.push_back((m, again)); }
    fn next(&mut self) { self.now = self.wait.pop_front().unwrap_or_default(); }
}

/// `old` is the part that doesn't show the newest frame yet: x0, y0, x1, y1.
struct Buffer { wl: wl_buffer::WlBuffer, fd: OwnedFd, size: (u32, u32), busy: bool, old: [i32; 4] }

pub struct Window {
    conn: Connection, q: QueueHandle<Window>, globals: GlobalList,
    comp: wl_compositor::WlCompositor, shm: wl_shm::WlShm, surface: wl_surface::WlSurface, view: Option<WpViewport>, top: xdg_toplevel::XdgToplevel, shell: xdg_wm_base::XdgWmBase, xdg: xdg_surface::XdgSurface,
    frame: frame::Frame, popups: Vec<popup::Open>, /** Parts of the window with surfaces of their own, and how often the compositor closed them. */ parts: Vec<popup::Open>, refused: u8, /** Closed, but still seen for a moment. */ leaving: Vec<popup::Leaving>, /** Something about the popups changed. */ light: bool, /** For blur behind them, once that's wanted, and whether the compositor can do it now. */ effects: Option<(ExtBackgroundEffectManagerV1, wl_compositor::WlCompositor)>, blurs: bool,
    seats: Vec<(u32, wl_seat::WlSeat, Seat)>, active: usize,
    size: (i32, i32), /** The size it has for itself, if only the program changes that. */ fixed: Option<(i32, i32)>, /** All it has had so far. */ past: Vec<(i32, i32)>, /** The compositor has given it another one. */ held: bool, /** Nothing has been shown yet. */ early: bool, scale: u32, configured: bool, /** The compositor waits for a commit. */ acked: bool, dirty: bool, brief: bool, waiting: bool, closed: bool,
    buffers: Vec<Buffer>,
    gpu: Option<Gpu>, coming: Option<mpsc::Receiver<Result<Gpu, String>>>, no_gpu: bool, /** Tells which card the compositor draws with, for as long as ours might be used. */ asked: Option<ZwpLinuxDmabufFeedbackV1>, /** The answer so far, and the one that counts. */ cards: (Option<u64>, Option<u64>), /** It draws with another one now. */ moved: bool, /** Recent frames, to tell movement from a single change. */ streak: u32, last: Instant, idle: bool, /** What's on screen: its parts, the atlas they refer to and the size. */ shown: (Vec<Quad>, u32, (u32, u32)), /** The driver was in use, or this is the start, so there's much to give back. */ heavy: bool, began: Option<Instant>,
    events: Vec<Event>, keys: Keys, waker: Waker, timer: Option<Instant>, sent: mpsc::Sender<Event>, inbox: mpsc::Receiver<Event>, next: u64,
    click: (Instant, (f32, f32), Button, u32), cursor: Cursor,
    /// What we put on the clipboard, and what we're dragging.
    own: Option<(wl_data_source::WlDataSource, Arc<Formats>)>, dragging: Option<wl_data_source::WlDataSource>,
    ime: Option<[f32; 4]>, /** Files were let go, and it isn't known yet which. */ landing: bool,
    /// What other programs may call this window, and what keeps that true.
    name: Option<String>, exported: Option<ZxdgExportedV2>, activation: Option<XdgActivationV1>,
    /// The picture beside the pointer during a drag, and what it was drawn from.
    ghost: Option<(wl_surface::WlSurface, Option<WpViewport>, Vec<Quad>)>,
}

/// Frames this close together are movement. Folder changes and progress come slower, and don't need the GPU.
const FRESH: Duration = Duration::from_millis(50);
const REST: Duration = Duration::from_secs(2);
/// Without the driver there's little to give back, and dropping it only to make it again costs more.
const LONG_REST: Duration = Duration::from_secs(10);
const HIDDEN: Duration = Duration::from_millis(500);
/// So long the compositor may think about a token before a program starts without one.
const ANSWER: Duration = Duration::from_millis(100);
/// So long a closed window's program stays for what's still being started.
const STAY: Duration = Duration::from_secs(2);

macro_rules! quiet { ($($t:ty),* $(,)?) => { $(impl Dispatch<$t, ()> for Window { fn event(_: &mut Self, _: &$t, _: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {} })* } }
quiet!(ZwpLinuxDmabufV1, ExtBackgroundEffectSurfaceV1, wl_compositor::WlCompositor, wl_surface::WlSurface, wl_region::WlRegion, XdgPositioner, wl_shm::WlShm, wl_shm_pool::WlShmPool, WpViewporter, WpViewport, WpFractionalScaleManagerV1, wl_data_device_manager::WlDataDeviceManager, WpCursorShapeManagerV1, WpCursorShapeDeviceV1, ZwpTextInputManagerV3, ZxdgDecorationManagerV1, ZxdgImporterV2, ZxdgImportedV2, ZxdgExporterV2, XdgActivationV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Window {
    fn event(s: &mut Self, r: &wl_registry::WlRegistry, e: wl_registry::Event, _: &GlobalListContents, _: &Connection, q: &QueueHandle<Self>) {
        match e {
            wl_registry::Event::Global { name, interface, version } if interface == "wl_seat" => s.add_seat(r, name, version, q),
            wl_registry::Event::GlobalRemove { name } => { s.seats.retain(|x| x.0 != name); s.active = 0; s.check_blur(); }
            _ => {}
        }
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Window { fn event(_: &mut Self, b: &xdg_wm_base::XdgWmBase, e: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) { if let xdg_wm_base::Event::Ping { serial } = e { b.pong(serial); } } }
impl Dispatch<xdg_surface::XdgSurface, ()> for Window { fn event(s: &mut Self, x: &xdg_surface::XdgSurface, e: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) { if let xdg_surface::Event::Configure { serial } = e { x.ack_configure(serial); s.take_says(); s.take_size(); (s.configured, s.acked) = (true, true); s.dirty = true; } } }
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Window {
    fn event(s: &mut Self, _: &xdg_toplevel::XdgToplevel, e: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            xdg_toplevel::Event::Close => s.events.push(Event::Close),
            xdg_toplevel::Event::Configure { width, height, states } => { s.frame.next.states(&states); s.frame.given = Some(frame::Given { size: (width, height), states, above: None }); }
            xdg_toplevel::Event::WmCapabilities { capabilities } => { s.frame.can(&capabilities); s.dirty = true; }
            _ => {}
        }
    }
}
impl Dispatch<ZxdgExportedV2, ()> for Window { fn event(s: &mut Self, _: &ZxdgExportedV2, e: zxdg_exported_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) { if let zxdg_exported_v2::Event::Handle { handle } = e { s.name = Some(handle); } } }
/// Who wants the token: a program about to be started, or this window.
type Asked = Option<mpsc::Sender<String>>;
impl Dispatch<XdgActivationTokenV1, Asked> for Window {
    fn event(s: &mut Self, t: &XdgActivationTokenV1, e: xdg_activation_token_v1::Event, to: &Asked, _: &Connection, _: &QueueHandle<Self>) {
        let xdg_activation_token_v1::Event::Done { token } = e else { return };
        // Whoever asked may have gone on without it.
        match to { Some(to) => { to.send(token).ok(); } None => s.activate(Some(&token)) }
        t.destroy();
    }
}
impl Dispatch<wl_callback::WlCallback, ()> for Window { fn event(s: &mut Self, _: &wl_callback::WlCallback, _: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) { if s.is_hidden() { s.events.push(Event::Wake); } s.waiting = false; } }
impl Dispatch<wl_buffer::WlBuffer, ()> for Window { fn event(s: &mut Self, b: &wl_buffer::WlBuffer, _: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) { if s.frame.released(b) {} else if let Some(x) = s.buffers.iter_mut().find(|x| x.wl == *b) { x.busy = false; } else if let Some(x) = s.popup_buffers().find(|x| x.wl == *b) { x.busy = false; } } }
impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Window { fn event(s: &mut Self, _: &wp_fractional_scale_v1::WpFractionalScaleV1, e: wp_fractional_scale_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) { if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e { s.scale = scale; s.dirty = true; } } }

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for Window {
    fn event(s: &mut Self, f: &ZwpLinuxDmabufFeedbackV1, e: zwp_linux_dmabuf_feedback_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwp_linux_dmabuf_feedback_v1::Event as E;
        if s.asked.as_ref() != Some(f) { return; }
        match e {
            // One that can't be read is nobody's number, so there's no driver for it.
            E::MainDevice { device } => s.cards.0 = Some(device.try_into().map_or(0, u64::from_ne_bytes)),
            E::Done => {
                let old = std::mem::replace(&mut s.cards.1, s.cards.0);
                if s.gpu.is_none() && s.coming.is_none() { s.load_gpu(); }
                else if old != s.cards.1 { (s.moved, s.dirty) = (true, true); }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, u32> for Window {
    fn event(s: &mut Self, w: &wl_seat::WlSeat, e: wl_seat::Event, name: &u32, _: &Connection, q: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = e else { return };
        let shapes = s.globals.bind::<WpCursorShapeManagerV1, _, _>(q, 1..=1, ()).ok();
        let Some(i) = s.seat(*name) else { return };
        let t = &mut s.seats[i].2;
        // The last mouse was unplugged. Another one needs a new pointer.
        if !c.contains(wl_seat::Capability::Pointer) && let Some(p) = t.pointer.take() { if let Some(d) = t.shape.take() { d.destroy(); } if p.version() >= 3 { p.release(); } }
        if !c.contains(wl_seat::Capability::Keyboard) && let Some(k) = t.keyboard.take() && k.version() >= 3 { k.release(); }
        if c.contains(wl_seat::Capability::Pointer) && t.pointer.is_none() { let p = w.get_pointer(q, *name); t.shape = shapes.as_ref().map(|m| m.get_pointer(&p, q, ())); t.pointer = Some(p); }
        if c.contains(wl_seat::Capability::Keyboard) && t.keyboard.is_none() { t.keyboard = Some(w.get_keyboard(q, *name)); }
        if let Some(m) = shapes { m.destroy(); }
    }
}
impl Dispatch<wl_pointer::WlPointer, u32> for Window {
    fn event(s: &mut Self, _: &wl_pointer::WlPointer, e: wl_pointer::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        use wl_pointer::Event as E;
        let Some(i) = s.seat(*name) else { return };
        // Places on a popup count from the window's corner too.
        // There's no leave from a surface that's gone, so every enter says anew which one it is.
        if let E::Enter { surface, .. } = &e { let r = s.rim(surface); if r != Some(frame::Rim::Lid) { s.rim_left(); } s.seats[i].2.rim = r.map(|r| (r, Cursor::Default)); }
        if let Some((r, _)) = s.seats[i].2.rim { s.on_rim(i, r, e); return; }
        if let E::Enter { surface, .. } = &e { s.seats[i].2.on = (!(s.popups.is_empty() && s.parts.is_empty()) && *surface != s.surface).then(|| surface.clone()); }
        let from = s.seats[i].2.on.as_ref().map_or((0.0, 0.0), |o| s.origin(o));
        let (cursor, t) = (s.cursor, &mut s.seats[i].2);
        match e {
            E::Enter { serial, surface_x, surface_y, .. } => { let (surface_x, surface_y) = (from.0 as f64 + surface_x, from.1 as f64 + surface_y); (t.enter, t.at) = (serial, (surface_x as f32, surface_y as f32)); if let Some(d) = &t.shape { d.set_shape(serial, cursor); } s.events.push(Event::Motion(surface_x as f32, surface_y as f32)); }
            E::Leave { .. } => {
                // A drag takes the pointer away, and niri puts the arrow back then.
                if s.dragging.is_some() && let Some(d) = &t.shape { d.set_shape(t.enter, cursor); }
                s.events.push(Event::Leave);
            }
            E::Motion { surface_x, surface_y, .. } => {
                t.at = (from.0 + surface_x as f32, from.1 + surface_y as f32);
                // Only the newest place matters.
                if let Some(Event::Motion(x, y)) = s.events.last_mut() { (*x, *y) = t.at; } else { s.events.push(Event::Motion(t.at.0, t.at.1)); }
                let (x, y) = t.at;
                if s.active == i { s.pull(x, y); }
            }
            E::Button { serial, button, state, .. } => {
                let Some(button) = named(button) else { return };
                let (x, y) = t.at;
                if state == WEnum::Value(wl_pointer::ButtonState::Pressed) {
                    let clicks = s.pressed(i, serial, button);
                    s.events.push(Event::Down { button, x, y, clicks });
                } else { t.serial = serial; s.let_go(button); s.events.push(Event::Up { button, x, y }); }
            }
            E::Axis { axis, value, .. } => if axis == WEnum::Value(wl_pointer::Axis::VerticalScroll) { t.axis.1 += value as f32 } else { t.axis.0 += value as f32 },
            E::AxisSource { axis_source } => t.wheel = axis_source == WEnum::Value(wl_pointer::AxisSource::Wheel),
            E::AxisStop { .. } => t.stop = true,
            E::Frame => {
                let ((dx, dy), end) = (std::mem::take(&mut t.axis), std::mem::take(&mut t.stop));
                if dx != 0.0 || dy != 0.0 || end { s.events.push(Event::Scroll { dx, dy, wheel: t.wheel, end }); }
            }
            _ => {}
        }
    }
}
/// By the kernel's number.
fn named(button: u32) -> Option<Button> { Some(match button { 0x110 => Button::Left, 0x111 => Button::Right, 0x112 => Button::Middle, 0x113 | 0x116 => Button::Back, 0x114 | 0x115 => Button::Forward, _ => return None }) }
impl Window {
    /// The size the compositor has given counts now, as who draws the title bar does.
    fn take_size(&mut self) {
        let Some((states, (width, height))) = self.frame.take_given() else { return };
        self.held = is_ruled(&states, (width, height), &self.past);
        // One with a size of its own keeps it otherwise.
        if let Some(own) = self.fixed && !self.held { self.size = own; } else if width > 0 && height > 0 { self.size = (width, height); }
    }
    /// Notes a press of this seat where its pointer is. How many quick ones there have been there.
    fn pressed(&mut self, i: usize, serial: u32, button: Button) -> u32 {
        let t = &mut self.seats[i].2;
        (t.serial, t.press, t.pressed) = (serial, serial, serial);
        self.active = i;
        let ((x, y), (when, at, b, n)) = (t.at, self.click);
        let clicks = if b == button && when.elapsed() < Duration::from_millis(400) && (at.0 - x).abs() < 5.0 && (at.1 - y).abs() < 5.0 { n + 1 } else { 1 };
        self.click = (Instant::now(), (x, y), button, clicks);
        if clicks == 1 { self.frame.gripped = (0, 0); }
        self.frame.lent = frame::Lent::No;
        clicks
    }
    /// What the pointer does on what's around the window. The program only hears of presses, and only while they close a menu.
    fn on_rim(&mut self, i: usize, r: frame::Rim, e: wl_pointer::Event) {
        use wl_pointer::Event as E;
        let from = self.rim_from(r);
        let to = |x: f64, y: f64| (from.0 + x as f32, from.1 + y as f32);
        let t = &mut self.seats[i].2;
        match e {
            E::Enter { serial, surface_x, surface_y, .. } => { (t.enter, t.at) = (serial, to(surface_x, surface_y)); if let Some(d) = &t.shape { d.set_shape(serial, Cursor::Default); } let (x, y) = t.at; self.rim_moved(i, r, x, y); }
            E::Motion { surface_x, surface_y, .. } => { t.at = to(surface_x, surface_y); let (x, y) = t.at; self.rim_moved(i, r, x, y); if self.active == i { self.pull(x, y); } }
            E::Leave { .. } => { t.rim = None; self.rim_left(); }
            E::Button { serial, button, state, .. } => {
                let (Some(button), (x, y)) = (named(button), t.at) else { return };
                let down = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
                if !down { t.serial = serial; self.let_go(button); if !self.popups.is_empty() { self.events.push(Event::Up { button, x, y }); } return; }
                let clicks = self.pressed(i, serial, button);
                if self.popups.is_empty() { self.rim_pressed(r, button, x, y, clicks); } else { self.events.push(Event::Down { button, x, y, clicks }); }
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, u32> for Window {
    fn event(s: &mut Self, _: &wl_keyboard::WlKeyboard, e: wl_keyboard::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        use wl_keyboard::Event as E;
        let Some(i) = s.seat(*name) else { return };
        let t = &mut s.seats[i].2;
        match e {
            // Everyone given this file shares its position, so read from a fixed place.
            E::Keymap { fd, size, .. } => { let mut b = vec![0; size as usize]; if std::os::unix::fs::FileExt::read_exact_at(&std::fs::File::from(fd), &mut b, 0).is_ok() { t.keymap = Keymap::new(&String::from_utf8_lossy(&b)); if t.keymap.is_none() { t.repeat = None; } } }
            E::Enter { serial, .. } => { t.serial = serial; s.active = i; s.events.push(Event::Focus(true)); }
            E::Leave { .. } => { t.repeat = None; if t.mods != Mods::default() { t.mods = Mods::default(); s.events.push(Event::Mods(t.mods)); } s.events.push(Event::Focus(false)); }
            E::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. } => if let Some(k) = &mut t.keymap { let m = k.update(mods_depressed, mods_latched, mods_locked, group); if m != t.mods { t.mods = m; s.events.push(Event::Mods(m)); } },
            E::RepeatInfo { rate, delay } => { t.rate = (rate.clamp(0, 1000) as u32, delay.max(0) as u32); if rate <= 0 { t.repeat = None; } }
            E::Key { serial, key, state, .. } => {
                t.serial = serial;
                s.active = i;
                if state == WEnum::Value(wl_keyboard::KeyState::Released) { if t.repeat.take_if(|r| r.0 == key).is_some() { s.events.push(Event::Released); } return; }
                t.pressed = serial;
                let m = t.mods;
                let Some(k) = &mut t.keymap else { return };
                if t.rate.0 > 0 && k.repeats(key) { t.repeat = Some((key, Instant::now() + Duration::from_millis(t.rate.1.into()), false)); }
                if let Some(k) = k.key(key, m) { s.keys.came(m, false); s.events.push(Event::Key(k)); }
            }
            _ => {}
        }
    }
}
impl Dispatch<ZwpTextInputV3, u32> for Window {
    fn event(s: &mut Self, w: &ZwpTextInputV3, e: zwp_text_input_v3::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        use zwp_text_input_v3::Event as E;
        let Some(i) = s.seat(*name) else { return };
        let ime = s.ime;
        let t = &mut s.seats[i].2;
        match e {
            E::Enter { .. } => { t.composing = true; if let Some(r) = ime { enable(w, r, true); } }
            E::Leave { .. } => { t.composing = false; w.disable(); w.commit(); s.events.push(Event::Preedit(String::new())); }
            E::PreeditString { text, .. } => t.pre = text.unwrap_or_default(),
            E::CommitString { text } => t.commit = text,
            E::DeleteSurroundingText { before_length, after_length } => t.erase = (before_length, after_length),
            E::Done { .. } => {
                let (pre, commit, erase) = (std::mem::take(&mut t.pre), t.commit.take(), std::mem::take(&mut t.erase));
                s.events.push(Event::Preedit(String::new()));
                if erase != (0, 0) { s.events.push(Event::Erase(erase.0 as usize, erase.1 as usize)); }
                if let Some(c) = commit.filter(|c| !c.is_empty()) { s.events.push(Event::Commit(c)); }
                if !pre.is_empty() { s.events.push(Event::Preedit(pre)); }
            }
            _ => {}
        }
    }
}
fn enable(w: &ZwpTextInputV3, r: [f32; 4], on: bool) { if on { w.enable(); } w.set_cursor_rectangle(r[0] as i32, r[1] as i32, r[2].max(1.0) as i32, r[3].max(1.0) as i32); w.commit(); }

impl Dispatch<wl_data_source::WlDataSource, Arc<Formats>> for Window {
    fn event(s: &mut Self, w: &wl_data_source::WlDataSource, e: wl_data_source::Event, f: &Arc<Formats>, _: &Connection, _: &QueueHandle<Self>) {
        use wl_data_source::Event as E;
        match e {
            // Whoever asks may read slowly, or be ourselves.
            E::Send { mime_type, fd } => { let f = f.clone(); std::thread::spawn(move || if let Some((_, d)) = f.iter().find(|x| x.0 == mime_type) { std::fs::File::from(fd).write_all(d).ok(); }); }
            // The only thing that tells what would happen, over another program's window too.
            E::Action { dnd_action } if s.dragging.as_ref() == Some(w) => {
                let c = if dnd_action == WEnum::Value(DndAction::Copy) { Cursor::Copy } else { Cursor::Grabbing };
                if s.cursor != c { s.cursor = c; if let Some(t) = s.seats.get(s.active) && let Some(d) = &t.2.shape { d.set_shape(t.2.enter, c); } }
            }
            // Let go. What becomes of it can take the other side a while.
            E::DndDropPerformed => s.end_drag(w),
            // If they were moved, the other side did it. Nothing is ever removed here.
            E::Cancelled | E::DndFinished => {
                w.destroy();
                s.end_drag(w);
                if matches!(e, E::DndFinished) { s.events.push(Event::DragDone); }
                if s.own.as_ref().is_some_and(|o| o.0 == *w) { s.own = None; }
            }
            _ => {}
        }
    }
}

/// How long the other side may say nothing.
const SILENCE: Duration = Duration::from_secs(5);
struct Pipe(OwnedFd);
impl Pipe {
    /// Everything the other side writes. None if it stopped before the end: a part of a list of files says something else than all of it.
    fn read(self, silence: Duration) -> Option<Vec<u8>> {
        let (mut out, mut f, mut b) = (vec![], std::fs::File::from(self.0), [0; 65536]);
        loop {
            let mut p = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            match unsafe { libc::poll(&mut p, 1, silence.as_millis() as i32) } {
                0 => return None,
                n if n < 0 => if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted { continue } else { return None },
                _ => {}
            }
            match f.read(&mut b) { Ok(0) => return Some(out), Ok(n) => out.extend_from_slice(&b[..n]), Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {} Err(_) => return None }
        }
    }
}
fn receive(c: &Connection, ask: impl FnOnce(std::os::fd::BorrowedFd)) -> Option<Pipe> {
    let mut p = [0; 2];
    // SAFETY: both ends are new and owned from here on.
    let (r, w) = unsafe { if libc::pipe2(p.as_mut_ptr(), libc::O_CLOEXEC) != 0 { return None; } (OwnedFd::from_raw_fd(p[0]), OwnedFd::from_raw_fd(p[1])) };
    ask(w.as_fd());
    c.flush().ok()?;
    Some(Pipe(r))
}

impl Window {
    fn seat(&self, name: u32) -> Option<usize> { self.seats.iter().position(|s| s.0 == name) }
    fn add_seat(&mut self, r: &wl_registry::WlRegistry, name: u32, version: u32, q: &QueueHandle<Self>) {
        let w: wl_seat::WlSeat = r.bind(name, version.min(5), q, name);
        let device = self.globals.bind::<wl_data_device_manager::WlDataDeviceManager, _, _>(q, 1..=3, ()).ok().map(|m| m.get_data_device(&w, q, name));
        let input = self.globals.bind::<ZwpTextInputManagerV3, _, _>(q, 1..=1, ()).ok().map(|m| m.get_text_input(&w, q, name));
        self.seats.push((name, w, Seat { device, input, rate: (25, 600), ..Default::default() }));
    }

    /// Nobody has seen the last frame for a while: another workspace, or covered.
    pub fn is_hidden(&self) -> bool { self.waiting && self.began.is_some_and(|t| t.elapsed() > HIDDEN) }
    /// Asks to hear when the window is seen next, without drawing anything. `is_hidden` then tells the truth even if nothing has
    /// changed for long, and there's an `Event::Wake` once it's seen again after that.
    pub fn look(&mut self) { if self.configured && !self.waiting && self.began.is_some() { self.surface.frame(&self.q, ()); self.surface.commit(); (self.waiting, self.began) = (true, Some(Instant::now())); } }
    pub fn redraw(&mut self) { self.dirty = true; self.redraw_popups(); }
    /// For an animation too short and small to start the GPU for.
    pub fn redraw_briefly(&mut self) { (self.dirty, self.brief) = (true, true); }
    /// The same, but not before that time: a screen may show far more frames than a small movement takes.
    pub fn redraw_briefly_in(&mut self, d: Duration) { self.brief = true; self.wake_after(d); }
    pub fn close(&mut self) { self.closed = true; }
    pub fn is_closed(&self) -> bool { self.closed }
    pub fn waker(&self) -> Waker { self.waker.clone() }
    pub fn mods(&self) -> Mods { self.seats.get(self.active).map(|s| s.2.mods).unwrap_or_default() }
    /// Whether the last key only comes again because it's held down.
    pub fn is_repeat(&self) -> bool { self.seats.get(self.active).is_some_and(|s| s.2.repeat.is_some_and(|r| r.2)) }
    /// What was held when the key of the last `Event::Key` was pressed. `mods` is what's held by now.
    pub fn key_mods(&self) -> Mods { self.keys.now.0 }
    /// Whether that key had only come again because it was held down.
    pub fn key_repeats(&self) -> bool { self.keys.now.1 }
    /// Whether a key that would come again is down.
    pub fn is_held(&self) -> bool { self.seats.iter().any(|s| s.2.repeat.is_some()) }
    /// Another size for a window that started with its smallest one, which nobody else can change.
    pub fn resize(&mut self, w: i32, h: i32) {
        if self.fixed.is_none_or(|o| o == (w, h)) { return; }
        self.fixed = Some((w, h));
        if !self.past.contains(&(w, h)) { self.past.push((w, h)); }
        self.limit();
        // The compositor has decided on another one for now.
        if !self.held { self.size = (w, h); }
        self.redraw();
    }
    /// Whether there has been nothing to see of it yet.
    pub fn is_early(&self) -> bool { self.early }
    /// Pixels per point.
    /// In points.
    pub fn size(&self) -> (f32, f32) { (self.size.0 as f32, self.size.1 as f32) }
    pub fn scale(&self) -> f32 { self.scale as f32 / 120.0 }
    /// The name by which another program can put its windows on this one, as in what `run` takes as `parent`. Asked for by the first call, and there a moment later.
    pub fn name(&mut self) -> Option<&str> {
        if self.exported.is_none() { self.exported = self.globals.bind::<ZxdgExporterV2, _, _>(&self.q, 1..=1, ()).ok().map(|x| x.export_toplevel(&self.surface, &self.q, ())); }
        self.name.as_deref()
    }
    /// Asks for the window to be brought to the front, with the token of whoever wants it there. Without one the compositor is asked for its own, and may only draw attention to the window.
    pub fn activate(&mut self, token: Option<&str>) {
        let Some(a) = &self.activation else { return };
        if let Some(t) = token { a.activate(t.into(), &self.surface); } else {
            let t = a.get_activation_token(&self.q, None);
            if let Some((_, seat, s)) = self.seats.get(self.active).filter(|s| s.2.pressed != 0) { t.set_serial(s.pressed, seat); }
            t.set_surface(&self.surface);
            t.commit();
        }
    }
    /// Lets what the user's last press or key starts come to the front. Take it while that's handled, and use it from another thread: the answer comes through this one.
    pub fn focus(&self) -> Focus {
        let Some(a) = self.activation.clone() else { return Focus::default() };
        let by = self.seats.get(self.active).filter(|s| s.2.pressed != 0).map(|s| (s.1.clone(), s.2.pressed));
        let (conn, q, surface) = (self.conn.clone(), self.q.clone(), self.surface.clone());
        Focus::new(move |id| {
            let (to, answer) = mpsc::channel();
            let t = a.get_activation_token(&q, Some(to));
            if !id.is_empty() { t.set_app_id(id.into()); }
            if let Some((seat, serial)) = &by { t.set_serial(*serial, seat); }
            t.set_surface(&surface);
            t.commit();
            conn.flush().ok()?;
            let r = answer.recv_timeout(ANSWER).ok();
            if r.is_none() { t.destroy(); conn.flush().ok(); }
            r
        })
    }
    /// What the window is called. The compositor only hears of another one.
    pub fn set_title(&mut self, t: &str) {
        let t = titled(t);
        if self.frame.title == t { return; }
        self.top.set_title(t.clone());
        self.frame.title = t;
        self.dirty |= self.frame.above() > 0;
    }
    /// Sends `Event::Timer`, sooner if something already asked for that.
    pub fn wake_after(&mut self, d: Duration) { let t = Instant::now() + d; self.timer = Some(self.timer.map_or(t, |o| o.min(t))); }
    pub fn set_cursor(&mut self, c: Cursor) {
        if self.cursor == c || self.dragging.is_some() { return; }
        self.cursor = c;
        for s in &self.seats { if let Some(d) = &s.2.shape && s.2.enter != 0 { d.set_shape(s.2.enter, c); } }
    }
    /// Turns the input method on for a caret at this place, or off.
    pub fn set_ime(&mut self, r: Option<[f32; 4]>) {
        let r = r.map(|r| r.map(f32::round));
        if r == self.ime { return; }
        let on = self.ime.is_none();
        self.ime = r;
        for s in &self.seats { if s.2.composing && let Some(t) = &s.2.input { match r { Some(r) => enable(t, r, on), None => { t.disable(); t.commit(); } } } }
    }

    fn source(&mut self, f: Formats) -> Option<(wl_data_source::WlDataSource, Arc<Formats>)> {
        let m = self.globals.bind::<wl_data_device_manager::WlDataDeviceManager, _, _>(&self.q, 1..=3, ()).ok()?;
        let f = Arc::new(f);
        let s = m.create_data_source(&self.q, f.clone());
        for (k, _) in f.iter() { s.offer(k.clone()); }
        Some((s, f))
    }
    pub fn copy(&mut self, f: Formats) {
        let Some(s) = self.source(f) else { return };
        let Some((_, _, t)) = self.seats.get(self.active) else { return };
        if let Some(d) = &t.device { d.set_selection(Some(&s.0), t.serial); }
        self.own = Some(s);
    }
    pub fn copy_text(&mut self, t: &str) { self.copy(["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"].map(|m| (m.into(), t.as_bytes().to_vec())).into()); }
    /// What kinds of data the clipboard has.
    pub fn formats(&self) -> Vec<String> {
        if let Some((_, f)) = &self.own { return f.iter().map(|f| f.0.clone()).collect(); }
        self.seats.get(self.active).and_then(|s| s.2.selection.as_ref()).map(mimes).unwrap_or_default()
    }
    /// Reads the clipboard. The answer comes as `Event::Data` with the number returned.
    pub fn read(&mut self, mime: &str) -> u64 {
        self.next += 1;
        let id = self.next;
        if let Some((_, f)) = &self.own { let d = f.iter().find(|f| f.0 == mime).map(|f| f.1.clone()); self.events.push(Event::Data(id, d)); return id; }
        let r = self.seats.get(self.active).and_then(|s| s.2.selection.as_ref()).filter(|o| mimes(o).iter().any(|m| m == mime)).and_then(|o| receive(&self.conn, |fd| o.receive(mime.into(), fd)));
        let Some(r) = r else { self.events.push(Event::Data(id, None)); return id };
        let (tx, w) = (self.sent.clone(), self.waker.clone());
        std::thread::spawn(move || { tx.send(Event::Data(id, r.read(SILENCE))).ok(); w.wake(); });
        id
    }
    /// Starts dragging out. Only works while a button is held.
    pub fn drag(&mut self, f: Formats) {
        let Some((s, _)) = self.source(f) else { return };
        let Some((_, _, t)) = self.seats.get(self.active) else { return };
        if s.version() >= 3 { s.set_actions(DndAction::Copy | DndAction::Move); }
        let Some(d) = &t.device else { return };
        let icon = self.comp.create_surface(&self.q, ());
        let view = self.globals.bind::<WpViewporter, _, _>(&self.q, 1..=1, ()).ok().map(|v| v.get_viewport(&icon, &self.q, ()));
        // Before the drag takes the pointer away.
        if let Some(c) = &t.shape { c.set_shape(t.enter, Cursor::Grabbing); }
        d.start_drag(Some(&s), &self.surface, Some(&icon), t.press);
        self.drop_ghost();
        self.ghost = Some((icon, view, vec![]));
        self.dragging = Some(s);
        self.cursor = Cursor::Grabbing;
        self.dirty = true;
    }
    fn end_drag(&mut self, s: &wl_data_source::WlDataSource) {
        if self.dragging.as_ref() != Some(s) { return; }
        self.dragging = None;
        self.drop_ghost();
        self.set_cursor(Cursor::Default);
        self.events.push(Event::DragEnd);
    }
    fn drop_ghost(&mut self) { if let Some((s, v, _)) = self.ghost.take() { if let Some(v) = v { v.destroy(); } s.destroy(); } }
    fn draw_ghost(&mut self, app: &mut impl Program, p: &mut Painter) {
        let k = self.scale as f32 / 120.0;
        let Some((surface, view, old)) = &mut self.ghost else { return };
        let (frame, apart) = (std::mem::take(&mut p.quads), std::mem::take(&mut p.apart));
        let mut r = [0.0; 4];
        for _ in 0..8 {
            p.begin(4096.0, 4096.0);
            r = app.drag_image(p, k);
            if !p.ran_out() { break; }
        }
        let (w, h) = ((r[0] * k).ceil() as u32, (r[1] * k).ceil() as u32);
        if *old != p.quads && w > 0 && h > 0 && let Some((wl, fd)) = shm(&self.shm, &self.q, (w, h)) {
            paint(&fd, (w, h), p, [0, 0, w as i32, h as i32], None);
            // The place adds up over commits, so only the first one gives it.
            let (x, y) = if old.is_empty() { (r[2].round() as i32, r[3].round() as i32) } else { (0, 0) };
            if surface.version() >= 5 { surface.attach(Some(&wl), 0, 0); surface.offset(x, y); } else { surface.attach(Some(&wl), x, y); }
            surface.damage_buffer(0, 0, w as i32, h as i32);
            if let Some(v) = view { v.set_destination(((w as f32 / k).round() as i32).max(1), ((h as f32 / k).round() as i32).max(1)); }
            surface.commit();
            // The compositor keeps the pixels for as long as it shows them.
            wl.destroy();
            *old = std::mem::take(&mut p.quads);
        }
        (p.quads, p.apart) = (frame, apart);
    }
    /// How many quick presses the last one made.
    pub fn clicks(&self) -> u32 { self.click.3 }
    pub fn is_dragging(&self) -> bool { self.dragging.is_some() }

    fn pixels(&self) -> (u32, u32) { let p = |v: i32| ((v as f32 * self.scale as f32 / 120.0).round() as u32).max(1); (p(self.size.0), p(self.size.1)) }

    /// Has the program make its frame, and takes out of it what's to have a surface of its own.
    fn compose(&mut self, app: &mut impl Program, p: &mut Painter) -> (u32, u32) {
        let (mut size, k) = (self.pixels(), self.scale as f32 / 120.0);
        p.lifts = self.lifts();
        for _ in 0..8 {
            p.begin(size.0 as f32, size.1 as f32);
            app.draw(p, self, (size.0 as f32, size.1 as f32), k);
            // A full atlas is emptied and filled again with only what's needed now. And it may have found out that it needs another size.
            let old = std::mem::replace(&mut size, self.pixels());
            if !p.ran_out() && old == size { break; }
        }
        p.lifts = false;
        let parts = p.take_lifted();
        if !parts.is_empty() || !self.parts.is_empty() { self.sync_parts(parts, p.epoch); }
        self.round(p, size);
        size
    }
    fn draw(&mut self, app: &mut impl Program, p: &mut Painter) {
        let now = Instant::now();
        self.dirty = false;
        let size = self.compose(app, p);
        // What it can't read has to go from the screen at once.
        if self.moved && self.gpu.take().is_some() { (self.moved, self.streak, self.shown) = (false, 0, Default::default()); self.forget_card(); }
        self.acked |= self.dress(p);
        // Much of what might have changed something didn't. An animation still needs its next frame.
        if !self.dirty && self.coming.is_none() && self.shown.1 == p.epoch && self.shown.2 == size && self.shown.0 == p.quads { if std::mem::take(&mut self.acked) { self.surface.commit(); } return; }
        self.acked = false;
        let brief = std::mem::take(&mut self.brief);
        self.streak = if now - self.last >= FRESH { 0 } else if brief { self.streak } else { self.streak + 1 };
        (self.last, self.idle, self.began) = (now, false, Some(now));
        let new = changed(&self.shown, p, size);
        self.shown.0.clone_from(&p.quads);
        (self.shown.1, self.shown.2) = (p.epoch, size);
        for b in &mut self.buffers { b.old = owed(b.old, new, b.size, size); }
        if let Some(r) = &self.coming && let Ok(g) = r.try_recv() {
            self.coming = None;
            // The compositor may have changed over to another card meanwhile.
            match g { _ if std::mem::take(&mut self.moved) => self.forget_card(), Ok(g) => self.gpu = Some(g), Err(e) => { eprintln!("{}: {}", qingqi_core::name(), qingqi_core::trf!("not using the GPU: {e}", "不用显卡：{e}")); self.no_gpu = true; self.forget_card(); } }
        }
        if let Some(v) = &self.view { v.set_destination(self.size.0, self.size.1); }
        if self.gpu.is_some() {
            self.surface.frame(&self.q, ());
            (self.waiting, self.heavy) = (true, true);
            let g = self.gpu.as_mut().unwrap();
            let r = if g.size != size { g.resize(size) } else { Ok(()) }.and_then(|()| g.draw(p)).and_then(|ok| if ok { Ok(true) } else { g.resize(size)?; g.draw(p) });
            match r {
                Ok(true) => { self.buffers.clear(); return; }
                r => { eprintln!("{}: {}", qingqi_core::name(), qingqi_core::trf!("the GPU failed, using the CPU: {r:?}", "显卡出错，改用 CPU：{r:?}")); self.gpu = None; self.no_gpu = true; self.forget_card(); }
            }
        } else if self.streak >= 4 && self.coming.is_none() && self.asked.is_none() && !self.no_gpu {
            self.ask_card();
        }
        self.draw_cpu(p, size, new);
    }

    /// Asks which card the compositor draws with. It can't read what every other one has drawn, and shows black then.
    fn ask_card(&mut self) {
        // One that takes no buffers from any card has no name for this either.
        let Ok(m) = self.globals.bind::<ZwpLinuxDmabufV1, _, _>(&self.q, 1..=4, ()) else { self.no_gpu = true; return };
        self.cards = (None, None);
        // For this very window: that's the answer which follows it to another screen.
        if m.version() >= 4 { self.asked = Some(m.get_surface_feedback(&self.surface, &self.q, ())); } else { self.load_gpu(); }
        m.destroy();
    }
    fn forget_card(&mut self) { if let Some(f) = self.asked.take() { f.destroy(); } }
    fn load_gpu(&mut self) {
        let (d, s, card, w, (tx, rx)) = (self.conn.backend().display_ptr() as usize, self.surface.id().as_ptr() as usize, self.cards.1, self.waker.clone(), mpsc::channel());
        let cuts = self.corners().is_some();
        self.moved = false;
        // SAFETY: the connection and surface live until the program ends, and `run` waits for this thread.
        std::thread::spawn(move || { tx.send(unsafe { Gpu::new(d as _, s as _, card, cuts) }).ok(); w.wake(); });
        self.coming = Some(rx);
    }

    fn draw_cpu(&mut self, p: &Painter, size: (u32, u32), new: [i32; 4]) {
        let all = [0, 0, size.0 as i32, size.1 as i32];
        self.buffers.retain(|b| b.busy || b.size == size);
        let i = self.buffers.iter().position(|b| !b.busy).or_else(|| {
            let (wl, fd) = shm(&self.shm, &self.q, size)?;
            self.buffers.push(Buffer { wl, fd, size, busy: false, old: all });
            Some(self.buffers.len() - 1)
        });
        let Some(i) = i else { return };
        let b = &mut self.buffers[i];
        if !paint(&b.fd, size, p, b.old, None) { return; }
        (b.busy, b.old) = (true, [0; 4]);
        self.surface.attach(Some(&b.wl), 0, 0);
        self.surface.damage_buffer(new[0], new[1], new[2] - new[0], new[3] - new[1]);
        if !self.waiting { self.surface.frame(&self.q, ()); self.waiting = true; }
        self.surface.commit();
    }

    /// Lets the driver go, leaving the same picture on screen.
    fn rest(&mut self, app: &mut impl Program, p: &mut Painter) {
        (self.idle, self.heavy) = (true, false);
        self.forget_card();
        if self.gpu.take().is_some() { self.streak = 0; let s = self.pixels(); self.draw_cpu(p, s, [0, 0, s.0 as i32, s.1 as i32]); }
        // Each is a whole window of pixels, and only the one on screen is needed.
        self.buffers.retain(|b| b.busy);
        self.conn.flush().ok();
        self.keep_parts(p);
        p.shrink();
        app.idle();
        // SAFETY: only returns unused memory.
        unsafe { libc::malloc_trim(0); }
    }
}
/// Pixels shared with the compositor.
fn shm(shm: &wl_shm::WlShm, q: &QueueHandle<Window>, size: (u32, u32)) -> Option<(wl_buffer::WlBuffer, OwnedFd)> {
    let len = size.0 as usize * size.1 as usize * 4;
    // SAFETY: a new file of our own, sized before anything maps it.
    let fd = unsafe { let f = libc::memfd_create(c"window".as_ptr(), libc::MFD_CLOEXEC); if f < 0 { return None; } let f = OwnedFd::from_raw_fd(f); if libc::ftruncate(f.as_raw_fd(), len as i64) != 0 { return None; } f };
    let pool = shm.create_pool(fd.as_fd(), len as i32, q, ());
    let wl = pool.create_buffer(0, size.0 as i32, size.1 as i32, size.0 as i32 * 4, wl_shm::Format::Argb8888, q, ());
    pool.destroy();
    Some((wl, fd))
}

/// Draws one part of the frame into such pixels, which nobody may be reading.
fn paint(fd: &OwnedFd, size: (u32, u32), p: &Painter, part: [i32; 4], by: Option<&Moved>) -> bool {
    let len = size.0 as usize * size.1 as usize * 4;
    // Never past the end of a row, whatever is asked for.
    let part = [part[0].max(0), part[1].max(0), part[2].min(size.0 as i32), part[3].min(size.1 as i32)];
    if part[0] >= part[2] || part[1] >= part[3] { return true; }
    // SAFETY: the file is `len` bytes.
    unsafe {
        let at = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0);
        if at == libc::MAP_FAILED { return false; }
        let px = std::slice::from_raw_parts_mut(at.cast::<u32>(), len / 4);
        let [x0, y0, x1, y1] = part;
        for y in y0..y1 { px[y as usize * size.0 as usize..][x0 as usize..x1 as usize].fill(0); }
        match by { Some(m) => p.draw_moved(px, size.0 as usize, part, m), None => p.draw(px, size.0 as usize, part) }
        libc::munmap(at, len);
    }
    true
}

/// What a buffer lacks after a frame that changed `new` in a window of `now`. One of another size, which the compositor
/// still had when the window's changed, lacks all of it: the frames since then were laid out differently.
fn owed(old: [i32; 4], new: [i32; 4], own: (u32, u32), now: (u32, u32)) -> [i32; 4] { if own == now { union(old, new) } else { [0, 0, own.0 as i32, own.1 as i32] } }

/// The smallest area with both in it.
fn union(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    if a[0] >= a[2] || a[1] >= a[3] { return b; }
    if b[0] >= b[2] || b[1] >= b[3] { return a; }
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// The area where a frame differs from the one on screen.
fn changed(old: &(Vec<Quad>, u32, (u32, u32)), p: &Painter, size: (u32, u32)) -> [i32; 4] {
    let all = [0, 0, size.0 as i32, size.1 as i32];
    if old.1 != p.epoch || old.2 != size { return all; }
    let (a, b) = (&old.0[..], &p.quads[..]);
    let first = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[first..], &b[first..]);
    let last = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    a[..a.len() - last].iter().chain(&b[..b.len() - last]).fold([0; 4], |u, q| {
        let (r, c) = (q.rect, q.clip);
        let v = [r[0].max(c[0]).floor() as i32, r[1].max(c[1]).floor() as i32, (r[0] + r[2]).min(c[2]).ceil() as i32, (r[1] + r[3]).min(c[3]).ceil() as i32];
        union(u, [v[0].max(0), v[1].max(0), v[2].min(all[2]), v[3].min(all[3])])
    })
}

/// Whether the compositor decides on the size of a window that has one of its own. It does for a maximized (1) or full one (2). Tiled (5 to 8) may only mean that it's to draw no edges of its own, which some say to every window, so what counts then is whether it gives a size the window never had.
fn is_ruled(states: &[u8], size: (i32, i32), past: &[(i32, i32)]) -> bool {
    let is = |a: u32, b: u32| states.chunks_exact(4).any(|s| (a..=b).contains(&u32::from_ne_bytes([s[0], s[1], s[2], s[3]])));
    is(1, 2) || is(5, 8) && size.0 > 0 && size.1 > 0 && !past.contains(&size)
}

/// A title as it can be sent: on one line, without what turns the direction of text around, and far shorter than the 4 KiB a message can have.
fn titled(t: &str) -> String {
    const MOST: usize = 1024;
    let one = |c: char| if c.is_whitespace() { ' ' } else { c };
    let mut s: String = t.chars().map(one).filter(|c| !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')).collect();
    if s.len() > MOST { s.truncate(s.floor_char_boundary(MOST - '…'.len_utf8())); s.push('…'); }
    s
}

impl Drop for Buffer { fn drop(&mut self) { self.wl.destroy(); } }

/// Opens the window and runs until it's closed. `parent` is another program's window it belongs to, as
/// that program exported it. If `size` is also the smallest, only `Window::resize` changes it.
pub fn run<A: Program>(id: &str, title: &str, parent: Option<&str>, size: (i32, i32), min: (i32, i32), family: &str, make: impl FnOnce(&mut Window) -> A) -> Result<(), String> {
    let e = |x: &dyn std::fmt::Display| x.to_string();
    let token = own_token();
    let fonts = std::thread::spawn(crate::font::prepare);
    crate::design::load();
    let conn = Connection::connect_to_env().map_err(|x| e(&x))?;
    let (globals, mut queue) = registry_queue_init::<Window>(&conn).map_err(|x| e(&x))?;
    let q = queue.handle();
    let title = &titled(title);
    let comp: wl_compositor::WlCompositor = globals.bind(&q, 4..=6, ()).map_err(|x| e(&x))?;
    let shm: wl_shm::WlShm = globals.bind(&q, 1..=1, ()).map_err(|x| e(&x))?;
    let base: xdg_wm_base::XdgWmBase = globals.bind(&q, 1..=5, ()).map_err(|x| e(&x))?;
    let surface = comp.create_surface(&q, ());
    let view = globals.bind::<WpViewporter, _, _>(&q, 1..=1, ()).ok().map(|v| v.get_viewport(&surface, &q, ()));
    if view.is_some() && let Ok(m) = globals.bind::<WpFractionalScaleManagerV1, _, _>(&q, 1..=1, ()) { m.get_fractional_scale(&surface, &q, ()); }
    let xs = base.get_xdg_surface(&surface, &q, ());
    let top = xs.get_toplevel(&q, ());
    top.set_app_id(id.into());
    top.set_title(title.clone());
    top.set_min_size(min.0, min.1);
    // Compositors let such a window float.
    if size == min { top.set_max_size(min.0, min.1); }
    // What it wants itself is right: either way is fine here.
    let asked = globals.bind::<ZxdgDecorationManagerV1, _, _>(&q, 1..=1, ()).ok().map(|m| m.get_toplevel_decoration(&top, &q, ()));
    // Before the first commit, so the compositor places it as a dialog. Letting go of it would undo that.
    let _parent = parent.and_then(|h| { let i = globals.bind::<ZxdgImporterV2, _, _>(&q, 1..=1, ()).ok()?.import_toplevel(h.into(), &q, ()); i.set_parent_of(&surface); Some(i) });
    surface.commit();
    // Whoever started this has said the window may come to the front.
    let activation = globals.bind::<XdgActivationV1, _, _>(&q, 1..=1, ()).ok();
    if let (Some(a), Some(t)) = (&activation, token) { a.activate(t, &surface); }
    let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if fd < 0 { return Err(std::io::Error::last_os_error().to_string()); }
    let waker = Waker(Arc::new(unsafe { OwnedFd::from_raw_fd(fd) }));
    let (sent, inbox) = mpsc::channel();
    let mut w = Window {
        conn: conn.clone(), q: q.clone(), globals, comp, shm, surface, view, top, shell: base, xdg: xs, frame: frame::Frame::new(asked.is_none(), false, title, min), popups: vec![], parts: vec![], refused: 0, leaving: vec![], light: false, effects: None, blurs: false, seats: vec![], active: 0, size, fixed: (size == min).then_some(size), past: vec![size], held: false, early: true, scale: 120, configured: false, acked: false, dirty: true, brief: false, waiting: false, closed: false, buffers: vec![],
        gpu: None, coming: None, no_gpu: qingqi_core::without_gpu(), asked: None, cards: (None, None), moved: false, streak: 0, last: Instant::now(), idle: false, shown: Default::default(), heavy: true, began: None, events: vec![], keys: Keys::default(), waker, timer: None, sent, inbox, next: 0,
        click: (Instant::now(), (-99.0, 0.0), Button::Left, 0), cursor: Cursor::Default, own: None, dragging: None, ime: None, landing: false, name: None, exported: None, activation, ghost: None,
    };
    for g in w.globals.contents().clone_list() { if g.interface == "wl_seat" { let r = w.globals.registry().clone(); w.add_seat(&r, g.name, g.version, &q); } }
    conn.flush().ok();
    // The compositor answers while the program and its fonts load.
    let mut app = make(&mut w);
    (w.frame.bars, w.frame.moves) = (app.bars(), app.moves());
    fonts.join().ok();
    let mut p = Painter::new(family);
    let mut look = None;
    let mut heard = true;
    while !w.closed {
        queue.dispatch_pending(&mut w).map_err(|x| e(&x))?;
        let now = Instant::now();
        // What comes by itself waits until the compositor was listened to and there was time to draw. The key may have been let go of while the last one was still being worked on, and there'd be no end to it.
        let again = std::mem::take(&mut heard);
        for i in 0..if again { w.seats.len() } else { 0 } {
            let t = &mut w.seats[i].2;
            // The next one counts from now, so what there was no time for is left out.
            if let Some((c, at, _)) = t.repeat && at <= now && let Some(k) = &mut t.keymap { t.repeat = Some((c, now + Duration::from_millis(1000 / t.rate.0.max(1) as u64), true)); if let Some(k) = k.key(c, t.mods) { w.keys.came(t.mods, true); w.events.push(Event::Key(k)); } }
        }
        if again && w.timer.is_some_and(|t| t <= now) { w.timer = None; w.events.push(Event::Timer); }
        if again { while let Ok(x) = w.inbox.try_recv() { if matches!(x, Event::Dropped { .. } | Event::DragLeave) { w.landing = false; } w.events.push(x); } }
        if !w.events.is_empty() { for x in std::mem::take(&mut w.events) { if matches!(x, Event::Key(_)) { w.keys.next(); } let over = matches!(x, Event::DragOver(..)); app.event(x, &mut w); if over { w.take_unsaid(); } } continue; }
        w.want_blur();
        if w.dirty { w.draw_ghost(&mut app, &mut p); }
        if w.early && w.configured && app.opens(&mut p, &mut w) { w.early = false; }
        let ready = w.configured && !w.early;
        if (w.dirty || w.light) && ready { let had = w.has_popups(); w.sync_popups(&mut app); w.draw_popups(&mut app, &mut p); if had || w.has_popups() { conn.flush().ok(); } }
        if w.dirty && ready && !w.waiting { w.draw(&mut app, &mut p); }
        // Popups that want to be drawn again at once. The compositor is listened to all the same: they could want that for good.
        let at_once = w.light && ready;
        w.drop_unseen();
        let resting = !at_once && !w.idle && !w.popups_move() && w.coming.is_none() && ready;
        let rest = if w.heavy { REST } else { LONG_REST };
        if resting && w.last.elapsed() >= rest {
            w.rest(&mut app, &mut p);
            // One that's open needs its own part of that again, to close with.
            if !w.popups.is_empty() { w.redraw_popups(); continue; }
        }
        conn.flush().ok();
        // Only once there's something to be seen, so that nobody waits for it. What has changed since the start is noticed here.
        if look.is_none() && w.began.is_some() { look = Some(crate::design::Watch::new()); if crate::design::load() { w.redraw(); continue; } }
        let watch = look.as_mut().and_then(Option::as_mut);
        let Some(guard) = queue.prepare_read() else { continue };
        let next = w.seats.iter().filter_map(|s| s.2.repeat.map(|r| r.1)).chain(w.timer).chain(w.leaving_until()).chain(watch.as_ref().and_then(|l| l.next())).chain((resting && !w.idle).then_some(w.last + rest)).min();
        let wait = if at_once || !w.events.is_empty() { 0 } else { next.map_or(-1, |t| t.saturating_duration_since(Instant::now()).as_micros().div_ceil(1000) as i32) };
        // Nobody waits for one that's negative.
        let mut f = [guard.connection_fd().as_raw_fd(), w.waker.0.as_raw_fd(), watch.as_ref().map_or(-1, |l| l.fd().as_raw_fd())].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
        unsafe { libc::poll(f.as_mut_ptr(), 3, wait); }
        heard = true;
        if f[0].revents != 0 { if let Err(x) = guard.read() && !matches!(&x, wayland_client::backend::WaylandError::Io(i) if i.kind() == std::io::ErrorKind::WouldBlock) { return Err(e(&x)); } } else { drop(guard); }
        if f[1].revents != 0 { let mut n = 0u64; unsafe { libc::read(w.waker.0.as_raw_fd(), (&raw mut n).cast(), 8); } if w.coming.is_some() || w.frame.learnt() { w.dirty = true; } w.events.push(Event::Wake); }
        if let Some(l) = watch {
            if f[2].revents != 0 { l.hear(); }
            if l.due(Instant::now()) { w.redraw(); }
        }
    }
    w.leaving.clear();
    w.parts.clear();
    w.close_popups(0, false);
    if let Some(r) = w.coming.take() { r.recv().ok(); }
    w.gpu = None;
    // Nothing is to be seen any more, but what the user has just started still has to get on its way, and may wait for a token.
    if Busy::any() {
        w.surface.attach(None, 0, 0);
        w.surface.commit();
        let end = Instant::now() + STAY;
        while Busy::any() && Instant::now() < end {
            if queue.dispatch_pending(&mut w).is_err() || conn.flush().is_err() { std::thread::sleep(Duration::from_millis(5)); continue; }
            let Some(guard) = queue.prepare_read() else { continue };
            let mut f = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one descriptor that's open for as long as the guard lives.
            if unsafe { libc::poll(&mut f, 1, 5) } > 0 { guard.read().ok(); }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::Kind;

    #[test]
    fn only_all_of_it_counts() {
        use std::os::unix::net::UnixStream;
        let soon = Duration::from_millis(60);
        let read = |f: &dyn Fn(UnixStream) -> Option<UnixStream>| { let (a, b) = UnixStream::pair().unwrap(); let kept = f(b); let r = Pipe(a.into()).read(soon); drop(kept); r };
        let say = |mut s: &UnixStream, t: &str| s.write_all(t.as_bytes()).unwrap();
        assert_eq!(read(&|s| { say(&s, "file:///a\r\nfile:///b\r\n"); None }).unwrap(), b"file:///a\r\nfile:///b\r\n");
        assert_eq!(read(&|_| None).unwrap(), b"");
        // It stops between two names, inside of one, or says nothing.
        for t in ["file:///a\r\n", "file:///Fotos", ""] { assert_eq!(read(&|s| { say(&s, t); Some(s) }), None); }
        // It goes away with something of ours unread, which is an error after what it said.
        let (a, b) = UnixStream::pair().unwrap();
        say(&a, "x");
        say(&b, "file:///a\r\n");
        drop(b);
        assert_eq!(Pipe(a.into()).read(soon), None);
        // Slow isn't stopped.
        let (a, b) = UnixStream::pair().unwrap();
        let t = std::thread::spawn(move || for c in "file:///a".chars() { std::thread::sleep(Duration::from_millis(10)); say(&b, &c.to_string()); });
        assert_eq!(Pipe(a.into()).read(Duration::from_secs(2)).unwrap(), b"file:///a");
        t.join().unwrap();
    }
    #[test]
    fn titles_can_be_sent() {
        assert_eq!((titled("下载"), titled("a\u{202e}\n\u{2066}b\tc\u{7}\u{1b}[0m\0d")), ("下载".into(), "a b c[0md".into()));
        let long = titled(&"文".repeat(5000));
        assert!(long.len() <= 1024 && long.len() > 1000 && long.ends_with("文…"));
        assert_eq!(titled(&"x".repeat(1024)).len(), 1024);
    }
    #[test]
    fn who_decides_on_the_size() {
        let s = |v: &[u32], w, h| is_ruled(&v.iter().flat_map(|n| n.to_ne_bytes()).collect::<Vec<_>>(), (w, h), &[(440, 286), (440, 198)]);
        assert!(!s(&[], 0, 0) && !s(&[4], 440, 286) && !s(&[3, 4, 9], 900, 700) && s(&[1, 4], 440, 286) && s(&[4, 2], 0, 0));
        // Only the hint, also with a size from before the last change. Then a real tile.
        assert!(!s(&[5, 6, 7, 8], 440, 286) && !s(&[5, 6, 7, 8, 4], 440, 198) && !s(&[5, 6, 7, 8], 0, 0) && s(&[5, 7, 8], 960, 1040));
    }
    #[test]
    fn buffers_from_before_a_resize() {
        let (small, large) = ((1000, 740), (1265, 740));
        let mut old = owed([0; 4], [0, 0, 10, 10], small, small);
        assert_eq!(old, [0, 0, 10, 10]);
        // The window grows, something moves, and it shrinks again, all while the compositor has the buffer.
        old = owed(old, [0, 0, 1265, 740], small, large);
        old = owed(old, [1200, 5, 1265, 9], small, large);
        old = owed(old, [0, 0, 1000, 740], small, small);
        assert_eq!(old, [0, 0, 1000, 740]);
        assert_eq!(owed([0; 4], [0, 0, 5, 5], large, small), [0, 0, 1265, 740]);
    }

    #[test]
    fn a_key_keeps_what_was_held_with_it() {
        let ctrl = Mods { ctrl: true, ..Mods::default() };
        let mut k = Keys::default();
        // All of this may have come before the first is handled.
        k.came(ctrl, false);
        k.came(ctrl, true);
        k.came(Mods::default(), false);
        let mut next = || { k.next(); k.now };
        assert_eq!([next(), next(), next()], [(ctrl, false), (ctrl, true), (Mods::default(), false)]);
    }

    #[test]
    fn paints_only_inside() {
        // SAFETY: a new file of our own.
        let fd = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"test".as_ptr(), 0)) };
        assert_eq!(unsafe { libc::ftruncate(fd.as_raw_fd(), 100 * 50 * 4) }, 0);
        let mut p = Painter::new("Sans");
        p.quads = vec![Quad { rect: [0.0, 0.0, 300.0, 300.0], clip: [0.0, 0.0, 300.0, 300.0], uv: [0.0; 4], color: [255; 4], radius: 0.0, line: 0.0, kind: Kind::Rect, apart: 0 }];
        for part in [[0, 0, 126, 50], [0, 0, 100, 90], [-5, -5, 200, 200], [120, 0, 126, 50], [50, 20, 10, 10]] { assert!(paint(&fd, (100, 50), &p, part, None), "{part:?}"); }
        let mut b = vec![0; 100 * 50 * 4];
        std::io::Read::read_exact(&mut std::fs::File::from(fd), &mut b).unwrap();
        assert!(b.iter().all(|b| *b == 255));
    }

    #[test]
    fn only_what_changed_is_drawn_again() {
        let q = |x: f32, color| Quad { rect: [x, 10.0, 20.0, 20.0], clip: [0.0, 0.0, 100.0, 50.0], uv: [0.0; 4], color, radius: 0.0, line: 0.0, kind: Kind::Rect, apart: 0 };
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        let mut p = Painter::new("Sans");
        p.quads = vec![q(0.0, red), q(30.0, blue), q(60.5, red)];
        let old = (vec![q(0.0, red), q(30.0, red), q(60.5, red)], p.epoch, (100, 50));
        assert_eq!(changed(&old, &p, (100, 50)), [30, 10, 50, 30]);
        assert_eq!(changed(&old, &p, (100, 60)), [0, 0, 100, 60]);
        // Drawing just that part over the old picture gives the same as drawing it all.
        let full = |p: &Painter| { let mut v = vec![0u32; 5000]; p.draw(&mut v, 100, [0, 0, 100, 50]); v };
        let new = full(&p);
        let now = std::mem::replace(&mut p.quads, old.0);
        let mut part = full(&p);
        p.quads = now;
        for y in 10..30 { part[y * 100 + 30..y * 100 + 50].fill(0); }
        p.draw(&mut part, 100, [30, 10, 50, 30]);
        assert!(part == new);
        p.quads.pop();
        assert_eq!(changed(&(vec![q(0.0, red), q(30.0, blue), q(60.5, red)], p.epoch, (100, 50)), &p, (100, 50)), [60, 10, 81, 30]);
    }
}
