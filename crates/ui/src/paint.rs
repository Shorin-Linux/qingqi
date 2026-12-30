//! What a frame is made of, and drawing it without a GPU. The shader does the same sums.

use std::collections::HashMap;
use std::rc::Rc;

use crate::design;
use crate::font::{Fonts, Glyph, Style};

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u32)]
pub enum Kind { /** A rounded rectangle, or its outline when `line` isn't 0. */ Rect, /** Soft edge `line` wide. */ Shadow, /** Coverage from the mask atlas. */ Mask, /** Colours from the picture atlas. */ Picture, /** A picture that isn't in an atlas, scaled smoothly. */ Apart, /** Leaves only what's inside a rounded rectangle of all there is so far, for the corners of the window itself. */ Cut }

/// One rectangle on screen, in pixels. Laid out as the vertex shader reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Quad { pub rect: [f32; 4], /** x0, y0, x1, y1. */ pub clip: [f32; 4], /** Place in the atlas. For a shadow that ends where what throws it begins, 1 comes first. */ pub uv: [f32; 4], /** RGBA, not premultiplied. */ pub color: [u8; 4], pub radius: f32, pub line: f32, pub kind: Kind, /** Which picture, if it's one that isn't in an atlas. */ pub apart: u32 }

/// Rows of packed pictures. Starts over when full, since what's on screen is quickly drawn again.
pub struct Atlas { /** Changes when it has to be uploaded to a new texture. */ pub age: u32, pub size: u32, pub bytes: usize, pub data: Vec<u8>, shelves: Vec<(u32, u32, u32)>, /** Rows changed since they were last uploaded. */ pub dirty: (u32, u32) }

impl Atlas {
    pub fn new(size: u32, bytes: usize) -> Self { Atlas { age: 0, size, bytes, data: vec![0; (size * size) as usize * bytes], shelves: vec![], dirty: (0, size) } }
    pub fn clear(&mut self) { self.shelves.clear(); }
    /// Starts over at another size.
    pub fn resize(&mut self, size: u32) { *self = Atlas { age: self.age + 1, ..Atlas::new(size, self.bytes) }; }

    pub fn add(&mut self, w: u32, h: u32, src: &[u8]) -> Option<[f32; 4]> {
        if w + 1 > self.size || h + 1 > self.size { return None; }
        let i = self.shelves.iter().position(|s| s.1 > h && s.1 <= h + h / 4 + 4 && s.2 + w < self.size).or_else(|| {
            let y = self.shelves.last().map_or(0, |s| s.0 + s.1);
            (y + h < self.size).then(|| { self.shelves.push((y, h + 1, 0)); self.shelves.len() - 1 })
        })?;
        let (y, _, x) = self.shelves[i];
        self.shelves[i].2 += w + 1;
        let (row, all) = (w as usize * self.bytes, self.size as usize * self.bytes);
        for r in 0..h as usize { let at = (y as usize + r) * all + x as usize * self.bytes; self.data[at..at + row].copy_from_slice(&src[r * row..][..row]); }
        self.dirty = (self.dirty.0.min(y), self.dirty.1.max(y + h));
        Some([x as f32, y as f32, w as f32, h as f32])
    }
}

#[derive(Clone, Copy)]
struct Spot { uv: [f32; 4], left: f32, top: f32, scale: f32, color: bool }

/// A shaped line of text, shared while it stays on screen.
pub struct Line { pub glyphs: Vec<Glyph>, pub width: f32 }

/// A picture's bytes: our own, or in memory that belongs to someone else until this is dropped.
pub enum Bytes { Own(Vec<u8>), Lent(Box<dyn AsRef<[u8]>>) }
impl std::ops::Deref for Bytes { type Target = [u8]; fn deref(&self) -> &[u8] { match self { Bytes::Own(v) => v, Bytes::Lent(b) => (**b).as_ref() } } }
impl From<Vec<u8>> for Bytes { fn from(v: Vec<u8>) -> Self { Bytes::Own(v) } }

/// How a picture is stored that's too big for an atlas, or a new one in every frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Apart { /** Pixels from one row to the next. */ pub row: u32, /** Nothing shines through, whatever the fourth byte says. */ pub solid: bool }

/// A decoded picture, premultiplied BGRA, or one byte of coverage per pixel when it takes the text's colour.
pub struct Pixels { pub id: u32, pub w: u32, pub h: u32, pub mask: bool, pub data: Bytes, pub apart: Option<Apart> }
impl Pixels {
    /// One that's kept out of the atlas.
    pub fn apart(id: u32, w: u32, h: u32, data: Vec<u8>) -> Self {
        let solid = data.chunks(4096).all(|c| c.chunks_exact(4).fold(255, |a, p| a & p[3]) == 255);
        Pixels { id, w, h, mask: false, data: data.into(), apart: Some(Apart { row: w, solid }) }
    }
    /// The bytes of a row, if they're there.
    pub fn row(&self, y: usize) -> &[u8] {
        let row = self.apart.map_or(self.w, |a| a.row) as usize * 4;
        self.data.get(y * row..y * row + self.w as usize * 4).unwrap_or_default()
    }
}

/// A part of the frame that's to have a surface of its own: which one it is, where its ground is in points, what it's made of with the surface's corner as the start, and what can be pressed.
pub(crate) struct Lifted { pub key: String, pub at: [f32; 4], pub quads: Vec<Quad>, pub apart: Vec<Rc<Pixels>>, pub pressed: bool, /** Before which part of the frame it comes, how it was moved, how visible it is, and where it can be seen. */ from: usize, by: (f32, f32), shown: f32, clip: [f32; 4] }

pub(crate) struct Fit { pub text: Box<str>, pub lines: Rc<[Rc<Line>]>, pub used: bool }

pub struct Painter {
    pub quads: Vec<Quad>,
    pub fonts: Fonts,
    pub masks: Atlas,
    pub pictures: Atlas,
    pub clip: [f32; 4],
    /// This frame's pictures that aren't in an atlas.
    pub apart: Vec<Rc<Pixels>>,
    /// What floats gets a surface of its own, and what that is in this frame.
    pub(crate) lifts: bool, lifted: Vec<Lifted>,
    spots: HashMap<(u16, u32, i32, u8), Option<Spot>>,
    lines: HashMap<(Box<str>, Style), (Rc<Line>, bool)>,
    /// Text already cut to its room, by a hash of what it depends on.
    pub(crate) fits: HashMap<u64, Fit>,
    shown: HashMap<u32, Option<[f32; 4]>>,
    /// Changes when a place in an atlas may mean something else than before.
    pub epoch: u32,
    /// The corners the last frame had.
    smooth: f32,
    /// How often the atlas ran out in a row, and which one it was.
    full: Option<bool>, tight: [u8; 2],
}

impl Painter {
    pub fn new(family: &str) -> Self { Painter { quads: vec![], fonts: Fonts::new(family), masks: Atlas::new(512, 1), pictures: Atlas::new(512, 4), clip: [0.0; 4], apart: vec![], lifts: false, lifted: vec![], spots: HashMap::new(), lines: HashMap::new(), fits: HashMap::new(), epoch: 0, smooth: design::get().smoothing, shown: HashMap::new(), full: None, tight: [0; 2] } }

    /// Starts a frame, forgetting text the last one didn't show.
    pub fn begin(&mut self, w: f32, h: f32) {
        self.lines.retain(|_, l| std::mem::take(&mut l.1));
        self.fits.retain(|_, f| std::mem::take(&mut f.used));
        self.start(w, h);
    }
    /// The same for something beside the window, whose text is still needed.
    pub fn start(&mut self, w: f32, h: f32) {
        self.quads.clear();
        self.apart.clear();
        self.lifted.clear();
        // All of the corners look different then, though they're where they were.
        if self.smooth != design::get().smoothing { self.smooth = design::get().smoothing; self.epoch += 1; }
        self.clip = [0.0, 0.0, w, h];
        for a in [&mut self.masks, &mut self.pictures] { if a.size == 0 { a.resize(512); } }
        match self.full.take() {
            None => self.tight = [0; 2],
            Some(pictures) => {
                let (a, n) = if pictures { (&mut self.pictures, &mut self.tight[1]) } else { (&mut self.masks, &mut self.tight[0]) };
                *n += 1;
                self.epoch += 1;
                // Emptying wasn't enough: this frame needs more room than there is.
                if *n > 1 && a.size < 4096 { let s = a.size * 2; a.resize(s); } else { a.clear(); }
                self.spots.retain(|_, s| s.is_some_and(|s| s.color != pictures));
                if pictures { self.shown.clear(); } else { self.shown.retain(|_, _| false); }
            }
        }
    }
    /// Whether the atlas ran out, and the frame has to be made again.
    pub fn ran_out(&self) -> bool { self.full.is_some() }

    /// Keeps what `paint` does out of the frame. `there` says whether it's to be seen at all.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn lift(&mut self, k: f32, r: [f32; 4], pressed: bool, shown: f32, key: &str, there: bool, paint: impl FnOnce(&mut Self, [f32; 4])) {
        if !there { return; }
        const AROUND: f32 = crate::window::AROUND;
        let (from, clip) = (self.quads.len(), self.clip);
        let (x, y) = (r[0].floor(), r[1].floor());
        let at = [x, y, (r[0] + r[2]).ceil() - x, (r[1] + r[3]).ceil() - y];
        // The window's edge isn't where it ends.
        let px = |v: f32| (v * k).round();
        self.clip = [px(x - AROUND), px(y - AROUND), px(x + at[2] + AROUND), px(y + at[3] + AROUND)];
        // A surface is a whole number of points, and what's blurred behind it too.
        paint(self, at);
        self.clip = clip;
        let by = (px(AROUND) - px(x), px(AROUND) - px(y));
        let quads = self.quads.drain(from..).map(|mut q| { for i in [0, 2] { q.clip[i] += by.0; q.clip[i + 1] += by.1; } q.rect[0] += by.0; q.rect[1] += by.1; q }).collect();
        self.lifted.push(Lifted { key: key.to_owned(), at, quads, apart: vec![], pressed, from, by, shown, clip });
    }
    /// What was kept out of the frame. If there's something above it in there, it goes back to where it was.
    pub(crate) fn take_lifted(&mut self) -> Vec<Lifted> {
        let mut out = vec![];
        while let Some(mut l) = self.lifted.pop() {
            let faint = |q: &mut Quad| q.color[3] = (q.color[3] as f32 * l.shown) as u8;
            let back = |r: [f32; 4]| [r[0] - l.by.0, r[1] - l.by.1];
            let Some(g) = l.quads.iter().find(|q| q.kind == Kind::Rect).map(|q| { let [x, y] = back(q.rect); [x, y, x + q.rect[2], y + q.rect[3]] }) else { continue };
            if self.quads[l.from..].iter().any(|q| q.rect[0].max(q.clip[0]) < g[2] && q.rect[1].max(q.clip[1]) < g[3] && (q.rect[0] + q.rect[2]).min(q.clip[2]) > g[0] && (q.rect[1] + q.rect[3]).min(q.clip[3]) > g[1]) {
                let c = l.clip;
                self.quads.splice(l.from..l.from, l.quads.iter().map(|q| {
                    let ([x, y], [cx, cy]) = (back(q.rect), back(q.clip));
                    let mut q = Quad { rect: [x, y, q.rect[2], q.rect[3]], clip: [cx.max(c[0]), cy.max(c[1]), (q.clip[2] - l.by.0).min(c[2]), (q.clip[3] - l.by.1).min(c[3])], ..*q };
                    if l.shown < 1.0 { faint(&mut q); }
                    q
                }));
                continue;
            }
            if l.shown < 1.0 { l.quads.iter_mut().filter(|q| !matches!(q.kind, Kind::Rect | Kind::Shadow)).for_each(faint); }
            l.apart = self.apart.iter().filter(|a| l.quads.iter().any(|q| q.kind == Kind::Apart && q.apart == a.id)).cloned().collect();
            out.push(l);
        }
        out.reverse();
        out
    }

    /// Drops what the old fonts made.
    pub fn forget(&mut self) { self.epoch += 1; self.fits.clear(); self.lines.clear(); self.spots.clear(); }

    /// Lets go of everything that can be drawn again.
    pub fn shrink(&mut self) {
        self.epoch += 1;
        self.masks.resize(0);
        self.pictures.resize(0);
        (self.spots, self.shown, self.quads) = (HashMap::new(), HashMap::new(), vec![]);
        self.apart = vec![];
        self.lines.shrink_to_fit();
        self.fits.shrink_to_fit();
    }

    /// Draws a picture at its own size, centred in `r`. One that isn't in the atlas fills `r` as far as its shape allows.
    pub fn picture(&mut self, i: &Rc<Pixels>, r: [f32; 4], tint: [u8; 4]) {
        let c = self.clip;
        if r[0] >= c[2] || r[1] >= c[3] || r[0] + r[2] <= c[0] || r[1] + r[3] <= c[1] { return; }
        if i.apart.is_some() {
            if i.w == 0 || i.h == 0 { return; }
            let (iw, ih) = (i.w as f32, i.h as f32);
            let k = (r[2] / iw).min(r[3] / ih);
            // One made for this place is a fraction of a pixel off at most, and stays as sharp as it is.
            let (w, h) = if (iw * k - iw).abs() < 1.5 && (ih * k - ih).abs() < 1.5 { (iw, ih) } else { ((iw * k).round().max(1.0), (ih * k).round().max(1.0)) };
            if !self.apart.iter().any(|a| a.id == i.id) { self.apart.push(i.clone()); }
            return self.push(Quad { rect: [(r[0] + (r[2] - w) / 2.0).round(), (r[1] + (r[3] - h) / 2.0).round(), w, h], clip: [0.0; 4], uv: [0.0, 0.0, iw, ih], color: [255, 255, 255, tint[3]], radius: 0.0, line: 0.0, kind: Kind::Apart, apart: i.id });
        }
        let uv = match self.shown.get(&i.id) {
            Some(uv) => *uv,
            None => {
                let to = if i.mask { &mut self.masks } else { &mut self.pictures };
                let uv = to.add(i.w, i.h, &i.data);
                if uv.is_none() { if to.size < 4096 { self.full = Some(!i.mask); } return; }
                self.shown.insert(i.id, uv);
                uv
            }
        };
        let Some(uv) = uv else { return };
        let k = (r[2] / uv[2]).min(r[3] / uv[3]).min(1.0);
        let (w, h) = (uv[2] * k, uv[3] * k);
        self.push(Quad { rect: [(r[0] + (r[2] - w) / 2.0).round(), (r[1] + (r[3] - h) / 2.0).round(), w, h], clip: [0.0; 4], uv, color: if i.mask { tint } else { [255, 255, 255, tint[3]] }, radius: 0.0, line: 0.0, kind: if i.mask { Kind::Mask } else { Kind::Picture }, apart: 0 });
    }

    pub fn push(&mut self, mut q: Quad) {
        let (r, c) = (q.rect, self.clip);
        if q.color[3] == 0 || r[2] <= 0.0 || r[3] <= 0.0 || r[0] >= c[2] || r[1] >= c[3] || r[0] + r[2] <= c[0] || r[1] + r[3] <= c[1] { return; }
        q.clip = c;
        self.quads.push(q);
    }
    pub fn rect(&mut self, rect: [f32; 4], radius: f32, color: [u8; 4]) { self.push(Quad { rect, clip: [0.0; 4], uv: [0.0; 4], color, radius, line: 0.0, kind: Kind::Rect, apart: 0 }); }
    pub fn outline(&mut self, rect: [f32; 4], radius: f32, line: f32, color: [u8; 4]) { self.push(Quad { rect, clip: [0.0; 4], uv: [0.0; 4], color, radius, line, kind: Kind::Rect, apart: 0 }); }
    pub fn shadow(&mut self, r: [f32; 4], radius: f32, blur: f32, color: [u8; 4]) { self.push(Quad { rect: [r[0] - blur, r[1] - blur, r[2] + blur * 2.0, r[3] + blur * 2.0], clip: [0.0; 4], uv: [0.0; 4], color, radius, line: blur, kind: Kind::Shadow, apart: 0 }); }

    /// The colour the frame begins with, in its first corner. None if there isn't one that covers it.
    pub(crate) fn first(&self) -> Option<[u8; 4]> {
        let q = self.quads.first().filter(|q| q.rect[0] <= 0.0 && q.rect[1] <= 0.0 && q.color[3] == 255)?;
        match q.kind {
            Kind::Rect if q.radius == 0.0 && q.line == 0.0 => Some(q.color),
            // Blue comes first in those.
            Kind::Apart => self.find(q.apart)?.data.get(..4).map(|d| [d[2], d[1], d[0], 255]),
            _ => None,
        }
    }
    /// Takes the corners off everything drawn so far. `which` of them: at the left and the right of the top, then of the bottom.
    pub(crate) fn round(&mut self, size: (f32, f32), radius: f32, which: [bool; 4]) {
        let (w, h) = size;
        let n = Corner::new(radius, w, h).reach.ceil();
        if n <= 0.0 { return; }
        for (i, _) in which.into_iter().enumerate().filter(|w| w.1) {
            let (x, y) = (if i % 2 == 0 { 0.0 } else { w - n }, if i < 2 { 0.0 } else { h - n });
            self.quads.push(Quad { rect: [0.0, 0.0, w, h], clip: [x, y, x + n, y + n], uv: [0.0; 4], color: [255; 4], radius, line: 0.0, kind: Kind::Cut, apart: 0 });
        }
    }

    pub fn line(&mut self, text: &str, s: Style) -> Rc<Line> {
        // Borrowing the key would need a second lookup type; names are short.
        let l = self.lines.entry((text.into(), s)).or_insert_with(|| { let mut glyphs = vec![]; let width = self.fonts.shape(text, s, &mut glyphs); glyphs.shrink_to_fit(); (Rc::new(Line { glyphs, width }), true) });
        l.1 = true;
        l.0.clone()
    }

    /// Draws a line with its baseline at `y`.
    pub fn text(&mut self, l: &Line, s: Style, x: f32, y: f32, color: [u8; 4]) {
        let y = y.round();
        for g in &l.glyphs {
            let gx = if self.fonts.whole { (x + g.x).round() } else { x + g.x };
            if gx > self.clip[2] { break; }
            // Four places within a pixel keep the spacing even.
            let part = ((gx - gx.floor()) * 4.0) as u8;
            let Some(p) = self.spot(g, s.size, part) else { continue };
            let k = p.scale;
            self.push(Quad { rect: [gx.floor() + p.left * k, y + g.y.round() - p.top * k, p.uv[2] * k, p.uv[3] * k], clip: [0.0; 4], uv: p.uv, color: if p.color { [255, 255, 255, color[3]] } else { color }, radius: 0.0, line: 0.0, kind: if p.color { Kind::Picture } else { Kind::Mask }, apart: 0 });
        }
    }

    fn spot(&mut self, g: &Glyph, size: i32, part: u8) -> Option<Spot> {
        if let Some(s) = self.spots.get(&(g.face, g.id, size, part)) { return *s; }
        let d = self.fonts.draw(g.face, g.id, size, part);
        let s = match d {
            None => None,
            Some(d) => {
                let to = if d.color { &mut self.pictures } else { &mut self.masks };
                let Some(uv) = to.add(d.w, d.h, &d.data) else { self.full = Some(d.color); return None };
                Some(Spot { uv, left: d.left as f32, top: d.top as f32, scale: d.scale, color: d.color })
            }
        };
        self.spots.insert((g.face, g.id, size, part), s);
        s
    }

    /// Draws the frame into premultiplied BGRA pixels, within `area` (x0, y0, x1, y1).
    pub fn draw(&self, out: &mut [u32], width: usize, area: [i32; 4]) {
        // Whatever is below something that covers all of it can't be seen. That saves most of the work while a film plays.
        let first = self.quads.iter().rposition(|q| self.hides(q, area)).unwrap_or(0);
        for (i, q) in self.quads.iter().enumerate().skip(first) { draw(self, q, self.quads.get(i + 1), out, width, area, false); }
    }
    /// The same at another size, for something that grows or shrinks. Its last step is `draw`, which is sharper.
    pub fn draw_moved(&self, out: &mut [u32], width: usize, area: [i32; 4], m: &Moved) { for (i, q) in self.quads.iter().enumerate() { draw(self, &m.quad(q), self.quads.get(i + 1).map(|q| m.quad(q)).as_ref(), out, width, area, true); } }
    fn hides(&self, q: &Quad, a: [i32; 4]) -> bool {
        if q.color[3] != 255 || q.line != 0.0 || !(q.kind == Kind::Rect || q.kind == Kind::Apart && self.find(q.apart).is_some_and(|p| p.apart.is_some_and(|a| a.solid))) { return false; }
        // The corners are missing, so it has to be clear of them on one side.
        let within = |x: f32, y: f32| a[0] as f32 >= (q.rect[0] + x).max(q.clip[0]) && a[2] as f32 <= (q.rect[0] + q.rect[2] - x).min(q.clip[2]) && a[1] as f32 >= (q.rect[1] + y).max(q.clip[1]) && a[3] as f32 <= (q.rect[1] + q.rect[3] - y).min(q.clip[3]);
        let r = Corner::new(q.radius, q.rect[2], q.rect[3]).reach;
        within(r, 0.0) || within(0.0, r)
    }
    fn find(&self, id: u32) -> Option<&Rc<Pixels>> { self.apart.iter().find(|p| p.id == id) }
}

/// A frame that's shown larger or smaller than it is. `scale` is around the point `from`, which stays where it is, and `ink` is how visible text and pictures are, and `all` everything.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Moved { pub scale: f32, pub from: (f32, f32), pub ink: f32, pub all: f32 }
impl Moved {
    pub(crate) fn quad(&self, q: &Quad) -> Quad {
        let (k, (x, y)) = (self.scale, self.from);
        let mut q = *q;
        q.rect = [x + (q.rect[0] - x) * k, y + (q.rect[1] - y) * k, q.rect[2] * k, q.rect[3] * k];
        q.clip = [x + (q.clip[0] - x) * k, y + (q.clip[1] - y) * k, x + (q.clip[2] - x) * k, y + (q.clip[3] - y) * k];
        (q.radius, q.line) = (q.radius * k, q.line * k);
        let on = if matches!(q.kind, Kind::Rect | Kind::Shadow) { self.all } else { self.ink * self.all };
        if on < 1.0 { q.color[3] = (q.color[3] as f32 * on) as u8; }
        q
    }
}

/// A colour scaled by coverage, 0 to 256, and what share of the old colour stays. `c` is premultiplied, 0 to 255.
#[inline(always)]
fn scaled(c: [u32; 4], a: u32) -> (u32, u32) {
    // Two channels at a time, with room between them.
    let (rb, ga) = (((c[0] | c[2] << 16) * a) >> 8 & 0xff00ff, ((c[1] | c[3] << 16) * a) & 0xff00ff00);
    let s = ga >> 24;
    (rb | ga, 256 - s - (s >> 7))
}
#[inline(always)]
fn mix(d: u32, (c, keep): (u32, u32)) -> u32 { c.wrapping_add(((d & 0xff00ff) * keep) >> 8 & 0xff00ff).wrapping_add(((d >> 8 & 0xff00ff) * keep) & 0xff00ff00) }
#[inline(always)]
fn over(dst: &mut u32, c: [u32; 4], a: u32) { *dst = mix(*dst, scaled(c, a)); }

/// A colour `f` of 256 parts on the way from one to another.
#[inline(always)]
fn between(a: u32, b: u32, f: u32) -> u32 {
    let g = 256 - f;
    (((a & 0xff00ff) * g + (b & 0xff00ff) * f) >> 8 & 0xff00ff) | (((a >> 8 & 0xff00ff) * g + (b >> 8 & 0xff00ff) * f) & 0xff00ff00)
}

/// One row of a picture that isn't in an atlas, from `x0` on. `a` is how much of it shows, up to 256.
fn stretch(p: &Pixels, q: &Quad, out: &mut [u32], x0: i32, py: f32, a: u32) {
    let (r, solid) = (q.rect, if p.apart.is_some_and(|a| a.solid) { 255 << 24 } else { 0 });
    let pixel = |row: &[u8], x: usize| row.get(x * 4..x * 4 + 4).map_or(0, |b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]) | solid);
    let put = |d: &mut u32, c: u32| if a == 256 && c >> 24 == 255 { *d = c; } else if c != 0 { over(d, [c & 255, c >> 8 & 255, c >> 16 & 255, c >> 24], a); };
    if r[2] == q.uv[2] && r[3] == q.uv[3] {
        let from = p.row((py - r[1]) as usize).get((x0 - r[0] as i32).max(0) as usize * 4..).unwrap_or_default().as_chunks::<4>().0;
        if a == 256 && solid != 0 { for (d, s) in out.iter_mut().zip(from) { *d = u32::from_ne_bytes(*s) | solid; } } else { for (d, s) in out.iter_mut().zip(from) { put(d, u32::from_ne_bytes(*s) | solid); } }
        return;
    }
    let (sx, sy) = (q.uv[2] / r[2], q.uv[3] / r[3]);
    let v = ((py - r[1]) * sy - 0.5).clamp(0.0, q.uv[3] - 1.0);
    let (up, down, fy) = (p.row(v as usize), p.row((v as usize + 1).min(p.h as usize - 1)), (v.fract() * 256.0) as u32);
    // A slope has one colour for the whole row.
    if p.w == 1 {
        let c = between(pixel(up, 0), pixel(down, 0), fy);
        if a == 256 && c >> 24 == 255 { out.fill(c); } else { for d in out { put(d, c); } }
        return;
    }
    for (i, d) in out.iter_mut().enumerate() {
        let u = ((x0 as f32 + i as f32 + 0.5 - r[0]) * sx - 0.5).clamp(0.0, q.uv[2] - 1.0);
        let (l, fx) = (u as usize, (u.fract() * 256.0) as u32);
        let n = (l + 1).min(p.w as usize - 1);
        put(d, between(between(pixel(up, l), pixel(up, n), fx), between(pixel(down, l), pixel(down, n), fx), fy));
    }
}

/// The shape of a rectangle's corners. Each takes up `reach` of both its edges, and is u^power + v^power = 1 between them.
#[derive(Clone, Copy)]
struct Corner { reach: f32, power: f32 }
impl Corner {
    /// Without enough room it's less smooth, and only then smaller. A half round end is a circle's.
    fn new(radius: f32, w: f32, h: f32) -> Self {
        let half = (w.min(h) / 2.0).max(0.0);
        let r = radius.min(half);
        let more = if r > 0.0 { design::get().smoothing.min(half / r - 1.0) } else { 0.0 };
        // Halfway round it's where the circle would be.
        Corner { reach: r * (1.0 + more), power: if more > 0.0 { -std::f32::consts::LN_2 / (-(1.0 - std::f32::consts::FRAC_1_SQRT_2) / (1.0 + more)).ln_1p() } else { 2.0 } }
    }
    /// Distance to the edge, less than 0 inside, from where the corner begins on both edges.
    #[inline]
    fn edge(&self, x: f32, y: f32) -> f32 {
        if x <= 0.0 || y <= 0.0 { return x.max(y) - self.reach; }
        if self.power == 2.0 { return (x * x + y * y).sqrt() - self.reach; }
        // How far out it is as the curve counts, and how fast that changes there. That's never faster than the distance.
        let most = x.max(y);
        let q = x.min(y) / most;
        let a = q.powf(self.power - 1.0);
        let sum = 1.0 + q * a;
        let root = sum.powf(1.0 / self.power);
        let (out, fast) = (most * root, root * (1.0 + a * a).sqrt() / sum);
        // Far inside there's no nearest edge to speak of, only a value that mustn't jump.
        (out - self.reach) / (1.0 + (fast - 1.0) * (2.0 * out / self.reach).min(1.0))
    }
    /// How far out a row `y` out can go before the curve counts more than `reach + d`. For an edge at most that near, or that far, it's a safe limit. Below 0 if it's past that all along.
    fn until(&self, y: f32, d: f32) -> f32 { let r = self.reach + d; if y <= 0.0 { r } else if y >= r { -1.0 } else { r * (1.0 - (y / r).powf(self.power)).powf(1.0 / self.power) } }
}
/// Whole rows, as x, y, width and height, that fill a rounded rectangle and don't reach out of it.
pub(crate) fn rows(r: [f32; 4], radius: f32) -> Vec<[i32; 4]> {
    // Scaling leaves places a hair beside whole numbers.
    let (up, down) = (|v: f32| (v - 0.01).ceil() as i32, |v: f32| (v + 0.01).floor() as i32);
    let (c, mut out) = (Corner::new(radius, r[2], r[3]), Vec::<[i32; 4]>::new());
    for y in up(r[1])..down(r[1] + r[3]) {
        let v = c.reach - (y as f32 + 0.5 - r[1]).min(r[1] + r[3] - y as f32 - 0.5);
        let inset = if v > 0.0 { c.reach - c.until(v, 0.0).max(0.0) } else { 0.0 };
        let (from, to) = (up(r[0] + inset), down(r[0] + r[2] - inset));
        match out.last_mut() { Some(l) if l[0] == from && l[2] == to - from => l[3] += 1, _ => if to > from { out.push([from, y, to - from, 1]); } }
    }
    out
}
/// Distance to the edge of a rounded rectangle.
#[inline]
fn edge(px: f32, py: f32, r: [f32; 4], c: Corner) -> f32 {
    let (hx, hy) = (r[2] / 2.0, r[3] / 2.0);
    c.edge((px - r[0] - hx).abs() - hx + c.reach, (py - r[1] - hy).abs() - hy + c.reach)
}

/// Where a rectangle that nothing shines through covers all of every pixel in a row.
fn hidden(q: &Quad, py: f32) -> (i32, i32) {
    let (r, c, reach) = (q.rect, q.clip, Corner::new(q.radius, q.rect[2], q.rect[3]).reach.max(1.0));
    let y = (py - r[1]).min(r[1] + r[3] - py);
    if y < 1.0 || py - 0.5 < c[1] || py + 0.5 > c[3] { return (0, 0); }
    let x = if y < reach { reach } else { 1.0 };
    ((r[0] + x).max(c[0]).ceil() as i32, (r[0] + r[2] - x).min(c[2]).floor() as i32)
}

/// `next` is what's drawn over it right away. `smooth` is for one that isn't at its own size.
fn draw(p: &Painter, q: &Quad, next: Option<&Quad>, out: &mut [u32], width: usize, area: [i32; 4], smooth: bool) {
    let (r, c) = (q.rect, q.clip);
    let x0 = (r[0].max(c[0]).floor() as i32).max(area[0]);
    let y0 = (r[1].max(c[1]).floor() as i32).max(area[1]);
    let x1 = ((r[0] + r[2]).min(c[2]).ceil() as i32).min(area[2]);
    let y1 = ((r[1] + r[3]).min(c[3]).ceil() as i32).min(area[3]);
    if x0 >= x1 { return; }
    let a = q.color[3] as u32;
    let pre = |v: u8| v as u32 * a / 255;
    let col = [pre(q.color[2]), pre(q.color[1]), pre(q.color[0]), a];
    // A shadow is as wide as its blur around what throws it.
    let i = if q.kind == Kind::Shadow { [r[0] + q.line, r[1] + q.line, r[2] - q.line * 2.0, r[3] - q.line * 2.0] } else { r };
    let corner = Corner::new(q.radius, i[2], i[3]);
    // What throws the shadow usually hides most of it.
    let over_it = next.filter(|n| q.kind == Kind::Shadow && n.kind == Kind::Rect && (n.color[3] == 255 || q.uv[0] == 1.0) && n.line == 0.0);
    // Something that shines through doesn't show it either. At the edge there's as much of it as there would be beside something solid.
    let thrower = over_it.filter(|n| n.color[3] < 255).map(|n| (n, Corner::new(n.radius, n.rect[2], n.rect[3])));
    for y in y0..y1 {
        let row = &mut out[y as usize * width..][..width];
        let py = y as f32 + 0.5;
        match q.kind {
            Kind::Rect => {
                let cover = |d: f32| { let k = (0.5 - d).clamp(0.0, 1.0); if q.line > 0.0 { k.min((d + q.line + 0.5).clamp(0.0, 1.0)) } else { k } };
                // Only near the ends does a row need the exact sum, and before them there's nothing. Between them it's the same all along.
                let v = (py - r[1] - r[3] / 2.0).abs() - r[3] / 2.0 + corner.reach;
                let near = if v > 0.0 { corner.reach - corner.until(v, -0.5 - q.line).max(0.0) } else { 0.5 + q.line };
                let none = if v > 0.0 { corner.reach - corner.until(v, 0.5) } else { 0.0 };
                let mid = (cover(v - corner.reach) * 256.0) as u32;
                let (from, to) = (x0.max((r[0] + none - 1.0).floor() as i32), x1.min((r[0] + r[2] - none + 1.0).ceil() as i32));
                let (ia, ib) = ((r[0] + near).ceil() as i32, (r[0] + r[2] - near).floor() as i32);
                let mut x = from;
                while x < to {
                    if x >= ia && x < ib {
                        let end = ib.min(to);
                        let part = &mut row[x as usize..end as usize];
                        if mid == 256 && a == 255 { part.fill(col[0] | col[1] << 8 | col[2] << 16 | 255 << 24); } else if mid > 0 { let m = scaled(col, mid); for d in part { *d = mix(*d, m); } }
                        x = end;
                        continue;
                    }
                    let k = (cover(edge(x as f32 + 0.5, py, r, corner)) * 256.0) as u32;
                    if k > 0 { over(&mut row[x as usize], col, k); }
                    x += 1;
                }
            }
            Kind::Cut => for x in x0..x1 {
                let k = ((0.5 - edge(x as f32 + 0.5, py, r, corner)).clamp(0.0, 1.0) * 256.0).round() as u32;
                if k < 256 { let d = &mut row[x as usize]; *d = ((*d & 0xff00ff) * k) >> 8 & 0xff00ff | ((*d >> 8 & 0xff00ff) * k) & 0xff00ff00; }
            },
            Kind::Shadow => {
                let beside = thrower.filter(|(n, _)| py > n.rect[1] - 1.0 && py < n.rect[1] + n.rect[3] + 1.0);
                let part = |x: i32| { let k = (0.5 - edge(x as f32 + 0.5, py, i, corner) / q.line * 0.5).clamp(0.0, 1.0); k * k * (3.0 - 2.0 * k) * 256.0 };
                let cover = |x: i32| part(x) as u32;
                // Between the corners a row is as far from the edge all along.
                let deep = i[3] / 2.0 - (py - i[1] - i[3] / 2.0).abs();
                let near = if deep < corner.reach { corner.reach } else { deep.min(q.line) };
                let (ia, ib) = if i[2] / 2.0 - near > 1.0 { ((i[0] + near).ceil() as i32, (i[0] + i[2] - near).floor() as i32) } else { (0, 0) };
                let (ha, hb) = over_it.map_or((x1, x1), |n| hidden(n, py));
                let (ha, hb) = if ha < hb { (ha.clamp(x0, x1), hb.clamp(x0, x1)) } else { (x1, x1) };
                for (from, to) in [(x0, ha), (hb, x1)] {
                    if let Some((n, c)) = beside {
                        for x in from..to {
                            let on = (0.5 - edge(x as f32 + 0.5, py, n.rect, c)).clamp(0.0, 1.0);
                            let k = (part(x) * (1.0 - on) / (1.0 - on * n.color[3] as f32 / 255.0)) as u32;
                            if k > 0 { over(&mut row[x as usize], col, k); }
                        }
                        continue;
                    }
                    let (a, b) = (ia.clamp(from, to), ib.clamp(from, to));
                    for x in (from..a).chain(b.max(a)..to) { let k = cover(x); if k > 0 { over(&mut row[x as usize], col, k); } }
                    if a < b { let k = cover(a); if k > 0 { let m = scaled(col, k); for d in &mut row[a as usize..b as usize] { *d = mix(*d, m); } } }
                }
            }
            Kind::Apart => if let Some(i) = p.find(q.apart) { stretch(i, q, &mut row[x0 as usize..x1 as usize], x0, py, a + (a >> 7)); },
            // Between the pixels of a glyph or an icon, and with nothing around it. It moves by less than a pixel then.
            Kind::Mask | Kind::Picture if smooth => {
                let t = if q.kind == Kind::Mask { &p.masks } else { &p.pictures };
                let (w, h, n) = (q.uv[2] as usize, q.uv[3] as i32, t.bytes);
                let line = |y: i32| if (0..h).contains(&y) { &t.data[((q.uv[1] as usize + y as usize) * t.size as usize + q.uv[0] as usize) * n..][..w * n] } else { &[] };
                let v = (py - r[1]) * q.uv[3] / r[3] - 0.5;
                let (up, down, fy) = (line(v.floor() as i32), line(v.floor() as i32 + 1), ((v - v.floor()) * 256.0) as u32);
                let step = q.uv[2] / r[2];
                for x in x0..x1 {
                    let u = (x as f32 + 0.5 - r[0]) * step - 0.5;
                    // Before the first one it's -1, which is none of them either.
                    let (l, fx) = (u.floor() as i32 as usize, ((u - u.floor()) * 256.0) as u32);
                    let m = l.wrapping_add(1);
                    if q.kind == Kind::Mask {
                        let at = |s: &[u8], i: usize| s.get(i).map_or(0, |b| *b as u32);
                        let m = between(between(at(up, l), at(up, m), fx), between(at(down, l), at(down, m), fx), fy);
                        if m > 0 { over(&mut row[x as usize], col, m + (m >> 7)); }
                    } else {
                        let at = |s: &[u8], i: usize| s.as_chunks::<4>().0.get(i).map_or(0, |b| u32::from_ne_bytes(*b));
                        let c = between(between(at(up, l), at(up, m), fx), between(at(down, l), at(down, m), fx), fy);
                        if c > 0 { over(&mut row[x as usize], [c & 255, c >> 8 & 255, c >> 16 & 255, c >> 24], a + (a >> 7)); }
                    }
                }
            }
            Kind::Mask | Kind::Picture => {
                let (sx, sy) = (q.uv[2] / r[2], q.uv[3] / r[3]);
                let v = (q.uv[1] + ((py - r[1]) * sy).clamp(0.0, q.uv[3] - 1.0)) as usize;
                let t = if q.kind == Kind::Mask { &p.masks } else { &p.pictures };
                for x in x0..x1 {
                    let u = (q.uv[0] + ((x as f32 + 0.5 - r[0]) * sx).clamp(0.0, q.uv[2] - 1.0)) as usize;
                    let at = (v * t.size as usize + u) * t.bytes;
                    if q.kind == Kind::Mask { let m = t.data[at] as u32; if m > 0 { over(&mut row[x as usize], col, m + (m >> 7)); } }
                    else { let s = &t.data[at..at + 4]; if s[3] > 0 { over(&mut row[x as usize], [s[0] as u32, s[1] as u32, s[2] as u32, s[3] as u32], a + (a >> 7)); } }
                }
            }
        }
    }
}

#[cfg(test)]
mod blend_tests {
    use super::*;
    #[test]
    fn a_slope_is_what_it_would_be_if_it_were_wider() {
        let colours: Vec<[u8; 4]> = (0..7u8).map(|i| [i * 9, 200 - i * 20, 77, if i % 3 == 1 { 120 } else { 255 }]).collect();
        let of = |w: u32| Pixels::apart(1, w, 7, colours.iter().flat_map(|c| c.repeat(w as usize)).collect());
        let (one, more) = (of(1), of(3));
        for y in 0..40 { for a in [256, 90] {
            let draw = |p: &Pixels| { let mut out = vec![0xff30_4050u32; 20]; let q = Quad { rect: [2.0, 1.0, 20.0, 40.0], clip: [0.0; 4], uv: [0.0, 0.0, p.w as f32, 7.0], color: [255; 4], radius: 0.0, line: 0.0, kind: Kind::Apart, apart: 1 }; stretch(p, &q, &mut out, 2, y as f32 + 1.5, a); out };
            assert_eq!(draw(&one), draw(&more), "{y} {a}");
        } }
    }
    #[test]
    fn mixing_two_channels_at_once_changes_nothing() {
        let slow = |d: u32, c: [u32; 4], a: u32| {
            let inv = 256 - ((c[3] * a) >> 8) - (((c[3] * a) >> 8) >> 7);
            (0..4).map(|s| (((c[s] * a) >> 8) + (((d >> (s * 8)) & 255) * inv >> 8)).min(255) << (s * 8)).sum::<u32>()
        };
        for alpha in 0..=255u32 { for a in (0..=256).step_by(4) { for v in [0, 1, 127, 128, 200, 255u32] {
            let (c, d) = ([alpha, alpha / 2, alpha * v / 255, alpha], v | (255 - v) << 8 | v / 2 << 16 | 255 << 24);
            let mut fast = d;
            over(&mut fast, c, a);
            assert_eq!(fast, slow(d, c, a), "{c:?} {a} {d:x}");
        } } }
    }
    #[test]
    fn a_shadow_is_even_between_its_corners() { for (radius, blur) in [(9.0, 12.0), (2.0, 6.0), (9.0, 4.0)] {
        let q = Quad { rect: [14.5 - blur, 13.0 - blur, 66.0 + blur * 2.0, 36.0 + blur * 2.0], clip: [0.0, 0.0, 100.0, 64.0], uv: [0.0; 4], color: [0, 0, 0, 200], radius, line: blur, kind: Kind::Shadow, apart: 0 };
        let p = Painter::new("Sans");
        let mut v = vec![u32::MAX; 6400];
        draw(&p, &q, None, &mut v, 100, [0, 0, 100, 64], false);
        let i = [14.5, 13.0, 66.0, 36.0];
        for y in 1..61 { for x in 3..92 {
            let k = (0.5 - edge(x as f32 + 0.5, y as f32 + 0.5, i, Corner::new(radius, i[2], i[3])) / blur * 0.5).clamp(0.0, 1.0);
            let mut want = u32::MAX;
            over(&mut want, [0, 0, 0, 200], (k * k * (3.0 - 2.0 * k) * 256.0) as u32);
            let inside = (x as f32) >= q.rect[0].floor() && (x as f32) < (q.rect[0] + q.rect[2]).ceil() && (y as f32) >= q.rect[1].floor() && (y as f32) < (q.rect[1] + q.rect[3]).ceil();
            assert!((if inside { want & 255 } else { 255 }).abs_diff(v[y * 100 + x] & 255) <= 1, "{radius} {blur} {x},{y}");
        } }
        }
    }
}

#[cfg(test)]
mod shadow_tests {
    use super::*;
    #[test]
    fn what_hides_a_shadow_looks_the_same_over_it() {
        let mut p = Painter::new("Sans");
        for (radius, alpha, moved) in [(16.0, 255, false), (16.0, 200, false), (0.0, 255, false), (50.0, 255, true), (16.0, 255, true)] {
            p.begin(200.0, 160.0);
            p.clip = [0.0, 0.0, 170.0, 130.0];
            p.shadow([30.0, 36.0, 120.0, 100.0], radius, 20.0, [0, 0, 0, 102]);
            p.rect([30.0, 30.0, 120.0, 100.0], radius, [90, 80, 70, alpha]);
            let m = if moved { Moved { scale: 0.97, from: (150.0, 30.0), ink: 1.0, all: 1.0 } } else { Moved { scale: 1.0, from: (0.0, 0.0), ink: 1.0, all: 1.0 } };
            let (mut quick, mut slow) = (vec![u32::MAX; 32000], vec![u32::MAX; 32000]);
            let area = [0, 0, 200, 160];
            p.draw_moved(&mut quick, 200, area, &m);
            for q in &p.quads { draw(&p, &m.quad(q), None, &mut slow, 200, area, true); }
            assert!(quick == slow, "{radius} {alpha} {moved}");
        }
    }
    #[test]
    fn a_shadow_can_end_where_its_thrower_begins() {
        let with = |ground: Option<u8>, scale: f32| {
            let mut p = Painter::new("Sans");
            p.begin(200.0, 160.0);
            p.shadow([30.0, 36.0, 120.0, 100.0], 16.0, 20.0, [0, 0, 0, 102]);
            if ground.is_some() { p.quads[0].uv[0] = 1.0; }
            // White, so it can be told from the shadow.
            p.rect([30.0, 30.0, 120.0, 100.0], 16.0, [255; 4]);
            if let Some(a) = ground { p.quads[1].color[3] = a; }
            let mut out = vec![0u32; 32000];
            p.draw_moved(&mut out, 200, [0, 0, 200, 160], &Moved { scale, from: (30.0, 30.0), ink: 1.0, all: 1.0 });
            out
        };
        for scale in [1.0, 0.953] {
            let (solid, r) = (with(None, scale), [30.0, 30.0, 120.0 * scale, 100.0 * scale]);
            // With all of its ground there it's the same as without this.
            assert!(with(Some(255), scale) == solid);
            for ground in [0u8, 69, 128, 254] { for (i, v) in with(Some(ground), scale).into_iter().enumerate() {
                let on = (0.5 - edge((i % 200) as f32 + 0.5, (i / 200) as f32 + 0.5, r, Corner::new(16.0 * scale, r[2], r[3]))).clamp(0.0, 1.0);
                // As much of either as next to a solid one, and never brighter than there's of it.
                let (alpha, white) = ((v >> 24) as f32, (v & 255) as f32);
                let (share, shadow) = (on * ground as f32, (solid[i] >> 24) as f32 - on * 255.0);
                assert!((white - share).abs() < 3.0 && (alpha - share - shadow).abs() < 4.0 && white <= alpha, "{ground} {scale} at {},{}: {alpha} {white}, not {} {share}", i % 200, i / 200, share + shadow);
            } }
        }
    }
}

#[cfg(test)]
mod corner_tests {
    use super::*;
    const SIZE: usize = 160;
    fn quad(rect: [f32; 4], radius: f32, line: f32) -> Quad { Quad { rect, clip: [0.0, 0.0, SIZE as f32, SIZE as f32], uv: [0.0; 4], color: [255; 4], radius, line, kind: Kind::Rect, apart: 0 } }
    fn drawn(q: &Quad) -> Vec<f64> { let mut v = vec![0; SIZE * SIZE]; draw(&Painter::new("Sans"), q, None, &mut v, SIZE, [0, 0, SIZE as i32, SIZE as i32], false); v.iter().map(|c| (c >> 24) as f64 / 255.0).collect() }
    /// The formula of the design language, by itself.
    fn inside(x: f64, y: f64, r: [f64; 4], radius: f64, smooth: f64) -> bool {
        let e = (1.0 + smooth) * radius;
        let p = 2f64.ln() / -(1.0 - 0.29289 / (1.0 + smooth)).ln();
        let of = |a: f64, from: f64, len: f64| { let a = (a - from).min(from + len - a); (a >= 0.0).then(|| ((e - a) / e).max(0.0)) };
        matches!((of(x, r[0], r[2]), of(y, r[1], r[3])), (Some(u), Some(v)) if u.powf(p) + v.powf(p) <= 1.0)
    }
    /// How much of each pixel is inside.
    fn exact(r: [f32; 4], radius: f64, smooth: f64) -> Vec<f64> {
        const N: usize = 12;
        let r = r.map(f64::from);
        (0..SIZE * SIZE).map(|i| (0..N * N).filter(|n| inside((i % SIZE) as f64 + (0.5 + (n % N) as f64) / N as f64, (i / SIZE) as f64 + (0.5 + (n / N) as f64) / N as f64, r, radius, smooth)).count() as f64 / (N * N) as f64).collect()
    }
    fn most(a: &[f64], b: &[f64]) -> f64 { a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max) }

    #[test]
    fn corners_are_the_superellipse_everywhere() {
        // Antialiasing by distance is off by this much at most, at a circle as well.
        const FINE: f64 = 0.09;
        for (r, radius) in [([8.0, 8.0, 140.0, 130.0], 16.0), ([8.0, 8.0, 140.0, 130.0], 32.0), ([3.25, 5.5, 120.0, 90.0], 20.0), ([8.0, 8.0, 100.0, 34.0], 10.0)] {
            assert!(most(&drawn(&quad(r, radius, 0.0)), &exact(r, radius as f64, 0.45)) < FINE, "{r:?} {radius}");
        }
        // A circle's corner isn't it.
        let r = [8.0, 8.0, 140.0, 130.0];
        assert!(most(&drawn(&quad(r, 32.0, 0.0)), &exact(r, 32.0, 0.0)) > 0.4);
        // Less room: 12 of 30 leaves 0.25 for smoothing. None at all leaves a half round end, and never more than that.
        let r = [8.0, 8.0, 100.0, 30.0];
        assert!(most(&drawn(&quad(r, 12.0, 0.0)), &exact(r, 12.0, 0.25)) < FINE);
        for radius in [15.0, 40.0, 999.0] { assert!(most(&drawn(&quad(r, radius, 0.0)), &exact(r, 15.0, 0.0)) < FINE, "{radius}"); }
    }

    #[test]
    fn corners_are_as_smooth_as_asked() {
        const FINE: f64 = 0.09;
        let r = [8.0, 8.0, 140.0, 130.0];
        let mut p = Painter::new("Sans");
        for smooth in [0.0, 0.45, 1.0] {
            design::set(design::Design { smoothing: smooth, ..Default::default() });
            for radius in [8.0f32, 16.0, 32.0] { assert!(most(&drawn(&quad(r, radius, 0.0)), &exact(r, radius as f64, smooth as f64)) < FINE, "{smooth} {radius}"); }
            // What's on screen doesn't count any more.
            let before = p.epoch;
            for _ in 0..2 { p.begin(9.0, 9.0); assert_eq!(p.epoch, before + 1); }
        }
        design::set(design::Design { smoothing: 0.0, ..Default::default() });
        let c = Corner::new(16.0, 140.0, 130.0);
        assert_eq!((c.reach, c.power, c.edge(3.0, 4.0)), (16.0, 2.0, 5.0 - 16.0));
        design::set(Default::default());
    }

    #[test]
    fn rows_fill_a_shape_and_stay_in_it() {
        for (r, radius) in [([8.0, 8.0, 140.0, 130.0], 16.0f32), ([8.0, 9.4, 126.9, 121.7], 15.04), ([8.0, 8.0, 40.0, 24.0], 99.0), ([8.0, 8.0, 40.0, 24.0], 0.0)] {
            let mut on = vec![0u8; SIZE * SIZE];
            for [x, y, w, h] in rows(r, radius) { for y in y..y + h { for x in x..x + w { on[y as usize * SIZE + x as usize] += 1; } } }
            // Nothing twice, less than half a pixel out where it's round, and no more than a pixel missing.
            for (i, n) in on.iter().enumerate() {
                let d = edge((i % SIZE) as f32 + 0.5, (i / SIZE) as f32 + 0.5, r, Corner::new(radius, r[2], r[3]));
                assert!(if *n == 1 { d < 0.0 } else { *n == 0 && d > -1.5 }, "{r:?} {radius}: {n} at {d}");
            }
        }
        assert_eq!(rows([40.0, 40.0, 270.0, 464.0], 0.0), [[40, 40, 270, 464]]);
        assert!(rows([40.0, 40.0, 270.0, 464.0], 16.0).len() < 40 && rows([5.0, 5.0, 0.5, 0.5], 1.0).is_empty());
    }

    #[test]
    fn an_outline_is_as_wide_all_round() {
        for smooth in [0.0, 0.45, 1.0] { design::set(design::Design { smoothing: smooth, ..Default::default() }); for (radius, line) in [(16.0f32, 1.0f32), (32.0, 2.0), (40.0, 12.0)] {
            let (r, c) = ([5.0, 5.0, 150.0, 150.0], Corner::new(radius, 150.0, 150.0));
            let v = drawn(&quad(r, radius, line));
            // Its inner edge is as far from the outer one as it's wide, all along.
            for i in 0..=400 {
                let u = i as f32 / 400.0 * c.reach;
                let (x, y) = (5.0 + c.reach - u, 5.0 + c.reach - c.until(u, 0.0).max(0.0));
                let (gx, gy) = ((u / c.reach).powf(c.power - 1.0), (c.until(u, 0.0).max(0.0) / c.reach).powf(c.power - 1.0));
                let n = gx.hypot(gy);
                let d = edge(x + gx / n * line, y + gy / n * line, r, c) + line;
                assert!(d.abs() < if smooth > 0.5 { 0.2 } else { 0.12 }, "{radius} {line}: {d}");
            }
            // Nor does it reach out of the shape.
            let fill = drawn(&quad(r, radius, 0.0));
            assert!(v.iter().zip(&fill).all(|(o, f)| *o <= f + 0.005));
        } }
        design::set(Default::default());
    }

    #[test]
    fn rows_are_the_same_as_pixel_by_pixel() {
        for (r, radius) in [([8.0, 8.0, 140.0, 130.0], 32.0), ([3.3, 5.6, 20.4, 90.1], 10.0), ([10.0, 10.0, 24.0, 24.0], 12.0), ([10.5, 10.5, 60.0, 1.0], 0.0), ([10.0, 10.0, 3.0, 3.0], 1.5)] { for line in [0.0, 1.0, 1.9, 12.0] {
            let (q, c) = (quad(r, radius, line), Corner::new(radius, r[2], r[3]));
            let v = drawn(&q);
            for (i, got) in v.iter().enumerate() {
                let (x, y) = (i % SIZE, i / SIZE);
                let d = edge(x as f32 + 0.5, y as f32 + 0.5, r, c);
                let on = (x as f32) < r[0] + r[2] && (x + 1) as f32 > r[0] && (y as f32) < r[1] + r[3] && (y + 1) as f32 > r[1];
                let k = if on { (0.5 - d).clamp(0.0, 1.0).min(if line > 0.0 { (d + line + 0.5).clamp(0.0, 1.0) } else { 1.0 }) } else { 0.0 };
                assert!((k as f64 - got).abs() < 0.02, "{r:?} {radius} {line} at {x},{y}: {got} for {k}");
            }
        } }
    }

    #[test]
    fn a_frame_at_its_own_size_is_the_same_and_a_smaller_one_stays_at_its_corner() {
        let mut p = Painter::new("Sans");
        p.begin(SIZE as f32, SIZE as f32);
        p.rect([20.0, 20.0, 100.0, 100.0], 16.0, [40, 40, 40, 255]);
        let s = Style { size: 14 * 64, bold: false, mono: false };
        let l = p.line("Menu 菜单", s);
        p.text(&l, s, 30.0, 60.0, [255; 4]);
        let area = [0, 0, SIZE as i32, SIZE as i32];
        let show = |m: Option<Moved>| { let mut v = vec![0u32; SIZE * SIZE]; match m { Some(m) => p.draw_moved(&mut v, SIZE, area, &m), None => p.draw(&mut v, SIZE, area) } v };
        assert!(show(Some(Moved { scale: 1.0, from: (20.0, 20.0), ink: 1.0, all: 1.0 })) == show(None));
        let box_of = |v: &[u32]| { let on = |i: &usize| v[*i] >> 24 > 127; let i: Vec<_> = (0..v.len()).filter(on).collect(); let x = i.iter().map(|i| i % SIZE); (x.clone().min().unwrap(), i[0] / SIZE, x.max().unwrap() + 1, i[i.len() - 1] / SIZE + 1) };
        for (from, want) in [((20.0, 20.0), (20, 20, 114, 114)), ((120.0, 20.0), (26, 20, 120, 114)), ((20.0, 120.0), (20, 26, 114, 120))] { assert_eq!(box_of(&show(Some(Moved { scale: 0.94, from, ink: 0.4, all: 1.0 }))), want); }
        let bright = |ink: f32| show(Some(Moved { scale: 0.96, from: (20.0, 20.0), ink, all: 1.0 })).iter().map(|c| c & 255).max().unwrap();
        assert!(bright(0.0) == 40 && bright(0.4) > 80 && bright(0.4) < 150 && bright(1.0) > 200);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_come_off_whatever_is_there() {
        let mut p = Painter::new("sans-serif");
        p.begin(60.0, 40.0);
        p.rect([0.0, 0.0, 60.0, 40.0], 0.0, [255, 0, 0, 255]);
        p.rect([0.0, 0.0, 30.0, 40.0], 0.0, [0, 0, 255, 128]);
        let full = |p: &Painter| { let mut v = vec![0u32; 2400]; p.draw(&mut v, 60, [0, 0, 60, 40]); v };
        let was = full(&p);
        p.round((60.0, 40.0), 16.0, [true, true, false, true]);
        assert_eq!(p.quads.len(), 5);
        let now = full(&p);
        let at = |v: &[u32], x: usize, y: usize| v[y * 60 + x];
        assert_eq!([at(&now, 0, 0), at(&now, 59, 0), at(&now, 59, 39)], [0; 3]);
        for (x, y) in [(0, 39), (30, 0), (20, 20), (59, 20), (0, 20)] { assert_eq!(at(&now, x, y), at(&was, x, y), "{x} {y}"); }
        // Between, every channel is a part of what it was, and nothing gets brighter.
        assert!(now.iter().zip(&was).all(|(n, w)| (0..4).all(|c| (n >> (c * 8)) & 255 <= (w >> (c * 8)) & 255)));
        assert!(now.iter().any(|n| (1..255).contains(&(n >> 24))));
        // Again over only a part of it comes to the same.
        let mut part = now.clone();
        for y in 0..12 { part[y * 60..y * 60 + 20].fill(0); }
        p.draw(&mut part, 60, [0, 0, 20, 12]);
        assert!(part == now);
    }
    #[test]
    fn pictures_apart() {
        let px = |v: &[u32]| v.iter().flat_map(|v| v.to_ne_bytes()).collect::<Vec<u8>>();
        let (a, b) = (0xff000000u32, 0xff00ff00u32);
        let solid = Pixels::apart(7, 2, 1, px(&[a, b]));
        assert!(solid.apart.unwrap().solid && !Pixels::apart(8, 2, 1, px(&[a, 0x80000000])).apart.unwrap().solid);
        let q = |w: f32| Quad { rect: [0.0, 0.0, w, 1.0], uv: [0.0, 0.0, 2.0, 1.0], clip: [0.0, 0.0, 99.0, 99.0], color: [255; 4], radius: 0.0, line: 0.0, kind: Kind::Apart, apart: 7 };
        let row = |w: f32| { let mut out = vec![0u32; w as usize]; stretch(&solid, &q(w), &mut out, 0, 0.5, 256); out };
        assert_eq!(row(2.0), [a, b]);
        // Enlarged it goes over from one to the other.
        let v = row(8.0);
        assert!(v[0] == a && v[7] >> 8 & 255 >= 254 && v.is_sorted() && v[4] != a && v[3] != b, "{v:x?}");
        // One that's shorter than it says draws nothing rather than fail.
        let short = Pixels { data: vec![0; 3].into(), ..Pixels::apart(9, 2, 1, px(&[a, b])) };
        stretch(&short, &q(2.0), &mut [0; 2], 0, 0.5, 256);
        assert_eq!(between(0x10203040, 0x10203040, 77), 0x10203040);
    }
}
