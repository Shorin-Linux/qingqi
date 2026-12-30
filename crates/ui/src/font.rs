//! Text: fontconfig picks fonts, HarfBuzz places glyphs and FreeType draws them.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_void};
use std::ptr::null_mut;

type P = *mut c_void;

#[repr(C)] struct FaceRec { nums: [c_long; 5], names: [P; 2], fixed: c_int, sizes: P, charmaps: c_int, maps: P, generic: [P; 2], bbox: [c_long; 4], upem: u16, ascender: i16, descender: i16, height: i16, rest: [i16; 4], glyph: *mut Slot }
#[repr(C)] struct Bitmap { rows: c_uint, width: c_uint, pitch: c_int, buffer: *const u8, grays: u16, mode: u8, palette_mode: u8, palette: P }
#[repr(C)] struct Slot { lib: P, face: P, next: P, index: c_uint, generic: [P; 2], metrics: [c_long; 8], linear: [c_long; 2], advance: [c_long; 2], format: c_uint, bitmap: Bitmap, left: c_int, top: c_int, outline: Outline }
#[repr(C)] struct Outline { contours: u16, points: u16, at: [P; 3], flags: c_int }
#[repr(C)] #[derive(Clone, Copy)] struct Info { glyph: u32, mask: u32, cluster: u32, vars: [u32; 2] }
#[repr(C)] #[derive(Clone, Copy)] struct Pos { advance: i32, y_advance: i32, x: i32, y: i32, var: u32 }

#[link(name = "freetype")]
unsafe extern "C" {
    fn FT_Init_FreeType(l: *mut P) -> c_int;
    fn FT_New_Face(l: P, path: *const c_char, index: c_long, f: *mut *mut FaceRec) -> c_int;
    fn FT_Set_Char_Size(f: *mut FaceRec, w: c_long, h: c_long, x: c_uint, y: c_uint) -> c_int;
    fn FT_Select_Size(f: *mut FaceRec, i: c_int) -> c_int;
    fn FT_Load_Glyph(f: *mut FaceRec, glyph: c_uint, flags: i32) -> c_int;
    fn FT_Outline_Translate(o: *const Outline, x: c_long, y: c_long);
    fn FT_Render_Glyph(s: *mut Slot, mode: c_int) -> c_int;
    fn FT_Get_Char_Index(f: *mut FaceRec, c: std::ffi::c_ulong) -> c_uint;
}
#[link(name = "harfbuzz")]
unsafe extern "C" {
    fn hb_ft_font_create_referenced(f: *mut FaceRec) -> P;
    fn hb_ft_font_set_load_flags(f: P, flags: c_int);
    fn hb_ft_font_changed(f: P);
    fn hb_buffer_create() -> P;
    fn hb_buffer_clear_contents(b: P);
    fn hb_buffer_add_utf8(b: P, s: *const c_char, len: c_int, at: c_uint, n: c_int);
    fn hb_buffer_guess_segment_properties(b: P);
    fn hb_shape(f: P, b: P, features: P, n: c_uint);
    fn hb_buffer_get_glyph_infos(b: P, n: *mut c_uint) -> *const Info;
    fn hb_buffer_get_glyph_positions(b: P, n: *mut c_uint) -> *const Pos;
}
#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcInit() -> c_int;
    fn FcPatternCreate() -> P;
    fn FcPatternDestroy(p: P);
    fn FcPatternAddString(p: P, k: *const c_char, s: *const c_char) -> c_int;
    fn FcPatternAddInteger(p: P, k: *const c_char, i: c_int) -> c_int;
    fn FcPatternAddCharSet(p: P, k: *const c_char, c: P) -> c_int;
    fn FcCharSetCreate() -> P;
    fn FcCharSetAddChar(c: P, u: u32) -> c_int;
    fn FcCharSetDestroy(c: P);
    fn FcConfigSubstitute(c: P, p: P, kind: c_int) -> c_int;
    fn FcDefaultSubstitute(p: P);
    fn FcFontMatch(c: P, p: P, r: *mut c_int) -> P;
    fn FcPatternGetString(p: P, k: *const c_char, n: c_int, s: *mut *const c_char) -> c_int;
    fn FcPatternGetBool(p: P, k: *const c_char, n: c_int, b: *mut c_int) -> c_int;
    fn FcPatternGetInteger(p: P, k: *const c_char, n: c_int, i: *mut c_int) -> c_int;
}

const NO_HINTING: i32 = 1 << 1;
/// Fits strokes to rows of pixels, and leaves widths alone.
const LIGHT: i32 = 1 << 16;
const OUTLINE: c_uint = u32::from_be_bytes(*b"outl");
const COLOR: i32 = 1 << 20;

#[repr(C)]
struct Feature { tag: c_uint, value: c_uint, start: c_uint, end: c_uint }
/// Has the digits in this part of the text be as wide as each other. Only them: some fonts spread dashes along with them.
fn digits(text: &str, from: usize, to: usize) -> Vec<Feature> {
    let mut v: Vec<Feature> = vec![];
    for (i, _) in text.as_bytes()[from..to].iter().enumerate().filter(|b| b.1.is_ascii_digit()) {
        let at = (from + i) as c_uint;
        match v.last_mut() { Some(f) if f.end == at => f.end += 1, _ => v.push(Feature { tag: u32::from_be_bytes(*b"tnum"), value: 1, start: at, end: at + 1 }) }
    }
    v
}
/// What's as wide as it's high.
fn is_square(c: char) -> bool { matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}' | '\u{f900}'..='\u{faff}' | '\u{fe30}'..='\u{fe4f}' | '\u{ff00}'..='\u{ff60}' | '\u{ffe0}'..='\u{ffe6}' | '\u{20000}'..='\u{3ffff}') }

struct Face { ft: *mut FaceRec, hb: P, file: CString, index: c_int, /** How the user wants it fitted to pixels. */ hint: i32, /** The size set now, in 26.6 pixels. */ size: i32, /** Bitmap fonts are scaled by this. */ scale: f32 }

/// A run's glyph: which face, which glyph, and where from the run's start.
#[derive(Clone, Copy, Debug)]
pub struct Glyph { pub face: u16, pub id: u32, pub x: f32, pub y: f32, /** Byte in the text it came from. */ pub at: u32 }

/// A drawn glyph. `color` ones are premultiplied BGRA, the others one byte of coverage per pixel.
pub struct Drawn { pub w: u32, pub h: u32, pub left: i32, pub top: i32, pub color: bool, pub scale: f32, pub data: Vec<u8> }

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Style { /** 26.6 pixels. */ pub size: i32, pub bold: bool, /** In the user's fixed-width font, which has no bold here. */ pub mono: bool }
impl Style { fn face(self) -> usize { if self.mono { 2 } else { self.bold as usize } } }

pub struct Fonts { lib: P, buffer: P, family: CString, faces: Vec<Face>, /** Plain, bold and fixed-width, by `Style::face`. */ main: [Option<u16>; 3], /** Which face has a character the main one lacks. */ other: HashMap<(char, usize), u16>, /** Every glyph begins on a whole pixel, so that one letter looks the same wherever it is, and digits are all as wide as each other. For text that's small. It's set before anything is written. */ pub whole: bool, /** Chinese in fixed-width text is as close together as anywhere else, rather than two letters wide. Set before anything is written too. */ pub close: bool }

/// Reads the font settings, which takes a while and can happen beside other work.
pub fn prepare() { unsafe { FcInit(); } }

impl Fonts {
    pub fn new(family: &str) -> Self {
        let mut lib = null_mut();
        // SAFETY: plain constructors; the results live as long as the program.
        unsafe { assert_eq!(FT_Init_FreeType(&mut lib), 0); Fonts { lib, buffer: hb_buffer_create(), family: CString::new(family).unwrap_or_default(), faces: vec![], main: [None; 3], other: HashMap::new(), whole: false, close: false } }
    }

    fn find(&mut self, kind: usize, c: Option<char>) -> Option<u16> {
        // SAFETY: every pattern made here is destroyed here, and the strings are copied out first.
        let (file, index, hint) = unsafe {
            let p = FcPatternCreate();
            FcPatternAddString(p, c"family".as_ptr(), if kind == 2 { c"monospace".as_ptr() } else { self.family.as_ptr() });
            FcPatternAddInteger(p, c"weight".as_ptr(), if kind == 1 { 200 } else { 80 });
            if let Some(c) = c { let s = FcCharSetCreate(); FcCharSetAddChar(s, c as u32); FcPatternAddCharSet(p, c"charset".as_ptr(), s); FcCharSetDestroy(s); }
            FcConfigSubstitute(null_mut(), p, 0);
            FcDefaultSubstitute(p);
            let (mut r, mut f, mut i) = (0, std::ptr::null(), 0);
            let m = FcFontMatch(null_mut(), p, &mut r);
            FcPatternDestroy(p);
            if m.is_null() { return None; }
            FcPatternGetInteger(m, c"index".as_ptr(), 0, &mut i);
            let (mut on, mut style) = (1, 1);
            FcPatternGetBool(m, c"hinting".as_ptr(), 0, &mut on);
            FcPatternGetInteger(m, c"hintstyle".as_ptr(), 0, &mut style);
            let got = FcPatternGetString(m, c"file".as_ptr(), 0, &mut f) == 0;
            let file = got.then(|| CStr::from_ptr(f).to_owned());
            FcPatternDestroy(m);
            (file?, i, if on != 0 && style != 0 { LIGHT } else { NO_HINTING })
        };
        if let Some(i) = self.faces.iter().position(|f| f.file == file && f.index == index) { return Some(i as u16); }
        let mut ft = null_mut();
        // SAFETY: `file` is a valid C string; the face is only used when opening it worked.
        let hb = unsafe {
            if FT_New_Face(self.lib, file.as_ptr(), index.into(), &mut ft) != 0 { return None; }
            let hb = hb_ft_font_create_referenced(ft);
            hb_ft_font_set_load_flags(hb, NO_HINTING | COLOR);
            hb
        };
        self.faces.push(Face { ft, hb, file, index, hint, size: 0, scale: 1.0 });
        Some(self.faces.len() as u16 - 1)
    }

    fn main(&mut self, kind: usize) -> Option<u16> {
        if self.main[kind].is_none() { self.main[kind] = self.find(kind, None); }
        self.main[kind]
    }

    fn has(&self, f: u16, c: char) -> bool { unsafe { FT_Get_Char_Index(self.faces[f as usize].ft, c as _) != 0 } }

    fn face_of(&mut self, c: char, kind: usize, last: u16) -> u16 {
        let kind = if self.close && kind == 2 && is_square(c) { 0 } else { kind };
        let Some(main) = self.main(kind) else { return 0 };
        // Marks, joiners and spaces stay with what they follow.
        if c == ' ' && self.close && kind == 2 { return main; }
        if c == ' ' || c == '\u{200d}' || ('\u{fe00}'..='\u{fe0f}').contains(&c) { return last; }
        if self.has(main, c) { return main; }
        if self.has(last, c) { return last; }
        if let Some(f) = self.other.get(&(c, kind)) { return *f; }
        let f = self.find(kind, Some(c)).unwrap_or(main);
        if self.other.len() < 4096 { self.other.insert((c, kind), f); }
        f
    }

    fn size(&mut self, f: u16, size: i32) {
        let f = &mut self.faces[f as usize];
        if f.size == size { return; }
        f.size = size;
        // SAFETY: the face is open. A bitmap font takes its only size and is scaled when drawn.
        unsafe {
            f.scale = 1.0;
            if FT_Set_Char_Size(f.ft, 0, size.into(), 72, 72) != 0 && (*f.ft).fixed > 0 && FT_Select_Size(f.ft, 0) == 0 {
                let ppem = *((*f.ft).sizes as *const c_long).add(3);
                f.scale = size as f32 / ppem.max(1) as f32;
            }
            hb_ft_font_changed(f.hb);
        }
    }

    /// Distance from the top of a line to its baseline, and the line's height, in pixels.
    pub fn line(&mut self, s: Style) -> (f32, f32) {
        let Some(f) = self.main(s.face()) else { return (0.0, 0.0) };
        let r = unsafe { &*self.faces[f as usize].ft };
        let k = s.size as f32 / 64.0 / r.upem.max(1) as f32;
        (r.ascender as f32 * k, (r.ascender as f32 - r.descender as f32) * k)
    }

    /// Places one line's glyphs. Returns its width.
    pub fn shape(&mut self, text: &str, s: Style, out: &mut Vec<Glyph>) -> f32 {
        let Some(mut last) = self.main(s.face()) else { return 0.0 };
        let (mut x, mut from) = (0.0, 0);
        let mut chars = text.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            let f = self.face_of(c, s.face(), last);
            if f != last { x = self.run(text, from, i, last, s, x, out); (from, last) = (i, f); }
            if chars.peek().is_none() { x = self.run(text, from, text.len(), last, s, x, out); }
        }
        x
    }

    #[allow(clippy::too_many_arguments)]
    fn run(&mut self, text: &str, from: usize, to: usize, face: u16, s: Style, mut x: f32, out: &mut Vec<Glyph>) -> f32 {
        if from == to { return x; }
        self.size(face, s.size);
        let f = &self.faces[face as usize];
        // SAFETY: the buffer's arrays are read before it is used again.
        unsafe {
            hb_buffer_clear_contents(self.buffer);
            hb_buffer_add_utf8(self.buffer, text.as_ptr().cast(), text.len() as c_int, from as c_uint, (to - from) as c_int);
            hb_buffer_guess_segment_properties(self.buffer);
            let even = if self.whole { digits(text, from, to) } else { vec![] };
            hb_shape(f.hb, self.buffer, even.as_ptr().cast_mut().cast(), even.len() as c_uint);
            let mut n = 0;
            let (i, p) = (hb_buffer_get_glyph_infos(self.buffer, &mut n), hb_buffer_get_glyph_positions(self.buffer, &mut n));
            if n == 0 { return x; }
            let k = f.scale / 64.0;
            for (i, p) in std::slice::from_raw_parts(i, n as usize).iter().zip(std::slice::from_raw_parts(p, n as usize)) {
                out.push(Glyph { face, id: i.glyph, x: x + p.x as f32 * k, y: -p.y as f32 * k, at: i.cluster });
                let on = p.advance as f32 * k;
                x += if self.whole { on.round() } else { on };
            }
        }
        x
    }

    /// `part` moves it right by quarters of a pixel.
    pub fn draw(&mut self, face: u16, id: u32, size: i32, part: u8) -> Option<Drawn> {
        self.size(face, size);
        let f = &self.faces[face as usize];
        // SAFETY: the slot's bitmap stays valid until the next load, and is copied out here.
        unsafe {
            if FT_Load_Glyph(f.ft, id, f.hint | COLOR) != 0 { return None; }
            let g = (*f.ft).glyph;
            if (*g).format == OUTLINE {
                if part > 0 { FT_Outline_Translate(&raw const (*g).outline, part as c_long * 16, 0); }
                if FT_Render_Glyph(g, 0) != 0 { return None; }
            }
            let g = &*g;
            let (b, color) = (&g.bitmap, g.bitmap.mode == 7);
            let row = b.width as usize * if color { 4 } else { 1 };
            let mut data = Vec::with_capacity(row * b.rows as usize);
            if !b.buffer.is_null() && (color || b.mode == 2) { for y in 0..b.rows as isize { data.extend_from_slice(std::slice::from_raw_parts(b.buffer.offset(y * b.pitch as isize), row)); } }
            if data.is_empty() { return None; }
            Some(Drawn { w: b.width, h: b.rows, left: g.left, top: g.top, color, scale: f.scale, data })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn shape(f: &mut Fonts, s: &str, mono: bool) -> (Vec<Glyph>, f32) { let mut v = vec![]; let w = f.shape(s, Style { size: 13 * 64 + 7, bold: false, mono }, &mut v); (v, w) }
    #[test]
    fn letters_begin_on_whole_pixels_when_asked_to() {
        let mut f = Fonts::new("sans-serif");
        f.whole = true;
        let (v, w) = shape(&mut f, "1.4k/131.1k(1.1%) 中文", false);
        assert!(w > 0.0 && w.fract() == 0.0 && v.iter().all(|g| g.x.fract() == 0.0));
        assert_eq!(shape(&mut f, "111", false).1, shape(&mut f, "808", false).1);
    }
    #[test]
    fn only_digits_are_made_even() {
        let v = digits("a-12-3中45", 0, 11);
        assert_eq!(v.iter().map(|f| (f.start, f.end)).collect::<Vec<_>>(), [(2, 4), (5, 6), (9, 11)]);
    }
    #[test]
    fn chinese_is_as_close_in_fixed_width_text() {
        let mut f = Fonts::new("sans-serif");
        f.close = true;
        assert_eq!(shape(&mut f, "中文", true).1, shape(&mut f, "中文", false).1);
        let one = shape(&mut f, "a", true).1;
        assert_eq!(shape(&mut f, "中 a", true).1, shape(&mut f, "中", true).1 + one * 2.0);
    }
}
