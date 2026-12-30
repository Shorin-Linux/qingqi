//! As much of D-Bus as portals need, to be one or to ask one, from systemd's library. It's loaded when used, so whoever
//! doesn't need it never has it in memory.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

pub type P = *mut c_void;
type S = *const c_char;
type Handler = unsafe extern "C" fn(P, P, P) -> c_int;

macro_rules! api { ($($name:ident($($t:ty),*) -> $r:ty;)*) => {
    struct Api { $($name: unsafe extern "C" fn($($t),*) -> $r),* }
    impl Api {
        fn load() -> Option<Self> {
            // SAFETY: the types are those of sd-bus.h.
            unsafe {
                let lib = libc::dlopen(c"libsystemd.so.0".as_ptr(), libc::RTLD_NOW);
                if lib.is_null() { return None; }
                $(let $name = libc::dlsym(lib, concat!(stringify!($name), "\0").as_ptr().cast()); if $name.is_null() { return None; })*
                Some(Api { $($name: std::mem::transmute::<P, unsafe extern "C" fn($($t),*) -> $r>($name)),* })
            }
        }
    }
} }
api! {
    sd_bus_open_user(*mut P) -> c_int;
    sd_bus_add_fallback(P, *mut P, S, Handler, P) -> c_int;
    sd_bus_add_match(P, *mut P, S, Handler, P) -> c_int;
    sd_bus_get_unique_name(P, *mut S) -> c_int;
    sd_bus_message_new_method_call(P, *mut P, S, S, S, S) -> c_int;
    sd_bus_call(P, P, u64, P, *mut P) -> c_int;
    sd_bus_flush_close_unref(P) -> P;
    sd_bus_slot_unref(P) -> P;
    sd_bus_request_name(P, S, u64) -> c_int;
    sd_bus_release_name(P, S) -> c_int;
    sd_bus_process(P, *mut P) -> c_int;
    sd_bus_get_fd(P) -> c_int;
    sd_bus_get_events(P) -> c_int;
    sd_bus_get_timeout(P, *mut u64) -> c_int;
    sd_bus_flush(P) -> c_int;
    sd_bus_send(P, P, *mut u64) -> c_int;
    sd_bus_message_new_method_return(P, *mut P) -> c_int;
    sd_bus_message_ref(P) -> P;
    sd_bus_message_unref(P) -> P;
    sd_bus_message_get_sender(P) -> S;
    sd_bus_message_get_path(P) -> S;
    sd_bus_message_get_interface(P) -> S;
    sd_bus_message_get_member(P) -> S;
    sd_bus_message_read_basic(P, c_char, P) -> c_int;
    sd_bus_message_read_array(P, c_char, *mut *const c_void, *mut usize) -> c_int;
    sd_bus_message_enter_container(P, c_char, S) -> c_int;
    sd_bus_message_exit_container(P) -> c_int;
    sd_bus_message_peek_type(P, *mut c_char, *mut S) -> c_int;
    sd_bus_message_at_end(P, c_int) -> c_int;
    sd_bus_message_skip(P, S) -> c_int;
    sd_bus_message_append_basic(P, c_char, *const c_void) -> c_int;
    sd_bus_message_open_container(P, c_char, S) -> c_int;
    sd_bus_message_close_container(P) -> c_int;
}
fn loaded() -> Option<&'static Api> { static A: OnceLock<Option<Api>> = OnceLock::new(); A.get_or_init(Api::load).as_ref() }
/// Without a connection there's nothing to call this for, and that's only there with the library.
fn api() -> &'static Api { loaded().expect("libsystemd") }

fn check(n: c_int) -> Result<c_int, String> { if n < 0 { Err(std::io::Error::from_raw_os_error(-n).to_string()) } else { Ok(n) } }
fn string(s: S) -> String { if s.is_null() { String::new() } else { unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned() } }

/// A message, kept for as long as this lives.
pub struct Msg(P);
impl Drop for Msg { fn drop(&mut self) { unsafe { (api().sd_bus_message_unref)(self.0); } } }

// SAFETY throughout: messages are live, and what's read or written has the type given.
impl Msg {
    pub fn sender(&self) -> String { string(unsafe { (api().sd_bus_message_get_sender)(self.0) }) }
    pub fn path(&self) -> String { string(unsafe { (api().sd_bus_message_get_path)(self.0) }) }
    pub fn interface(&self) -> String { string(unsafe { (api().sd_bus_message_get_interface)(self.0) }) }
    pub fn member(&self) -> String { string(unsafe { (api().sd_bus_message_get_member)(self.0) }) }

    // Reading. None when something else is there.

    /// A string, or with kind 'o' a path.
    pub fn text_of(&self, kind: u8) -> Option<String> { let mut s: S = null(); (unsafe { (api().sd_bus_message_read_basic)(self.0, kind as c_char, (&raw mut s).cast()) } > 0).then(|| string(s)) }
    pub fn text(&self) -> Option<String> { self.text_of(b's') }
    pub fn number(&self) -> Option<u32> { let mut n = 0u32; (unsafe { (api().sd_bus_message_read_basic)(self.0, b'u' as c_char, (&raw mut n).cast()) } > 0).then_some(n) }
    pub fn flag(&self) -> Option<bool> { let mut n: c_int = 0; (unsafe { (api().sd_bus_message_read_basic)(self.0, b'b' as c_char, (&raw mut n).cast()) } > 0).then_some(n != 0) }
    /// Bytes up to the first zero, which is how paths are sent.
    pub fn bytes(&self) -> Option<Vec<u8>> {
        let (mut p, mut n) = (null(), 0);
        if unsafe { (api().sd_bus_message_read_array)(self.0, b'y' as c_char, &mut p, &mut n) } <= 0 { return None; }
        let b = if n == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(p.cast::<u8>(), n) } };
        Some(b.split(|b| *b == 0).next().unwrap_or(b).to_vec())
    }
    fn inside<T>(&self, kind: u8, of: &CStr, f: impl FnOnce() -> Option<T>) -> Option<T> {
        if unsafe { (api().sd_bus_message_enter_container)(self.0, kind as c_char, of.as_ptr()) } <= 0 { return None; }
        let v = f()?;
        (unsafe { (api().sd_bus_message_exit_container)(self.0) } >= 0).then_some(v)
    }
    pub fn tuple<T>(&self, of: &CStr, f: impl FnOnce() -> Option<T>) -> Option<T> { self.inside(b'r', of, f) }
    pub fn list<T>(&self, of: &CStr, mut f: impl FnMut() -> Option<T>) -> Option<Vec<T>> {
        self.inside(b'a', of, || { let mut v = vec![]; while unsafe { (api().sd_bus_message_at_end)(self.0, 0) } == 0 { v.push(f()?); } Some(v) })
    }
    /// Calls `f` with each key and the type of its value. Values it says no to are skipped.
    pub fn options(&self, mut f: impl FnMut(&str, &str) -> Option<bool>) -> Option<()> {
        self.list(c"{sv}", || self.inside(b'e', c"sv", || {
            let (key, mut kind, mut of) = (self.text()?, 0, null());
            if unsafe { (api().sd_bus_message_peek_type)(self.0, &mut kind, &mut of) } <= 0 { return None; }
            let of = unsafe { CStr::from_ptr(of) }.to_owned();
            self.inside(b'v', &of, || {
                if !f(&key, of.to_str().ok()?)? && unsafe { (api().sd_bus_message_skip)(self.0, of.as_ptr()) } < 0 { return None; }
                Some(())
            })
        })).map(drop)
    }

    // Writing. Mistakes here show when it's sent.

    pub fn put_text(&self, s: &str) { let s = CString::new(s.replace('\0', "")).unwrap_or_default(); unsafe { (api().sd_bus_message_append_basic)(self.0, b's' as c_char, s.as_ptr().cast()); } }
    pub fn put_number(&self, n: u32) { unsafe { (api().sd_bus_message_append_basic)(self.0, b'u' as c_char, (&raw const n).cast()); } }
    pub fn put_flag(&self, on: bool) { let n = on as c_int; unsafe { (api().sd_bus_message_append_basic)(self.0, b'b' as c_char, (&raw const n).cast()); } }
    fn put_inside(&self, kind: u8, of: &CStr, f: impl FnOnce()) { unsafe { (api().sd_bus_message_open_container)(self.0, kind as c_char, of.as_ptr()); } f(); unsafe { (api().sd_bus_message_close_container)(self.0); } }
    pub fn put_list(&self, of: &CStr, f: impl FnOnce()) { self.put_inside(b'a', of, f); }
    pub fn put_tuple(&self, of: &CStr, f: impl FnOnce()) { self.put_inside(b'r', of, f); }
    pub fn put_option(&self, key: &str, of: &CStr, f: impl FnOnce()) { self.put_inside(b'e', c"sv", || { self.put_text(key); self.put_inside(b'v', of, f); }); }

    /// Answers this call.
    pub fn reply(&self, f: impl FnOnce(&Msg)) {
        let mut p = null_mut();
        let r = check(unsafe { (api().sd_bus_message_new_method_return)(self.0, &mut p) }).and_then(|_| { let m = Msg(p); f(&m); check(unsafe { (api().sd_bus_send)(null_mut(), m.0, null_mut()) }) });
        if let Err(e) = r { eprintln!("{}: {}", crate::name(), crate::trf!("D-Bus reply failed: {e}", "D-Bus 回复失败：{e}")); }
    }
}

/// Something being listened for, until this is dropped.
pub struct Watch(P);
impl Drop for Watch { fn drop(&mut self) { unsafe { (api().sd_bus_slot_unref)(self.0); } } }

pub enum Took { Yes, No, /** It was for us, but made no sense. */ Bad }

unsafe extern "C" fn call<T>(m: P, s: P, _: P) -> c_int {
    // SAFETY: only runs inside `process`, while nobody else has the state.
    unsafe { let s = &mut *s.cast::<(T, fn(&mut T, Msg) -> Took)>(); match (s.1)(&mut s.0, Msg((api().sd_bus_message_ref)(m))) { Took::Yes => 1, Took::No => 0, Took::Bad => -libc::EINVAL } }
}

/// The connection to the session. Calls below one path go to `T`'s handler.
pub struct Bus<T> { bus: P, state: *mut (T, fn(&mut T, Msg) -> Took) }
impl<T> Bus<T> {
    pub fn new(path: &CStr, state: T, on: fn(&mut T, Msg) -> Took) -> Result<Self, String> {
        let mut bus = null_mut();
        let lib = loaded().ok_or(crate::lang::tr("libsystemd.so.0 not found", "找不到 libsystemd.so.0"))?;
        check(unsafe { (lib.sd_bus_open_user)(&mut bus) })?;
        // Both live until the program ends, or somebody closes this.
        let state = Box::into_raw(Box::new((state, on)));
        check(unsafe { (api().sd_bus_add_fallback)(bus, null_mut(), path.as_ptr(), call::<T>, state.cast()) })?;
        Ok(Bus { bus, state })
    }
    /// Has the handler told when a program leaves the bus, as the signal NameOwnerChanged.
    pub fn watch(&self, name: &str) -> Option<Watch> {
        self.hear(&format!("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{name}',arg2=''"))
    }
    /// Has the handler told of what this rule is about.
    pub fn hear(&self, rule: &str) -> Option<Watch> {
        let rule = CString::new(rule).ok()?;
        let mut slot = null_mut();
        check(unsafe { (api().sd_bus_add_match)(self.bus, &mut slot, rule.as_ptr(), call::<T>, self.state.cast()) }).ok().map(|_| Watch(slot))
    }
    /// What we're called on it.
    pub fn name(&self) -> String { let mut s: S = null(); unsafe { (api().sd_bus_get_unique_name)(self.bus, &mut s); } string(s) }
    /// Calls somebody and waits for the answer: who, which object, which interface and what.
    pub fn ask(&self, [who, path, of, what]: [&CStr; 4], f: impl FnOnce(&Msg)) -> Result<Msg, String> {
        let (mut m, mut r) = (null_mut(), null_mut());
        check(unsafe { (api().sd_bus_message_new_method_call)(self.bus, &mut m, who.as_ptr(), path.as_ptr(), of.as_ptr(), what.as_ptr()) })?;
        let m = Msg(m);
        f(&m);
        check(unsafe { (api().sd_bus_call)(self.bus, m.0, 0, null_mut(), &mut r) })?;
        Ok(Msg(r))
    }
    /// For whoever doesn't stay until the program ends.
    pub fn close(self) {
        // SAFETY: nothing calls the handler any more once the connection is gone.
        unsafe { (api().sd_bus_flush_close_unref)(self.bus); drop(Box::from_raw(self.state)); }
    }
    pub fn own(&self, name: &CStr) -> Result<(), String> { check(unsafe { (api().sd_bus_request_name)(self.bus, name.as_ptr(), 0) }).map(drop) }
    pub fn disown(&self, name: &CStr) { unsafe { (api().sd_bus_release_name)(self.bus, name.as_ptr()); } }
    pub fn state(&mut self) -> &mut T { unsafe { &mut (*self.state).0 } }
    /// Handles everything that has arrived.
    pub fn process(&mut self) -> Result<(), String> { while check(unsafe { (api().sd_bus_process)(self.bus, null_mut()) })? > 0 {} Ok(()) }
    pub fn flush(&self) { unsafe { (api().sd_bus_flush)(self.bus); } }
    /// What to wait for, and until when on the monotonic clock in microseconds.
    pub fn wants(&self) -> (libc::pollfd, u64) {
        let mut t = u64::MAX;
        unsafe { (api().sd_bus_get_timeout)(self.bus, &mut t); (libc::pollfd { fd: (api().sd_bus_get_fd)(self.bus), events: (api().sd_bus_get_events)(self.bus) as i16, revents: 0 }, t) }
    }
}
