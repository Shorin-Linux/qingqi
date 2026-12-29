//! Decoding pictures in a helper process, so the libraries for it never stay in our memory.
//!
//! The helper is this program run with `--pictures`. It gets one request per line and answers each
//! with a header and pixels. It ends when its input closes, which happens once nothing is waiting.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Stdio};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// As long as one picture may take. Those far away have to come over the wire first.
const LIMIT: Duration = Duration::from_secs(10);
const FAR: u32 = 6;
/// One nobody wants any more may still finish in this time, which is quicker than a new helper.
const GRACE: Duration = Duration::from_millis(300);

/// The most a helper may send at once, and the most pixels to a side of a picture.
const MOST: usize = 64 << 20;
const SIDE: u32 = 16384;
/// No more pixels than can be sent, and than makes sense.
pub fn cut([w, h]: [u32; 2]) -> [u32; 2] {
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    let k = (16e6 / (w * h)).sqrt().min(8000.0 / w).min(8000.0 / h).min(1.0);
    [w, h].map(|v| if k < 1.0 { (v * k).floor().max(1.0) as u32 } else { v as u32 })
}

pub type P = *mut c_void;
/// Width, height, the file's own size and the pixels.
pub type Drawn = (u32, u32, (u32, u32), Vec<u8>);

#[derive(Clone, Debug)]
pub struct Want { pub id: u32, pub file: PathBuf, /** Room across, and down. */ pub px: u32, pub high: u32, /** Keep only the shape, to colour it like text. */ pub mask: bool, /** Set once nobody wants it any more. */ pub stop: Option<Arc<AtomicBool>> }
pub struct Got { pub id: u32, pub w: u32, pub h: u32, pub mask: bool, /** The picture's own size, if the file says. */ pub full: (u32, u32), /** Empty when it couldn't be read. */ pub data: Vec<u8> }

/// Hands requests to a helper, started when needed. `done` runs on another thread.
pub struct Pictures(mpsc::Sender<Want>);

impl Pictures {
    pub fn new(done: impl Fn(Got) + Send + 'static) -> Self {
        // Not by its path: an update may have put another version there.
        Self::with(|| { let mut c = Command::new("/proc/self/exe"); c.arg("--pictures"); c }, |f| LIMIT * if bowu_core::remote::is_remote(f) { FAR } else { 1 }, done)
    }
    /// With another helper, and how long it may take for a file.
    pub fn with(helper: impl Fn() -> Command + Send + 'static, limit: impl Fn(&Path) -> Duration + Send + 'static, done: impl Fn(Got) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel::<Want>();
        std::thread::spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut next = Some(first);
                let Ok(mut c) = helper().stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() else {
                    if let Some(w) = next { done(Got { id: w.id, w: 0, h: 0, mask: w.mask, full: (0, 0), data: vec![] }); }
                    continue;
                };
                let (mut to, mut from) = (c.stdin.take().unwrap(), BufReader::new(Timed::new(c.stdout.take().unwrap())));
                while let Some(w) = next.take() {
                    from.get_mut().start(limit(&w.file), w.stop.clone().map(|s| (s, GRACE)));
                    let r = writeln!(to, "{} {} {} {}", w.px, w.high, w.mask as u8, hex(&w.file)).and_then(|()| answer(&mut from, w.mask));
                    let alive = r.is_ok();
                    let (pw, ph, full, data) = r.unwrap_or_default();
                    done(Got { id: w.id, w: pw, h: ph, mask: w.mask, full, data });
                    // A picture that crashed the helper or kept it too long costs only itself.
                    if !alive { c.kill().ok(); break; }
                    next = rx.recv_timeout(Duration::from_millis(300)).ok();
                }
                drop(to);
                c.wait().ok();
            }
        });
        Pictures(tx)
    }
    /// Has the helper ready before the first icon is asked for.
    pub fn prepare(&self) { self.ask(Want { id: u32::MAX, file: PathBuf::new(), px: 0, high: 0, mask: false, stop: None }); }
    pub fn ask(&self, w: Want) { self.0.send(w).ok(); }
}

/// Reads from the helper, but not for ever.
pub struct Timed { from: ChildStdout, end: Instant, stop: Option<(Arc<AtomicBool>, Instant)> }
impl Timed {
    pub fn new(from: ChildStdout) -> Self { Timed { from, end: Instant::now(), stop: None } }
    /// With what's set once nobody wants it any more, and how long it may go on even then.
    pub fn start(&mut self, limit: Duration, stop: Option<(Arc<AtomicBool>, Duration)>) { let now = Instant::now(); (self.end, self.stop) = (now + limit, stop.map(|(s, t)| (s, now + t))); }
}
impl Read for Timed {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        use std::os::fd::AsRawFd;
        loop {
            let now = Instant::now();
            if now >= self.end || self.stop.as_ref().is_some_and(|(s, t)| now >= *t && s.load(Relaxed)) { return Err(std::io::ErrorKind::TimedOut.into()); }
            let wait = (self.end - now).min(if self.stop.is_some() { Duration::from_millis(50) } else { LIMIT * FAR });
            let mut f = libc::pollfd { fd: self.from.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one descriptor, which is open for as long as `from` is.
            match unsafe { libc::poll(&mut f, 1, wait.as_millis() as c_int + 1) } { 0 => {} n if n > 0 => return self.from.read(b), _ => { let e = std::io::Error::last_os_error(); if e.kind() != std::io::ErrorKind::Interrupted { return Err(e); } } }
        }
    }
}

/// A path as it's sent to a helper.
pub fn hex(p: &Path) -> String { p.as_os_str().as_bytes().iter().map(|b| format!("{b:02x}")).collect() }
pub fn unhex(s: &str) -> PathBuf { std::ffi::OsString::from_vec((0..s.len() / 2).filter_map(|i| u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()).collect()).into() }

/// A picture a helper sent back, or an empty one if it couldn't be made. One that isn't what it says is an error.
pub fn answer(from: &mut impl Read, mask: bool) -> std::io::Result<Drawn> {
    let d = reply(from)?;
    if d.3.is_empty() { return Ok((0, 0, d.2, vec![])); }
    let size = (d.0 as usize).checked_mul(d.1 as usize).and_then(|n| n.checked_mul(if mask { 1 } else { 4 }));
    if size == Some(d.3.len()) && d.0.max(d.1) <= SIDE { Ok(d) } else { Err(std::io::ErrorKind::InvalidData.into()) }
}
/// A header and whatever belongs to it.
pub fn reply(from: &mut impl Read) -> std::io::Result<Drawn> {
    let mut h = [0; 20];
    from.read_exact(&mut h)?;
    let n = |i: usize| u32::from_ne_bytes(h[i * 4..][..4].try_into().unwrap());
    if n(2) as usize > MOST { return Err(std::io::ErrorKind::InvalidData.into()); }
    let mut d = vec![0; n(2) as usize];
    from.read_exact(&mut d)?;
    Ok((n(0), n(1), (n(3), n(4)), d))
}

pub fn give(out: &mut impl Write, (w, h, full, d): &Drawn) -> std::io::Result<()> { out.write_all(&[*w, *h, d.len() as u32, full.0, full.1].map(u32::to_ne_bytes).concat())?; out.write_all(d)?; out.flush() }

/// For every helper, before it does anything: it leaves no crash dump, doesn't outlive us, and can't take all the memory.
pub fn confine() {
    let most = libc::rlimit { rlim_cur: 4 << 30, rlim_max: 4 << 30 };
    // SAFETY: only tells the kernel.
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0); libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL); libc::setrlimit(libc::RLIMIT_AS, &most); }
}

/// The helper's side. `icons` if that's all it's for: they're small and plain, so a PNG is read the quick way.
pub fn serve(icons: bool) {
    confine();
    crate::shut::shut_in(crate::shut::Needs::Programs);
    let mut out = std::io::stdout().lock();
    for l in std::io::stdin().lock().lines().map_while(Result::ok) {
        let mut w = l.split(' ');
        let (Some(px), Some(high), Some(mask), Some(hex)) = (w.next().and_then(|v| v.parse().ok()), w.next().and_then(|v| v.parse().ok()), w.next(), w.next()) else { return };
        if px == 0 { for l in [c"librsvg-2.so.2", c"libcairo.so.2"] { Lib::open(l); } }
        if give(&mut out, &if px == 0 { None } else { decode(&unhex(hex), px, high, mask == "1", icons) }.unwrap_or_default()).is_err() { return; }
    }
}

pub struct Lib(P);
impl Lib {
    pub fn open(n: &CStr) -> Option<Self> { let h = unsafe { libc::dlopen(n.as_ptr(), libc::RTLD_NOW) }; (!h.is_null()).then_some(Lib(h)) }
    /// # Safety
    /// `F` has to be the function's real type.
    pub unsafe fn get<F: Copy>(&self, n: &CStr) -> Option<F> { let f = unsafe { libc::dlsym(self.0, n.as_ptr()) }; (!f.is_null()).then(|| unsafe { std::mem::transmute_copy(&f) }) }
}
macro_rules! call { ($l:expr, $n:literal, ($($t:ty),*) $(-> $r:ty)?, $($a:expr),*) => { ($l.get::<unsafe extern "C" fn($($t),*) $(-> $r)?>($n)?)($($a),*) } }
pub(crate) use call;

/// Premultiplied BGRA, or coverage for a mask, at most `px` wide and `high` high.
fn decode(f: &Path, px: u32, high: u32, mask: bool, quick: bool) -> Option<Drawn> {
    let path = CString::new(f.as_os_str().as_bytes()).ok()?;
    let svg = f.as_os_str().as_bytes().starts_with(b"own:") || f.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"));
    let (w, h, full, d) = if svg { drawn(&path, px, high) } else { None }.or_else(|| read(&path, px, high, quick))?;
    Some((w, h, full, if mask { d.chunks_exact(4).map(|p| p[3]).collect() } else { d }))
}

fn drawn(path: &CStr, px: u32, high: u32) -> Option<Drawn> {
    let (r, c, g) = (Lib::open(c"librsvg-2.so.2")?, Lib::open(c"libcairo.so.2")?, Lib::open(c"libgobject-2.0.so.0")?);
    // SAFETY: the types are those in librsvg's and cairo's headers, and results are checked before use.
    unsafe {
        let own = match path.to_bytes() {
            b"own:format-text-code-symbolic" => Some(("fill='none' stroke='#fff' stroke-width='1.6'", "M4 5 1 8l3 3M12 5l3 3-3 3M9.5 2.5l-3 11")),
            b"own:winc-symbolic" => Some(("fill='none' stroke='#fff' stroke-width='1.6'", "M1.500 4 4.600 12.500 8 5l3.400 7.500L14.500 4")),
            // The theme's "copy" with a slash cut out of the front sheet, so both weigh the same.
            b"own:copy-path-symbolic" => Some(("fill='#fff' fill-rule='evenodd'", "M3 1h8a1 1 0 0 1 1 1v1H4v9H3a1 1 0 0 1-1-1V2a1 1 0 0 1 1-1zM6 4h8a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1zM10.700 6h2l-3.400 8h-2z")),
            b"own:github-symbolic" => Some(("fill='#fff' fill-rule='evenodd'", "M8 .2a7.8 7.8 0 0 0-2.47 15.2c.39.07.53-.17.53-.38v-1.34c-2.17.47-2.63-1.05-2.63-1.05-.36-.9-.87-1.14-.87-1.14-.71-.48.05-.47.05-.47.78.06 1.2.8 1.2.8.7 1.2 1.83.85 2.28.65.07-.5.27-.85.5-1.05-1.73-.2-3.55-.87-3.55-3.86 0-.85.3-1.55.8-2.1-.08-.2-.35-.99.08-2.06 0 0 .66-.21 2.15.8a7.45 7.45 0 0 1 3.92 0c1.49-1.01 2.15-.8 2.15-.8.43 1.07.16 1.86.08 2.06.5.55.8 1.25.8 2.1 0 3-1.82 3.66-3.56 3.85.28.24.53.72.53 1.45v2.15c0 .21.14.45.54.38A7.8 7.8 0 0 0 8 .2z")),
            b"own:columns-symbolic" => Some(("fill='none' stroke='#fff' stroke-width='1.200'", "M2.600 2.600h10.800v10.800h-10.800zM6.200 2.600v10.800M9.800 2.600v10.800")),
            _ => None,
        };
        let svg = if let Some((how, d)) = own {
            let s = format!("<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'><path d='{d}' {how} stroke-linecap='round' stroke-linejoin='round'/></svg>");
            call!(r, c"rsvg_handle_new_from_data", (*const u8, usize, P) -> P, s.as_ptr(), s.len(), null_mut())
        } else { call!(r, c"rsvg_handle_new_from_file", (*const c_char, P) -> P, path.as_ptr(), null_mut()) };
        if svg.is_null() { return None; }
        // Icons are square. Elsewhere it has the shape it wants to have, if it says so.
        let (mut w, mut h) = (px.min(high), px.min(high));
        if px != high {
            let (mut a, mut b) = (0.0f64, 0.0f64);
            if call!(r, c"rsvg_handle_get_intrinsic_size_in_pixels", (P, *mut f64, *mut f64) -> c_int, svg, &mut a, &mut b) != 0 && a > 0.0 && b > 0.0 { let k = (px as f64 / a).min(high as f64 / b); (w, h) = (((a * k).round() as u32).max(1), ((b * k).round() as u32).max(1)); }
        }
        let s = call!(c, c"cairo_image_surface_create", (c_int, c_int, c_int) -> P, 0, w as c_int, h as c_int);
        let cr = call!(c, c"cairo_create", (P) -> P, s);
        let area = [0.0f64, 0.0, w as f64, h as f64];
        let ok = call!(r, c"rsvg_handle_render_document", (P, P, *const f64, P) -> c_int, svg, cr, area.as_ptr(), null_mut());
        call!(c, c"cairo_surface_flush", (P), s);
        let out = if ok != 0 { surface(&c, s, w, h) } else { None };
        call!(c, c"cairo_destroy", (P), cr);
        call!(c, c"cairo_surface_destroy", (P), s);
        call!(g, c"g_object_unref", (P), svg);
        Some((w, h, (0, 0), out?))
    }
}

/// The pixels of a cairo surface of that size.
/// # Safety
/// It has to be an image surface with four bytes per pixel, or null.
pub unsafe fn surface(c: &Lib, s: P, w: u32, h: u32) -> Option<Vec<u8>> {
    unsafe {
        let (at, row) = (call!(c, c"cairo_image_surface_get_data", (P) -> *const u8, s), call!(c, c"cairo_image_surface_get_stride", (P) -> c_int, s) as usize);
        (!at.is_null()).then(|| { let mut out = Vec::with_capacity(w as usize * h as usize * 4); for y in 0..h as usize { out.extend_from_slice(std::slice::from_raw_parts(at.add(y * row), w as usize * 4)); } out })
    }
}

/// The size of a picture of `full` where it may be `px` wide and `high` high. Small pictures aren't blown up.
pub fn fit(full: (u32, u32), px: u32, high: u32) -> (u32, u32) {
    let (w, h) = (full.0.max(1) as f64, full.1.max(1) as f64);
    let k = (px as f64 / w).min(high as f64 / h).min(1.0);
    ((w * k).round().max(1.0) as u32, (h * k).round().max(1.0) as u32)
}

/// A preview from the cache. gdk-pixbuf may start a program for each picture, which takes ten times as long as reading one,
/// and a folder full of them has to change its size at once.
fn preview(path: &CStr, px: u32, high: u32, most: u32) -> Option<Drawn> {
    /// libpng's `png_image`.
    #[repr(C)]
    struct Image { opaque: P, version: u32, w: u32, h: u32, format: u32, flags: u32, colours: u32, failed: u32, message: [u8; 64] }
    const RGBA: u32 = 3;
    let (l, p, g) = (Lib::open(c"libpng16.so.16")?, Lib::open(c"libgdk_pixbuf-2.0.so.0")?, Lib::open(c"libgobject-2.0.so.0")?);
    // SAFETY: the types are those in libpng's and gdk-pixbuf's headers, and the bytes outlive what's made of them.
    unsafe {
        let mut i = Image { opaque: null_mut(), version: 1, w: 0, h: 0, format: 0, flags: 0, colours: 0, failed: 0, message: [0; 64] };
        let begin = l.get::<unsafe extern "C" fn(&mut Image, *const c_char) -> c_int>(c"png_image_begin_read_from_file")?;
        let finish = l.get::<unsafe extern "C" fn(&mut Image, P, *mut u8, c_int, P) -> c_int>(c"png_image_finish_read")?;
        let free = l.get::<unsafe extern "C" fn(&mut Image)>(c"png_image_free")?;
        if begin(&mut i, path.as_ptr()) == 0 { return None; }
        if i.w.max(i.h) > most { free(&mut i); return None; }
        i.format = RGBA;
        let mut d = vec![0u8; i.w as usize * i.h as usize * 4];
        if finish(&mut i, null_mut(), d.as_mut_ptr(), 0, null_mut()) == 0 { return None; }
        scaled(&p, &g, &d, (i.w, i.h), px, high)
    }
}

/// Pixels as RGBA, brought to the size they're wanted in.
/// # Safety
/// The two have to be gdk-pixbuf and GObject.
unsafe fn scaled(p: &Lib, g: &Lib, d: &[u8], full: (u32, u32), px: u32, high: u32) -> Option<Drawn> {
    if d.len() != full.0 as usize * full.1 as usize * 4 { return None; }
    // SAFETY: the types are those in gdk-pixbuf's headers, and the bytes outlive what's made of them.
    unsafe {
        let b = call!(p, c"gdk_pixbuf_new_from_data", (*const u8, c_int, c_int, c_int, c_int, c_int, c_int, P, P) -> P, d.as_ptr(), 0, 1, 8, full.0 as c_int, full.1 as c_int, full.0 as c_int * 4, null_mut(), null_mut());
        if b.is_null() { return None; }
        let (w, h) = fit(full, px, high);
        const BILINEAR: c_int = 2;
        let t = if (w, h) == full { null_mut() } else { call!(p, c"gdk_pixbuf_scale_simple", (P, c_int, c_int, c_int) -> P, b, w as c_int, h as c_int, BILINEAR) };
        let out = bytes(p, if t.is_null() { b } else { t });
        if !t.is_null() { call!(g, c"g_object_unref", (P), t); }
        call!(g, c"g_object_unref", (P), b);
        let (w, h, out) = out?;
        Some((w, h, full, out))
    }
}

/// A small JPEG XL, which is what the icons of the repositories' programs are. gdk-pixbuf would start a program for each. It needs libjxl for that itself.
fn jxl(path: &CStr, px: u32, high: u32, most: u32) -> Option<Drawn> {
    /// The beginning of libjxl's `JxlBasicInfo`, and room for more than all of it.
    #[repr(C)]
    struct Info { container: c_int, w: u32, h: u32, rest: [u32; 125] }
    #[repr(C)]
    struct Format { channels: u32, kind: c_int, endian: c_int, align: usize }
    const RGBA: Format = Format { channels: 4, kind: 2, endian: 0, align: 0 };
    /// What it answers: there's a size, it wants to know where to put the pixels, and they're all there.
    const SIZE: c_int = 0x40;
    const ROOM: c_int = 5;
    const DONE: c_int = 0x1000;
    let (l, p, g) = (Lib::open(c"libjxl.so")?, Lib::open(c"libgdk_pixbuf-2.0.so.0")?, Lib::open(c"libgobject-2.0.so.0")?);
    let mut b = vec![];
    std::fs::File::open(std::ffi::OsStr::from_bytes(path.to_bytes())).ok()?.take(4 << 20).read_to_end(&mut b).ok()?;
    // SAFETY: the types are those in libjxl's headers. What's read and where it's written to outlive the decoder.
    unsafe {
        let next = l.get::<unsafe extern "C" fn(P) -> c_int>(c"JxlDecoderProcessInput")?;
        let info = l.get::<unsafe extern "C" fn(P, *mut Info) -> c_int>(c"JxlDecoderGetBasicInfo")?;
        let into = l.get::<unsafe extern "C" fn(P, *const Format, *mut u8, usize) -> c_int>(c"JxlDecoderSetImageOutBuffer")?;
        let give = l.get::<unsafe extern "C" fn(P, *const u8, usize) -> c_int>(c"JxlDecoderSetInput")?;
        let tell = l.get::<unsafe extern "C" fn(P, c_int) -> c_int>(c"JxlDecoderSubscribeEvents")?;
        let free = l.get::<unsafe extern "C" fn(P)>(c"JxlDecoderDestroy")?;
        let d = call!(l, c"JxlDecoderCreate", (P) -> P, null_mut());
        if d.is_null() { return None; }
        let (mut i, mut out) = (Info { container: 0, w: 0, h: 0, rest: [0; 125] }, vec![]);
        let mut ok = tell(d, SIZE | DONE) == 0 && give(d, b.as_ptr(), b.len()) == 0;
        while ok {
            match next(d) {
                SIZE => { ok = info(d, &mut i) == 0 && (1..=most).contains(&i.w) && (1..=most).contains(&i.h); if ok { out = vec![0u8; i.w as usize * i.h as usize * 4]; } }
                ROOM => ok = !out.is_empty() && into(d, &RGBA, out.as_mut_ptr(), out.len()) == 0,
                DONE => break,
                _ => ok = false,
            }
        }
        free(d);
        if ok { scaled(&p, &g, &out, (i.w, i.h), px, high) } else { None }
    }
}

fn read(path: &CStr, px: u32, high: u32, quick: bool) -> Option<Drawn> {
    if path.to_bytes().ends_with(b".png") && (quick || path.to_bytes().windows(12).any(|w| w == b"/thumbnails/")) && let Some(d) = preview(path, px, high, if quick { 4096 } else { 2048 }) { return Some(d); }
    if quick && path.to_bytes().ends_with(b".jxl") && let Some(d) = jxl(path, px, high, 1024) { return Some(d); }
    let (p, g) = (Lib::open(c"libgdk_pixbuf-2.0.so.0")?, Lib::open(c"libgobject-2.0.so.0")?);
    // SAFETY: as above, for gdk-pixbuf.
    unsafe {
        let (mut w, mut h) = (0, 0);
        let known = !call!(p, c"gdk_pixbuf_get_file_info", (*const c_char, *mut c_int, *mut c_int) -> P, path.as_ptr(), &mut w, &mut h).is_null();
        // Small pictures aren't blown up.
        let load = |px: u32, high: u32| Some(if known && w <= px as c_int && h <= high as c_int { call!(p, c"gdk_pixbuf_new_from_file", (*const c_char, P) -> P, path.as_ptr(), null_mut()) }
            else { call!(p, c"gdk_pixbuf_new_from_file_at_scale", (*const c_char, c_int, c_int, c_int, P) -> P, path.as_ptr(), px as c_int, high as c_int, 1, null_mut()) });
        let mut b = load(px, high)?;
        if b.is_null() { return None; }
        // One lying on its side has its width where the height goes. Only the loaded picture tells.
        let how = call!(p, c"gdk_pixbuf_get_option", (P, *const c_char) -> *const c_char, b, c"orientation".as_ptr());
        let turned = !how.is_null() && matches!(CStr::from_ptr(how).to_bytes(), b"5" | b"6" | b"7" | b"8");
        if turned && px != high {
            call!(g, c"g_object_unref", (P), b);
            b = load(high, px)?;
            if b.is_null() { return None; }
        }
        let t = call!(p, c"gdk_pixbuf_apply_embedded_orientation", (P) -> P, b);
        call!(g, c"g_object_unref", (P), b);
        if t.is_null() { return None; }
        let full = if !known { (0, 0) } else if turned { (h as u32, w as u32) } else { (w as u32, h as u32) };
        let out = bytes(&p, t);
        call!(g, c"g_object_unref", (P), t);
        let (w, h, out) = out?;
        Some((w, h, full, out))
    }
}

/// A pixbuf's size and its pixels, as bowu draws them.
/// # Safety
/// `t` has to be a pixbuf.
pub unsafe fn bytes(p: &Lib, t: P) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let (w, h) = (call!(p, c"gdk_pixbuf_get_width", (P) -> c_int, t) as usize, call!(p, c"gdk_pixbuf_get_height", (P) -> c_int, t) as usize);
        let (row, n) = (call!(p, c"gdk_pixbuf_get_rowstride", (P) -> c_int, t) as usize, call!(p, c"gdk_pixbuf_get_n_channels", (P) -> c_int, t) as usize);
        let at = call!(p, c"gdk_pixbuf_read_pixels", (P) -> *const u8, t);
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for c in std::slice::from_raw_parts(at.add(y * row), w * n).chunks_exact(n) {
                let a = if n == 4 { c[3] as u32 } else { 255 };
                let m = |v: u8| ((v as u32 * a + 127) / 255) as u8;
                out.extend([m(c[2]), m(c[1]), m(c[0]), a as u8]);
            }
        }
        Some((w as u32, h as u32, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_checked() {
        let of = |w: u32, h: u32, len: u32, sent: usize, mask| { let mut b: Vec<u8> = [w, h, len, 0, 0].iter().flat_map(|v| v.to_ne_bytes()).collect(); b.resize(20 + sent, 7); answer(&mut &b[..], mask).map(|d| (d.0, d.1, d.3.len())).ok() };
        assert_eq!([of(2, 3, 24, 24, false), of(2, 3, 6, 6, true), of(0, 0, 0, 0, false), of(5, 5, 0, 0, false)], [Some((2, 3, 24)), Some((2, 3, 6)), Some((0, 0, 0)), Some((0, 0, 0))]);
        // Too little, too much, the other kind, cut off, no sides, and numbers that only fit once they've wrapped around.
        assert_eq!([of(2, 3, 20, 20, false), of(2, 3, 28, 28, false), of(2, 3, 6, 6, false), of(2, 3, 24, 9, false), of(0, 9, 4, 4, false), of(1 << 16, 1 << 16, 4, 4, true), of(1 << 31, 1 << 31, 0x100, 0x100, false), of(1 << 20, 1, 4 << 20, 4 << 20, false), of(1, 1, u32::MAX, 9, false)], [None; 9]);
        let [w, h] = cut([6016 * 2, 3384 * 2]);
        assert!(w as usize * h as usize * 4 <= MOST && w > 5000);
    }
    #[test]
    fn a_small_jpeg_xl_is_drawn_here() {
        // Eight by four: red on the left, and on the right blue that's half there.
        const PICTURE: [u8; 43] = [255, 10, 24, 112, 176, 18, 8, 0, 16, 0, 124, 0, 75, 24, 139, 21, 194, 73, 67, 162, 76, 165, 3, 0, 76, 205, 205, 5, 68, 0, 200, 191, 254, 170, 201, 255, 244, 247, 97, 0, 0, 0, 0];
        let d = std::env::temp_dir().join(format!("bowu-jxl-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = |n: &str, b: &[u8]| { let p = d.join(n); std::fs::write(&p, b).unwrap(); std::ffi::CString::new(p.into_os_string().into_encoded_bytes()).unwrap() };
        let good = p("a.jxl", &PICTURE);
        // It's only there where gdk-pixbuf can read them too.
        let there = Lib::open(c"libjxl.so").is_some();
        let (one, half) = (jxl(&good, 8, 8, 64), jxl(&good, 4, 4, 64));
        // Larger than wanted, cut off, something else, and nothing.
        let none = [jxl(&good, 8, 8, 7), jxl(&p("b.jxl", &PICTURE[..20]), 8, 8, 64), jxl(&p("c.jxl", b"<svg/>"), 8, 8, 64), jxl(c"/nowhere.jxl", 8, 8, 64)];
        std::fs::remove_dir_all(&d).ok();
        assert!(none.iter().all(Option::is_none));
        if !there { return; }
        let (w, h, full, b) = one.unwrap();
        assert_eq!((w, h, full, b.len()), (8, 4, (8, 4), 128));
        // As the screen wants them: blue comes first, and what's see-through is darker.
        assert_eq!((&b[..4], &b[28..32]), (&[0, 0, 255, 255][..], &[128, 0, 0, 128][..]));
        assert_eq!(half.map(|x| (x.0, x.1)), Some((4, 2)));
    }
}
