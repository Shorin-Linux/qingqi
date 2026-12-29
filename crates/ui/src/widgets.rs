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

/// The lines of a path as SVG writes them (`M4 12h8c…`), for `symbol`. What comes after something it doesn't know is left out.
pub fn path(d: &str) -> Vec<Vec<[f32; 2]>> {
    let (mut out, mut at, mut from, mut bend): (Vec<Vec<[f32; 2]>>, [f32; 2], [f32; 2], Option<[f32; 2]>) = (vec![], [0.0; 2], [0.0; 2], None);
    let b = d.as_bytes();
    let (mut i, mut what) = (0, b'M');
    // A number can end where the next one begins, without anything in between. The two flags of an arc are one digit each.
    fn number(b: &[u8], i: &mut usize, flag: bool) -> Option<f32> {
        while b.get(*i).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') { *i += 1; }
        let s = *i;
        if flag { *i += 1; return match b.get(s)? { b'0' => Some(0.0), b'1' => Some(1.0), _ => None }; }
        if matches!(b.get(*i), Some(b'-' | b'+')) { *i += 1; }
        let mut dot = false;
        while let Some(c) = b.get(*i) { if *c == b'.' && !dot { dot = true; } else if !c.is_ascii_digit() { break; } *i += 1; }
        std::str::from_utf8(&b[s..*i]).ok()?.parse().ok()
    }
    loop {
        while b.get(i).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') { i += 1; }
        let Some(c) = b.get(i) else { break };
        if c.is_ascii_alphabetic() { what = *c; i += 1; } else if matches!(what, b'Z' | b'z') { break; }
        let up = what.to_ascii_uppercase();
        let base = if what.is_ascii_lowercase() { at } else { [0.0; 2] };
        if up == b'Z' { if let Some(l) = out.last_mut() { l.push(from); } (at, bend) = (from, None); continue; }
        let mut v = [0.0; 7];
        let n = match up { b'H' | b'V' => 1, b'M' | b'L' => 2, b'S' => 4, b'C' => 6, b'A' => 7, _ => break };
        for (j, v) in v.iter_mut().enumerate().take(n) { let Some(x) = number(b, &mut i, up == b'A' && (j == 3 || j == 4)) else { return out }; *v = x; }
        let p = |j: usize| [base[0] + v[j], base[1] + v[j + 1]];
        if up == b'M' { (at, from, bend) = (p(0), p(0), None); out.push(vec![at]); what = if what == b'M' { b'L' } else { b'l' }; continue; }
        // One that goes on after it was closed begins where that was.
        if out.last().is_none_or(|l| l.last() != Some(&at)) { out.push(vec![at]); }
        let l = out.last_mut().unwrap();
        let mut next = None;
        match up {
            b'H' => at[0] = base[0] + v[0],
            b'V' => at[1] = base[1] + v[0],
            b'L' => at = p(0),
            b'A' => { let to = p(5); arc(l, at, to, [v[0].abs(), v[1].abs()], v[2].to_radians(), v[3] != 0.0, v[4] != 0.0); at = to; }
            _ => {
                let (a, c, to) = if up == b'S' { (bend.map_or(at, |b| [2.0 * at[0] - b[0], 2.0 * at[1] - b[1]]), p(0), p(2)) } else { (p(0), p(2), p(4)) };
                for s in 1..=12 { let t = s as f32 / 12.0; let u = 1.0 - t; l.push(std::array::from_fn(|j| u * u * u * at[j] + 3.0 * u * u * t * a[j] + 3.0 * u * t * t * c[j] + t * t * t * to[j])); }
                (at, next) = (to, Some(c));
            }
        }
        bend = next;
        if matches!(up, b'H' | b'V' | b'L') { l.push(at); }
    }
    out
}
/// The part of an ellipse between two points, the way SVG says which one.
fn arc(out: &mut Vec<[f32; 2]>, a: [f32; 2], b: [f32; 2], r: [f32; 2], turn: f32, large: bool, right: bool) {
    if r[0] < 1e-6 || r[1] < 1e-6 || a == b { return out.push(b); }
    let (s, c) = turn.sin_cos();
    let (dx, dy) = ((a[0] - b[0]) / 2.0, (a[1] - b[1]) / 2.0);
    let (x, y) = (c * dx + s * dy, c * dy - s * dx);
    let k = ((x / r[0]).powi(2) + (y / r[1]).powi(2)).sqrt().max(1.0);
    let r = [r[0] * k, r[1] * k];
    let (rx, ry, x2, y2) = (r[0] * r[0], r[1] * r[1], x * x, y * y);
    let f = ((rx * ry - rx * y2 - ry * x2) / (rx * y2 + ry * x2)).max(0.0).sqrt() * if large == right { -1.0 } else { 1.0 };
    let (mx, my) = (f * r[0] * y / r[1], -f * r[1] * x / r[0]);
    let mid = [c * mx - s * my + (a[0] + b[0]) / 2.0, s * mx + c * my + (a[1] + b[1]) / 2.0];
    let from = ((y - my) / r[1]).atan2((x - mx) / r[0]);
    let mut by = ((-y - my) / r[1]).atan2((-x - mx) / r[0]) - from;
    let all = std::f32::consts::TAU;
    if right && by < 0.0 { by += all; } else if !right && by > 0.0 { by -= all; }
    let n = (by.abs() / all * 32.0).ceil().max(2.0) as usize;
    out.extend((1..n).map(|i| { let (y, x) = (from + by * i as f32 / n as f32).sin_cos(); let (x, y) = (x * r[0], y * r[1]); [mid[0] + c * x - s * y, mid[1] + s * x + c * y] }));
    out.push(b);
}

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
    fn paths_are_read_as_svg_writes_them() {
        assert_eq!(path("M4 6.500h2.5v-1l-1-.5zm1 1L6,7"), [vec![[4.0, 6.5], [6.5, 6.5], [6.5, 5.5], [5.5, 5.0], [4.0, 6.5]], vec![[5.0, 7.5], [6.0, 7.0]]]);
        // A dot, two circles written as arcs, and one that goes on after it was closed.
        assert_eq!(path("M8 12h.01"), [vec![[8.0, 12.0], [8.01, 12.0]]]);
        for d in ["M4 12a8 8 0 1 0 16 0a8 8 0 1 0-16 0", "M4 12a8 8 0 1116 0A8 8 0 114 12"] {
            let v = path(d);
            assert!(v.len() == 1 && v[0].len() > 30 && v[0].iter().all(|p| ((p[0] - 12.0).hypot(p[1] - 12.0) - 8.0).abs() < 0.01), "{d}: {v:?}");
        }
        assert_eq!(path("M0 0H4zL2 2").len(), 1);
        let c = path("M0 0C0 4 4 4 4 0S8-4 8 0");
        assert!(c[0].last() == Some(&[8.0, 0.0]) && c[0][6] == [2.0, 3.0] && c[0][18] == [6.0, -3.0], "{c:?}");
        // Whatever it's given.
        for d in ["", "z", "M", "M1", "Q1 1 2 2", "L", "M0 0a1 1 0 2 0 1 1", "M0 0A0 0 0 0 0 5 5", "äh", "M1 1zz 3"] { path(d); }
    }
    #[test]
    fn a_switch_moves_its_knob() {
        let mut p = crate::paint::Painter::new("sans-serif");
        let mut x = |on| { p.begin(50.0, 30.0); let mut e: El<u8> = switch(on, [1; 4], [2; 4]); e.layout(&mut p, 1.0, [0.0, 0.0, 42.0, 24.0]); e.kids[0].rect };
        assert_eq!((x(false), x(true)), ([2.0, 2.0, 20.0, 20.0], [20.0, 2.0, 20.0, 20.0]));
    }
}
