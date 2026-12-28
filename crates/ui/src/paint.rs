//! What a frame is made of, and drawing it without a GPU. The shader does the same sums.

use std::collections::HashMap;
use std::rc::Rc;

use crate::font::{Fonts, Glyph, Style};

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u32)]
pub enum Kind { /** A rounded rectangle, or its outline when `line` isn't 0. */ Rect, /** Soft edge `line` wide. */ Shadow, /** Coverage from the mask atlas. */ Mask, /** Colours from the picture atlas. */ Picture, /** A picture that isn't in an atlas, scaled smoothly. */ Apart }

/// One rectangle on screen, in pixels. Laid out as the vertex shader reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Quad { pub rect: [f32; 4], /** x0, y0, x1, y1. */ pub clip: [f32; 4], /** Place in the atlas. */ pub uv: [f32; 4], /** RGBA, not premultiplied. */ pub color: [u8; 4], pub radius: f32, pub line: f32, pub kind: Kind, /** Which picture, if it's one that isn't in an atlas. */ pub apart: u32 }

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

pub(crate) struct Fit { pub text: Box<str>, pub lines: Rc<[Rc<Line>]>, pub used: bool }

pub struct Painter {
    pub quads: Vec<Quad>,
    pub fonts: Fonts,
    pub masks: Atlas,
    pub pictures: Atlas,
    pub clip: [f32; 4],
    /// This frame's pictures that aren't in an atlas.
    pub apart: Vec<Rc<Pixels>>,
    spots: HashMap<(u16, u32, i32, u8), Option<Spot>>,
    lines: HashMap<(Box<str>, Style), (Rc<Line>, bool)>,
    /// Text already cut to its room, by a hash of what it depends on.
    pub(crate) fits: HashMap<u64, Fit>,
    shown: HashMap<u32, Option<[f32; 4]>>,
    /// Changes when a place in an atlas may mean something else than before.
    pub epoch: u32,
    /// How often the atlas ran out in a row, and which one it was.
    full: Option<bool>, tight: [u8; 2],
}

impl Painter {
    pub fn new(family: &str) -> Self { Painter { quads: vec![], fonts: Fonts::new(family), masks: Atlas::new(512, 1), pictures: Atlas::new(512, 4), clip: [0.0; 4], apart: vec![], spots: HashMap::new(), lines: HashMap::new(), fits: HashMap::new(), epoch: 0, shown: HashMap::new(), full: None, tight: [0; 2] } }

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
            let gx = x + g.x;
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
        for q in &self.quads[first..] { draw(self, q, out, width, area); }
    }
    fn hides(&self, q: &Quad, a: [i32; 4]) -> bool {
        if q.color[3] != 255 || q.line != 0.0 || !(q.kind == Kind::Rect || q.kind == Kind::Apart && self.find(q.apart).is_some_and(|p| p.apart.is_some_and(|a| a.solid))) { return false; }
        // The corners are missing, so it has to be clear of them on one side.
        let within = |x: f32, y: f32| a[0] as f32 >= (q.rect[0] + x).max(q.clip[0]) && a[2] as f32 <= (q.rect[0] + q.rect[2] - x).min(q.clip[2]) && a[1] as f32 >= (q.rect[1] + y).max(q.clip[1]) && a[3] as f32 <= (q.rect[1] + q.rect[3] - y).min(q.clip[3]);
        within(q.radius, 0.0) || within(0.0, q.radius)
    }
    fn find(&self, id: u32) -> Option<&Rc<Pixels>> { self.apart.iter().find(|p| p.id == id) }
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

/// Distance to the edge of a rounded rectangle, less than 0 inside.
#[inline]
fn edge(px: f32, py: f32, r: [f32; 4], radius: f32) -> f32 {
    let (hx, hy) = (r[2] / 2.0, r[3] / 2.0);
    let (x, y) = ((px - r[0] - hx).abs() - hx + radius, (py - r[1] - hy).abs() - hy + radius);
    let (a, b) = (x.max(0.0), y.max(0.0));
    (a * a + b * b).sqrt() + x.max(y).min(0.0) - radius
}

fn draw(p: &Painter, q: &Quad, out: &mut [u32], width: usize, area: [i32; 4]) {
    let (r, c) = (q.rect, q.clip);
    let x0 = (r[0].max(c[0]).floor() as i32).max(area[0]);
    let y0 = (r[1].max(c[1]).floor() as i32).max(area[1]);
    let x1 = ((r[0] + r[2]).min(c[2]).ceil() as i32).min(area[2]);
    let y1 = ((r[1] + r[3]).min(c[3]).ceil() as i32).min(area[3]);
    if x0 >= x1 { return; }
    let a = q.color[3] as u32;
    let pre = |v: u8| v as u32 * a / 255;
    let col = [pre(q.color[2]), pre(q.color[1]), pre(q.color[0]), a];
    let radius = q.radius.min(r[2] / 2.0).min(r[3] / 2.0);
    for y in y0..y1 {
        let row = &mut out[y as usize * width..][..width];
        let py = y as f32 + 0.5;
        match q.kind {
            Kind::Rect => {
                // Only the ends of a row need the exact sum.
                let near = radius.max(q.line) + 1.0;
                let plain = py - r[1] > near && r[1] + r[3] - py > near;
                let (ia, ib) = if plain || (radius == 0.0 && q.line == 0.0 && r[1].fract() == 0.0 && r[3].fract() == 0.0) { ((r[0] + if plain { 1.0 + q.line } else { 0.0 }).ceil() as i32, (r[0] + r[2] - if plain { 1.0 + q.line } else { 0.0 }).floor() as i32) } else { ((r[0] + near).ceil() as i32, if q.line == 0.0 && py - r[1] > 1.0 && r[1] + r[3] - py > 1.0 { (r[0] + r[2] - near).floor() as i32 } else { i32::MIN }) };
                let mut x = x0;
                while x < x1 {
                    if x >= ia && x < ib {
                        let end = ib.min(x1);
                        if q.line == 0.0 { if a == 255 { row[x as usize..end as usize].fill(col[0] | col[1] << 8 | col[2] << 16 | 255 << 24); } else { let m = scaled(col, 256); for d in &mut row[x as usize..end as usize] { *d = mix(*d, m); } } }
                        x = end;
                        continue;
                    }
                    let d = edge(x as f32 + 0.5, py, r, radius);
                    let mut k = (0.5 - d).clamp(0.0, 1.0);
                    if q.line > 0.0 { k = k.min((d + q.line + 0.5).clamp(0.0, 1.0)); }
                    if k > 0.0 { over(&mut row[x as usize], col, (k * 256.0) as u32); }
                    x += 1;
                }
            }
            Kind::Shadow => {
                let i = [r[0] + q.line, r[1] + q.line, r[2] - q.line * 2.0, r[3] - q.line * 2.0];
                let cover = |x: i32| { let k = (0.5 - edge(x as f32 + 0.5, py, i, q.radius) / q.line * 0.5).clamp(0.0, 1.0); (k * k * (3.0 - 2.0 * k) * 256.0) as u32 };
                // Between the corners a row is as far from the edge all along.
                let (mid, half) = (i[0] + i[2] / 2.0, i[2] / 2.0 - q.radius + ((py - i[1] - i[3] / 2.0).abs() - i[3] / 2.0 + q.radius).min(0.0));
                let (ia, ib) = if half > 1.0 { ((mid - half).ceil() as i32, (mid + half).floor() as i32) } else { (0, 0) };
                let (ia, ib) = (ia.clamp(x0, x1), ib.clamp(x0, x1));
                for x in (x0..ia).chain(ib.max(ia)..x1) { let k = cover(x); if k > 0 { over(&mut row[x as usize], col, k); } }
                if ia < ib { let k = cover(ia); if k > 0 { let m = scaled(col, k); for d in &mut row[ia as usize..ib as usize] { *d = mix(*d, m); } } }
            }
            Kind::Apart => if let Some(i) = p.find(q.apart) { stretch(i, q, &mut row[x0 as usize..x1 as usize], x0, py, a + (a >> 7)); },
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
    fn a_shadow_is_even_between_its_corners() {
        let q = Quad { rect: [2.5, 1.0, 90.0, 60.0], clip: [0.0, 0.0, 100.0, 64.0], uv: [0.0; 4], color: [0, 0, 0, 200], radius: 9.0, line: 12.0, kind: Kind::Shadow, apart: 0 };
        let p = Painter::new("Sans");
        let mut v = vec![u32::MAX; 6400];
        draw(&p, &q, &mut v, 100, [0, 0, 100, 64]);
        let i = [14.5, 13.0, 66.0, 36.0];
        for y in 1..61 { for x in 3..92 {
            let k = (0.5 - edge(x as f32 + 0.5, y as f32 + 0.5, i, 9.0) / 12.0 * 0.5).clamp(0.0, 1.0);
            let mut want = u32::MAX;
            over(&mut want, [0, 0, 0, 200], (k * k * (3.0 - 2.0 * k) * 256.0) as u32);
            assert!((want & 255).abs_diff(v[y * 100 + x] & 255) <= 1, "{x},{y}");
        } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
