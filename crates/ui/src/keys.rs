//! Turning key codes into keys, with xkbcommon.

use std::ffi::{CString, c_char, c_int, c_void};
use std::ptr::null_mut;
type P = *mut c_void;

#[link(name = "xkbcommon")]
unsafe extern "C" {
    fn xkb_context_new(flags: c_int) -> P;
    fn xkb_context_unref(c: P);
    fn xkb_keymap_new_from_string(c: P, s: *const c_char, format: c_int, flags: c_int) -> P;
    fn xkb_keymap_unref(k: P);
    fn xkb_keymap_key_repeats(k: P, key: u32) -> c_int;
    fn xkb_state_new(k: P) -> P;
    fn xkb_state_unref(s: P);
    fn xkb_state_update_mask(s: P, a: u32, b: u32, c: u32, d: u32, e: u32, f: u32) -> c_int;
    fn xkb_state_mod_name_is_active(s: P, name: *const c_char, kind: c_int) -> c_int;
    fn xkb_state_key_get_one_sym(s: P, key: u32) -> u32;
    fn xkb_state_key_get_layout(s: P, key: u32) -> u32;
    fn xkb_keymap_key_get_syms_by_level(k: P, key: u32, layout: u32, level: u32, out: *mut *const u32) -> c_int;
    fn xkb_keymap_num_layouts_for_key(k: P, key: u32) -> u32;
    fn xkb_keysym_to_utf32(s: u32) -> u32;
    fn xkb_compose_table_new_from_locale(c: P, locale: *const c_char, flags: c_int) -> P;
    fn xkb_compose_table_unref(t: P);
    fn xkb_compose_state_new(t: P, flags: c_int) -> P;
    fn xkb_compose_state_unref(s: P);
    fn xkb_compose_state_feed(s: P, sym: u32) -> c_int;
    fn xkb_compose_state_get_status(s: P) -> c_int;
    fn xkb_compose_state_get_utf8(s: P, b: *mut c_char, n: usize) -> c_int;
    fn xkb_compose_state_reset(s: P);
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Mods { pub ctrl: bool, pub shift: bool, pub alt: bool, pub logo: bool }

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Key { Text(String), /** A letter or sign with Ctrl held, in lower case. */ Command(char), Enter, Escape, Tab, Backspace, Delete, Left, Right, Up, Down, Home, End, PageUp, PageDown, Menu, Back, Forward, Function(u8) }

pub struct Keymap { context: P, map: P, state: P, compose: P }

impl Keymap {
    pub fn new(text: &str) -> Option<Self> {
        let s = CString::new(text.trim_end_matches('\0')).ok()?;
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.is_empty()).and_then(|v| CString::new(v).ok()).unwrap_or_else(|| c"C".into());
        // SAFETY: each result is checked, and freed in `drop`.
        unsafe {
            let context = xkb_context_new(0);
            if context.is_null() { return None; }
            let map = xkb_keymap_new_from_string(context, s.as_ptr(), 1, 0);
            if map.is_null() { xkb_context_unref(context); return None; }
            let table = xkb_compose_table_new_from_locale(context, locale.as_ptr(), 0);
            let compose = if table.is_null() { null_mut() } else { let c = xkb_compose_state_new(table, 0); xkb_compose_table_unref(table); c };
            Some(Keymap { context, map, state: xkb_state_new(map), compose })
        }
    }
    pub fn update(&mut self, down: u32, latched: u32, locked: u32, group: u32) -> Mods {
        // SAFETY: the state is live, and the names are the standard ones.
        unsafe {
            xkb_state_update_mask(self.state, down, latched, locked, 0, 0, group);
            let on = |n: &std::ffi::CStr| xkb_state_mod_name_is_active(self.state, n.as_ptr(), 8) > 0;
            Mods { ctrl: on(c"Control"), shift: on(c"Shift"), alt: on(c"Mod1"), logo: on(c"Mod4") }
        }
    }
    pub fn repeats(&self, code: u32) -> bool { unsafe { xkb_keymap_key_repeats(self.map, code + 8) == 1 } }

    /// None for a key that means nothing by itself, or that starts a composed character.
    pub fn key(&mut self, code: u32, m: Mods) -> Option<Key> {
        let code = code + 8;
        // SAFETY: the state is live, and the buffer's length is passed on.
        unsafe {
            let sym = xkb_state_key_get_one_sym(self.state, code);
            if let Some(k) = named(sym) { return Some(k); }
            if m.ctrl {
                // Shortcuts follow the letters printed first on the key, on a Latin layout if there is one.
                let now = xkb_state_key_get_layout(self.state, code);
                let first = |l: u32| { let mut v = std::ptr::null(); (xkb_keymap_key_get_syms_by_level(self.map, code, l, 0, &mut v) > 0).then(|| char::from_u32(xkb_keysym_to_utf32(*v))).flatten().filter(|c| !c.is_control()) };
                let c = first(now).filter(char::is_ascii).or_else(|| (0..xkb_keymap_num_layouts_for_key(self.map, code)).filter_map(first).find(char::is_ascii)).or_else(|| char::from_u32(xkb_keysym_to_utf32(sym)))?;
                if m.alt { return Some(Key::Text(c.to_string())); }
                return (!c.is_control()).then(|| Key::Command(c.to_ascii_lowercase()));
            }
            if !self.compose.is_null() && xkb_compose_state_feed(self.compose, sym) == 1 {
                match xkb_compose_state_get_status(self.compose) {
                    1 => return None,
                    2 => {
                        let mut b = [0u8; 64];
                        let n = xkb_compose_state_get_utf8(self.compose, b.as_mut_ptr().cast(), b.len());
                        xkb_compose_state_reset(self.compose);
                        return std::str::from_utf8(&b[..(n.max(0) as usize).min(63)]).ok().map(|s| Key::Text(s.into()));
                    }
                    3 => { xkb_compose_state_reset(self.compose); return None; }
                    _ => {}
                }
            }
            char::from_u32(xkb_keysym_to_utf32(sym)).filter(|c| !c.is_control()).map(|c| Key::Text(c.into()))
        }
    }
}
impl Drop for Keymap { fn drop(&mut self) { unsafe { if !self.compose.is_null() { xkb_compose_state_unref(self.compose); } xkb_state_unref(self.state); xkb_keymap_unref(self.map); xkb_context_unref(self.context); } } }

fn named(s: u32) -> Option<Key> {
    Some(match s {
        0xff0d | 0xff8d => Key::Enter, 0xff1b => Key::Escape, 0xff09 | 0xfe20 => Key::Tab, 0xff08 => Key::Backspace, 0xffff | 0xff9f => Key::Delete,
        0xff51 | 0xff96 => Key::Left, 0xff52 | 0xff97 => Key::Up, 0xff53 | 0xff98 => Key::Right, 0xff54 | 0xff99 => Key::Down,
        0xff50 | 0xff95 => Key::Home, 0xff57 | 0xff9c => Key::End, 0xff55 | 0xff9a => Key::PageUp, 0xff56 | 0xff9b => Key::PageDown, 0xff67 => Key::Menu,
        0x1008ff26 => Key::Back, 0x1008ff27 => Key::Forward, 0xffbe..=0xffc9 => Key::Function((s - 0xffbd) as u8), _ => return None,
    })
}
