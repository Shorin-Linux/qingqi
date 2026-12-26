//! Decoding pictures in a helper process, so the libraries for it never stay in our memory.
//!
//! The helper is this program run with `--pictures`. It gets one request per line and answers each
//! with a header and pixels. It ends when its input closes, which happens once nothing is waiting.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::sync::mpsc;
use std::time::Duration;

type P = *mut c_void;

#[derive(Clone, Debug)]
pub struct Want { pub id: u32, pub file: PathBuf, pub px: u32, /** Keep only the shape, to colour it like text. */ pub mask: bool }
pub struct Got { pub id: u32, pub w: u32, pub h: u32, pub mask: bool, /** Empty when it couldn't be read. */ pub data: Vec<u8> }

/// Hands requests to a helper, started when needed. `done` runs on another thread.
pub struct Pictures(mpsc::Sender<Want>);

impl Pictures {
    pub fn new(done: impl Fn(Got) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel::<Want>();
        std::thread::spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut next = Some(first);
                // Not by its path: an update may have put another version there.
                let Ok(mut c) = Command::new("/proc/self/exe").arg("--pictures").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() else {
                    if let Some(w) = next { done(Got { id: w.id, w: 0, h: 0, mask: w.mask, data: vec![] }); }
                    continue;
                };
                let (mut to, mut from) = (c.stdin.take().unwrap(), BufReader::new(c.stdout.take().unwrap()));
                while let Some(w) = next.take() {
                    let hex: String = w.file.as_os_str().as_bytes().iter().map(|b| format!("{b:02x}")).collect();
                    let r = writeln!(to, "{} {} {hex}", w.px, w.mask as u8).and_then(|()| answer(&mut from));
                    let alive = r.is_ok();
                    let (pw, ph, data) = r.unwrap_or_default();
                    done(Got { id: w.id, w: pw, h: ph, mask: w.mask, data });
                    // A picture that crashed the helper costs only itself.
                    if !alive { break; }
                    next = rx.recv_timeout(Duration::from_millis(300)).ok();
                }
                drop(to);
                c.wait().ok();
            }
        });
        Pictures(tx)
    }
    /// Has the helper ready before the first icon is asked for.
    pub fn prepare(&self) { self.ask(Want { id: u32::MAX, file: PathBuf::new(), px: 0, mask: false }); }
    pub fn ask(&self, w: Want) { self.0.send(w).ok(); }
}

fn answer(from: &mut impl Read) -> std::io::Result<(u32, u32, Vec<u8>)> {
    let mut h = [0; 12];
    from.read_exact(&mut h)?;
    let n = |i: usize| u32::from_ne_bytes(h[i * 4..][..4].try_into().unwrap());
    if n(2) > 64 << 20 { return Err(std::io::ErrorKind::InvalidData.into()); }
    let mut d = vec![0; n(2) as usize];
    from.read_exact(&mut d)?;
    Ok((n(0), n(1), d))
}

/// The helper's side.
pub fn serve() {
    // SAFETY: a bad picture shouldn't leave a crash dump of the helper, nor should it outlive us.
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0); libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL); }
    let mut out = std::io::stdout().lock();
    for l in std::io::stdin().lock().lines().map_while(Result::ok) {
        let mut w = l.split(' ');
        let (Some(px), Some(mask), Some(hex)) = (w.next().and_then(|v| v.parse().ok()), w.next(), w.next()) else { return };
        let file: Vec<u8> = (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(&hex[i * 2..][..2], 16).ok()).collect();
        if px == 0 { for l in [c"librsvg-2.so.2", c"libcairo.so.2"] { Lib::open(l); } }
        let (w, h, d) = if px == 0 { None } else { decode(Path::new(&std::ffi::OsString::from_vec(file)), px, mask == "1") }.unwrap_or_default();
        if out.write_all(&[w, h, d.len() as u32].map(u32::to_ne_bytes).concat()).and_then(|()| out.write_all(&d)).and_then(|()| out.flush()).is_err() { return; }
    }
}

struct Lib(P);
impl Lib {
    fn open(n: &CStr) -> Option<Self> { let h = unsafe { libc::dlopen(n.as_ptr(), libc::RTLD_NOW) }; (!h.is_null()).then_some(Lib(h)) }
    /// # Safety
    /// `F` has to be the function's real type.
    unsafe fn get<F: Copy>(&self, n: &CStr) -> Option<F> { let f = unsafe { libc::dlsym(self.0, n.as_ptr()) }; (!f.is_null()).then(|| unsafe { std::mem::transmute_copy(&f) }) }
}
macro_rules! call { ($l:expr, $n:literal, ($($t:ty),*) $(-> $r:ty)?, $($a:expr),*) => { ($l.get::<unsafe extern "C" fn($($t),*) $(-> $r)?>($n)?)($($a),*) } }

/// Premultiplied BGRA, or coverage for a mask, at most `px` wide and high.
fn decode(f: &Path, px: u32, mask: bool) -> Option<(u32, u32, Vec<u8>)> {
    let path = CString::new(f.as_os_str().as_bytes()).ok()?;
    let svg = f.as_os_str().as_bytes().starts_with(b"own:") || f.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"));
    let (w, h, d) = if svg { drawn(&path, px) } else { None }.or_else(|| read(&path, px))?;
    Some((w, h, if mask { d.chunks_exact(4).map(|p| p[3]).collect() } else { d }))
}

fn drawn(path: &CStr, px: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (r, c, g) = (Lib::open(c"librsvg-2.so.2")?, Lib::open(c"libcairo.so.2")?, Lib::open(c"libgobject-2.0.so.0")?);
    // SAFETY: the types are those in librsvg's and cairo's headers, and results are checked before use.
    unsafe {
        let own = match path.to_bytes() {
            b"own:format-text-code-symbolic" => Some(("fill='none' stroke='#fff' stroke-width='1.6'", "M4 5 1 8l3 3M12 5l3 3-3 3M9.5 2.5l-3 11")),
            b"own:winc-symbolic" => Some(("fill='none' stroke='#fff' stroke-width='1.6'", "M1.500 4 4.600 12.500 8 5l3.400 7.500L14.500 4")),
            // The theme's "copy" with a slash cut out of the front sheet, so both weigh the same.
            b"own:copy-path-symbolic" => Some(("fill='#fff' fill-rule='evenodd'", "M3 1h8a1 1 0 0 1 1 1v1H4v9H3a1 1 0 0 1-1-1V2a1 1 0 0 1 1-1zM6 4h8a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1zM10.700 6h2l-3.400 8h-2z")),
            b"own:github-symbolic" => Some(("fill='#fff' fill-rule='evenodd'", "M8 .2a7.8 7.8 0 0 0-2.47 15.2c.39.07.53-.17.53-.38v-1.34c-2.17.47-2.63-1.05-2.63-1.05-.36-.9-.87-1.14-.87-1.14-.71-.48.05-.47.05-.47.78.06 1.2.8 1.2.8.7 1.2 1.83.85 2.28.65.07-.5.27-.85.5-1.05-1.73-.2-3.55-.87-3.55-3.86 0-.85.3-1.55.8-2.1-.08-.2-.35-.99.08-2.06 0 0 .66-.21 2.15.8a7.45 7.45 0 0 1 3.92 0c1.49-1.01 2.15-.8 2.15-.8.43 1.07.16 1.86.08 2.06.5.55.8 1.25.8 2.1 0 3-1.82 3.66-3.56 3.85.28.24.53.72.53 1.45v2.15c0 .21.14.45.54.38A7.8 7.8 0 0 0 8 .2z")),
            _ => None,
        };
        let h = if let Some((how, d)) = own {
            let s = format!("<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16' viewBox='0 0 16 16'><path d='{d}' {how} stroke-linecap='round' stroke-linejoin='round'/></svg>");
            call!(r, c"rsvg_handle_new_from_data", (*const u8, usize, P) -> P, s.as_ptr(), s.len(), null_mut())
        } else { call!(r, c"rsvg_handle_new_from_file", (*const c_char, P) -> P, path.as_ptr(), null_mut()) };
        if h.is_null() { return None; }
        let s = call!(c, c"cairo_image_surface_create", (c_int, c_int, c_int) -> P, 0, px as c_int, px as c_int);
        let cr = call!(c, c"cairo_create", (P) -> P, s);
        let area = [0.0f64, 0.0, px as f64, px as f64];
        let ok = call!(r, c"rsvg_handle_render_document", (P, P, *const f64, P) -> c_int, h, cr, area.as_ptr(), null_mut());
        call!(c, c"cairo_surface_flush", (P), s);
        let (at, row) = (call!(c, c"cairo_image_surface_get_data", (P) -> *const u8, s), call!(c, c"cairo_image_surface_get_stride", (P) -> c_int, s) as usize);
        let out = (ok != 0 && !at.is_null()).then(|| (0..px as usize).flat_map(|y| std::slice::from_raw_parts(at.add(y * row), px as usize * 4).iter().copied()).collect());
        call!(c, c"cairo_destroy", (P), cr);
        call!(c, c"cairo_surface_destroy", (P), s);
        call!(g, c"g_object_unref", (P), h);
        Some((px, px, out?))
    }
}

fn read(path: &CStr, px: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (p, g) = (Lib::open(c"libgdk_pixbuf-2.0.so.0")?, Lib::open(c"libgobject-2.0.so.0")?);
    // SAFETY: as above, for gdk-pixbuf.
    unsafe {
        let (mut w, mut h) = (0, 0);
        let known = !call!(p, c"gdk_pixbuf_get_file_info", (*const c_char, *mut c_int, *mut c_int) -> P, path.as_ptr(), &mut w, &mut h).is_null();
        // Small pictures aren't blown up.
        let b = if known && w.max(h) <= px as c_int { call!(p, c"gdk_pixbuf_new_from_file", (*const c_char, P) -> P, path.as_ptr(), null_mut()) }
            else { call!(p, c"gdk_pixbuf_new_from_file_at_scale", (*const c_char, c_int, c_int, c_int, P) -> P, path.as_ptr(), px as c_int, px as c_int, 1, null_mut()) };
        if b.is_null() { return None; }
        let t = call!(p, c"gdk_pixbuf_apply_embedded_orientation", (P) -> P, b);
        call!(g, c"g_object_unref", (P), b);
        if t.is_null() { return None; }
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
        call!(g, c"g_object_unref", (P), t);
        Some((w as u32, h as u32, out))
    }
}
