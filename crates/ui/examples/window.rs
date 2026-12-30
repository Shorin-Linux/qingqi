//! A real window: first frame by CPU, then scrolling by GPU, then the GPU let go.
//! `window [seconds of scrolling] [cpu]`
mod common;
use qingqi::{gpu::Gpu, paint::Painter};
use std::{os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd}, time::{Duration, Instant}};
use wayland_client::{*, globals::{GlobalListContents, registry_queue_init}, protocol::*};
use wayland_protocols::{wp::{fractional_scale::v1::client::*, viewporter::client::*}, xdg::shell::client::*};

#[derive(Default)]
struct S { ready: bool, closed: bool, frame: bool, released: bool, scale: u32, size: (i32, i32) }
macro_rules! quiet { ($($t:ty),*) => { $(impl Dispatch<$t, ()> for S { fn event(_: &mut S, _: &$t, _: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<S>) {} })* } }
quiet!(wl_compositor::WlCompositor, wl_surface::WlSurface, wl_shm::WlShm, wl_shm_pool::WlShmPool, wp_viewporter::WpViewporter, wp_viewport::WpViewport, wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for S { fn event(_: &mut S, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<S>) {} }
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for S { fn event(_: &mut S, b: &xdg_wm_base::XdgWmBase, e: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<S>) { if let xdg_wm_base::Event::Ping { serial } = e { b.pong(serial); } } }
impl Dispatch<xdg_surface::XdgSurface, ()> for S { fn event(s: &mut S, x: &xdg_surface::XdgSurface, e: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<S>) { if let xdg_surface::Event::Configure { serial } = e { x.ack_configure(serial); s.ready = true; } } }
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for S { fn event(s: &mut S, _: &xdg_toplevel::XdgToplevel, e: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<S>) { match e { xdg_toplevel::Event::Close => s.closed = true, xdg_toplevel::Event::Configure { width, height, .. } if width > 0 && height > 0 => s.size = (width, height), _ => {} } } }
impl Dispatch<wl_callback::WlCallback, ()> for S { fn event(s: &mut S, _: &wl_callback::WlCallback, _: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<S>) { s.frame = true; } }
impl Dispatch<wl_buffer::WlBuffer, ()> for S { fn event(s: &mut S, _: &wl_buffer::WlBuffer, _: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<S>) { s.released = true; } }
impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for S { fn event(s: &mut S, _: &wp_fractional_scale_v1::WpFractionalScaleV1, e: wp_fractional_scale_v1::Event, _: &(), _: &Connection, _: &QueueHandle<S>) { if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e { s.scale = scale; } } }

/// Pixels shared with the compositor. Kept only until it has read them.
struct Shared { buffer: wl_buffer::WlBuffer, at: *mut u32, len: usize }
impl Shared {
    fn new(shm: &wl_shm::WlShm, q: &QueueHandle<S>, w: usize, h: usize) -> Self {
        let len = w * h * 4;
        unsafe {
            let fd = OwnedFd::from_raw_fd(libc::memfd_create(c"window".as_ptr(), libc::MFD_CLOEXEC));
            assert_eq!(libc::ftruncate(fd.as_raw_fd(), len as i64), 0);
            let at = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0);
            assert_ne!(at, libc::MAP_FAILED);
            let pool = shm.create_pool(fd.as_fd(), len as i32, q, ());
            let buffer = pool.create_buffer(0, w as i32, h as i32, w as i32 * 4, wl_shm::Format::Argb8888, q, ());
            pool.destroy();
            Shared { buffer, at: at.cast(), len }
        }
    }
    fn pixels(&mut self) -> &mut [u32] { unsafe { std::slice::from_raw_parts_mut(self.at, self.len / 4) } }
}
impl Drop for Shared { fn drop(&mut self) { self.buffer.destroy(); unsafe { libc::munmap(self.at.cast(), self.len); } } }

fn main() {
    let t0 = Instant::now();
    let secs: f32 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(3.0);
    let cpu = std::env::args().nth(2).is_some();
    let c = Connection::connect_to_env().unwrap();
    let (g, mut queue) = registry_queue_init::<S>(&c).unwrap();
    let q = queue.handle();
    let comp: wl_compositor::WlCompositor = g.bind(&q, 4..=6, ()).unwrap();
    let shm: wl_shm::WlShm = g.bind(&q, 1..=1, ()).unwrap();
    let base: xdg_wm_base::XdgWmBase = g.bind(&q, 1..=5, ()).unwrap();
    let views: wp_viewporter::WpViewporter = g.bind(&q, 1..=1, ()).unwrap();
    let scales: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = g.bind(&q, 1..=1, ()).unwrap();
    let surface = comp.create_surface(&q, ());
    let view = views.get_viewport(&surface, &q, ());
    let _scale = scales.get_fractional_scale(&surface, &q, ());
    let xs = base.get_xdg_surface(&surface, &q, ());
    let top = xs.get_toplevel(&q, ());
    top.set_app_id("qingqi-test".into());
    top.set_title("qingqi-test".into());
    if std::env::var_os("MAX").is_some() { top.set_fullscreen(None); }
    surface.commit();
    let mut s = S { scale: 120, size: (1000, 740), ..S::default() };
    while !s.ready { queue.blocking_dispatch(&mut s).unwrap(); }
    let px = |s: &S| ((s.size.0 as f32 * s.scale as f32 / 120.0).round() as u32, (s.size.1 as f32 * s.scale as f32 / 120.0).round() as u32);
    let mut p = Painter::new("Adwaita Sans");
    let by_cpu = |s: &mut S, p: &mut Painter, off: f32, ask: bool| {
        let (w, h) = px(s);
        let mut b = Shared::new(&shm, &q, w as usize, h as usize);
        common::frame(p, w as f32, h as f32, s.scale as f32 / 120.0, off);
        p.draw(b.pixels(), w as usize, [0, 0, w as i32, h as i32]);
        view.set_destination(s.size.0, s.size.1);
        surface.attach(Some(&b.buffer), 0, 0);
        surface.damage_buffer(0, 0, w as i32, h as i32);
        if ask { surface.frame(&q, ()); }
        s.released = false;
        surface.commit();
        c.flush().unwrap();
        b
    };
    let mut b = Some(by_cpu(&mut s, &mut p, 0.0, true));
    println!("first frame {:.1?} at {:?} scale {}", t0.elapsed(), px(&s), s.scale as f32 / 120.0);
    common::mem("cpu frame");
    while !s.frame { queue.blocking_dispatch(&mut s).unwrap(); }
    if s.released { b = None; }
    common::mem(if s.released { "buffer freed" } else { "buffer kept" });
    let (d, w) = (c.backend().display_ptr() as usize, surface.id().as_ptr() as usize);
    let mut gpu = None;
    if !cpu {
        let t = Instant::now();
        // Which card the compositor draws with, as in CARD=/dev/dri/renderD128. It has to be said if there are several.
        let card = std::env::var_os("CARD").map(|f| std::os::unix::fs::MetadataExt::rdev(&std::fs::metadata(f).unwrap()));
        gpu = match std::thread::spawn(move || unsafe { Gpu::new(d as _, w as _, card, false) }).join().unwrap() { Ok(g) => Some(g), Err(x) => { println!("gpu: {x}"); return; } };
        println!("gpu ready in {:.1?}", t.elapsed());
        common::mem("gpu ready");
    }
    let (start, mut gaps, mut work, mut last) = (Instant::now(), vec![], vec![], None::<Instant>);
    while start.elapsed().as_secs_f32() < secs && !s.closed {
        s.frame = false;
        let t = Instant::now();
        if let Some(l) = last { gaps.push((t - l).as_secs_f32() * 1e3); }
        last = Some(t);
        let off = (start.elapsed().as_secs_f32() * 1500.0) % 300.0;
        if let Some(g) = &mut gpu {
            let size = px(&s);
            if g.size != size { g.resize(size).unwrap(); }
            common::frame(&mut p, size.0 as f32, size.1 as f32, s.scale as f32 / 120.0, off);
            view.set_destination(s.size.0, s.size.1);
            surface.frame(&q, ());
            if !g.draw(&mut p).unwrap() { g.resize(size).unwrap(); g.draw(&mut p).unwrap(); }
            b = None;
        } else { b = Some(by_cpu(&mut s, &mut p, off, true)); }
        work.push(t.elapsed().as_secs_f32() * 1e3);
        while !s.frame && !s.closed { queue.blocking_dispatch(&mut s).unwrap(); }
    }
    gaps.sort_by(f32::total_cmp); work.sort_by(f32::total_cmp);
    let at = |v: &[f32], q: f32| v.get(((v.len() as f32 * q) as usize).min(v.len().saturating_sub(1))).copied().unwrap_or(0.0);
    println!("{} frames; gap median {:.2} p99 {:.2} max {:.2} ms; work median {:.2} p99 {:.2} ms", work.len(), at(&gaps, 0.5), at(&gaps, 0.99), at(&gaps, 1.0), at(&work, 0.5), at(&work, 0.99));
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u); }
    println!("cpu so far {} ms", (u.ru_utime.tv_sec + u.ru_stime.tv_sec) * 1000 + (u.ru_utime.tv_usec + u.ru_stime.tv_usec) / 1000);
    common::mem("scrolling");
    qingqi::memory::release();
    common::mem("dropped, gpu on");
    drop(b);
    // Back to a CPU frame, so nothing on screen belongs to the driver any more.
    let b = by_cpu(&mut s, &mut p, 0.0, false);
    queue.roundtrip(&mut s).unwrap();
    drop(gpu);
    for _ in 0..5 { std::thread::sleep(Duration::from_millis(20)); queue.roundtrip(&mut s).unwrap(); }
    println!("buffer released: {}", s.released);
    drop(b);
    queue.roundtrip(&mut s).unwrap();
    unsafe { libc::malloc_trim(0); }
    common::mem("gpu let go");
    qingqi::memory::release();
    common::mem("pages dropped");
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let mut libs: Vec<&str> = maps.lines().filter_map(|l| l.split('/').next_back().filter(|n| n.contains(".so"))).collect();
    libs.dedup();
    println!("still mapped: {}", libs.join(" "));
    std::thread::sleep(Duration::from_millis(500));
}
