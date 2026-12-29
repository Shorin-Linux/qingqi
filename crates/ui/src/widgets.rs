//! Small parts many programs need, in whatever colours they're given.

use std::rc::Rc;

use crate::el::{Color, El, el, picture, row};
use crate::paint::Pixels;

/// A switch, 42 points wide and 24 high.
pub fn switch<S>(on: bool, back: Color, knob: Color) -> El<S> {
    el().size(42.0, 24.0).radius(12.0).fill(back).child(el().pin(Some(if on { 20.0 } else { 2.0 }), Some(2.0), None, None).size(20.0, 20.0).radius(10.0).fill(knob))
}

/// The box of a check box, `size` points wide. `tick` is there while it's ticked, and `back` then fills it. `edge` is around an empty one.
pub fn check<S>(tick: Option<Rc<Pixels>>, size: f32, back: Color, edge: Color, mark: Color) -> El<S> {
    let e = row().size(size, size).radius(size / 3.2);
    if tick.is_some() { e.fill(back).child(picture(tick, size, mark)) } else { e.ring(edge, 1.5) }
}

/// A line of a drawing: the points it goes through, and how wide it is. One point makes a dot.
pub type Stroke<'a> = (&'a [[f32; 2]], f32);

/// A symbol made of lines with round ends, for programs that don't take theirs from an icon theme. It's drawn on an area
/// `of` units wide and high, `px` pixels across, and takes the colour it's shown in.
pub fn symbol(id: u32, px: u32, of: f32, lines: &[Stroke]) -> Pixels {
    let k = px as f32 / of;
    let mut data = vec![0u8; (px * px) as usize];
    for (at, out) in data.iter_mut().enumerate() {
        let (x, y) = ((at as u32 % px) as f32 + 0.5, (at as u32 / px) as f32 + 0.5);
        let cover = lines.iter().map(|(v, w)| {
            let far = v.windows(2).map(|s| away([x, y], s[0].map(|c| c * k), s[1].map(|c| c * k))).chain(v.first().filter(|_| v.len() == 1).map(|p| (p[0] * k - x).hypot(p[1] * k - y))).fold(f32::MAX, f32::min);
            (w * k / 2.0 - far + 0.5).clamp(0.0, 1.0)
        }).fold(0.0, f32::max);
        *out = (cover * 255.0).round() as u8;
    }
    Pixels { id, w: px, h: px, mask: true, data: data.into(), apart: None }
}

/// How far a point is from a line between two others.
fn away(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (d, v) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
    let t = ((v[0] * d[0] + v[1] * d[1]) / (d[0] * d[0] + d[1] * d[1]).max(1e-9)).clamp(0.0, 1.0);
    (v[0] - d[0] * t).hypot(v[1] - d[1] * t)
}

/// A ring for `symbol`.
pub fn circle(x: f32, y: f32, r: f32) -> Vec<[f32; 2]> { (0..=32).map(|i| { let a = i as f32 * std::f32::consts::TAU / 32.0; [x + r * a.cos(), y + r * a.sin()] }).collect() }

/// The way through these points with its corners rounded, for `symbol`. A closed one ends where it begins.
pub fn rounded(v: &[[f32; 2]], r: f32, closed: bool) -> Vec<[f32; 2]> {
    let n = v.len();
    let mut out = vec![];
    for i in 0..n {
        if !closed && (i == 0 || i + 1 == n) { out.push(v[i]); continue; }
        let (a, b, c) = (v[(i + n - 1) % n], v[i], v[(i + 1) % n]);
        // Never past the middle of a side, which the next corner needs as well.
        let near = |to: [f32; 2]| { let (x, y) = (to[0] - b[0], to[1] - b[1]); let len = x.hypot(y).max(1e-6); let t = r.min(len / 2.0) / len; [b[0] + x * t, b[1] + y * t] };
        let (p, q) = (near(a), near(c));
        for s in 0..=6 { let t = s as f32 / 6.0; out.push(std::array::from_fn(|j| p[j] * (1.0 - t) * (1.0 - t) + b[j] * 2.0 * t * (1.0 - t) + q[j] * t * t)); }
    }
    if closed && let Some(p) = out.first().copied() { out.push(p); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(p: &Pixels, x: u32, y: u32) -> u8 { p.data[(y * p.w + x) as usize] }

    #[test]
    fn symbols_are_as_wide_as_asked_at_any_size() {
        for px in [16, 19, 38] {
            let p = symbol(1, px, 24.0, &[(&[[4.0, 12.0], [20.0, 12.0]], 4.0)]);
            let down: u32 = (0..px).map(|y| at(&p, px / 2, y) as u32).sum();
            assert!((down as f32 / 255.0 - 4.0 * px as f32 / 24.0).abs() < 0.1, "{px}: {down}");
            assert!(at(&p, 0, 0) == 0 && at(&p, px / 2, px / 2) == 255);
        }
        let dot = symbol(1, 24, 24.0, &[(&[[12.0, 12.0]], 6.0)]);
        assert!(at(&dot, 12, 12) == 255 && at(&dot, 12, 16) == 0);
        assert!(symbol(1, 8, 24.0, &[(&[], 3.0)]).data.iter().all(|b| *b == 0));
    }
    #[test]
    fn corners_stay_between_their_sides() {
        let square = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let v = rounded(&square, 99.0, true);
        assert!(v.iter().all(|p| p.iter().all(|c| (0.0..=10.0).contains(c))) && v.first() == v.last());
        assert!(!v.contains(&[0.0, 0.0]) && rounded(&square, 2.0, false)[0] == [0.0, 0.0]);
    }
    #[test]
    fn a_switch_moves_its_knob() {
        let mut p = crate::paint::Painter::new("sans-serif");
        let mut x = |on| { p.begin(50.0, 30.0); let mut e: El<u8> = switch(on, [1; 4], [2; 4]); e.layout(&mut p, 1.0, [0.0, 0.0, 42.0, 24.0]); e.kids[0].rect };
        assert_eq!((x(false), x(true)), ([2.0, 2.0, 20.0, 20.0], [20.0, 2.0, 20.0, 20.0]));
    }
}
