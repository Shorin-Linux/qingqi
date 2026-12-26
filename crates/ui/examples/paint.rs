//! Draws a made-up folder and reports time and memory: `paint out.ppm [scale]`.
use bowu_ui::paint::Painter;
use std::time::Instant;
mod common;
use common::{frame, mem};
fn main() {
    let k: f32 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(1.3);
    let (w, h) = ((1000.0 * k) as usize, (740.0 * k) as usize);
    mem("start");
    let t = Instant::now();
    let mut p = Painter::new("Adwaita Sans");
    frame(&mut p, w as f32, h as f32, k, 0.0);
    let a = t.elapsed();
    let mut out = vec![0u32; w * h];
    p.draw(&mut out, w, [0, 0, w as i32, h as i32]);
    println!("first: layout {a:.1?}, all {:.1?}, {} quads", t.elapsed(), p.quads.len());
    mem("after first");
    let t = Instant::now();
    for i in 0..100 { frame(&mut p, w as f32, h as f32, k, i as f32); }
    let b = t.elapsed() / 100;
    let t = Instant::now();
    for _ in 0..100 { p.draw(&mut out, w, [0, 0, w as i32, h as i32]); }
    println!("again: build {b:.2?}, draw {:.2?}, ran out {}", t.elapsed() / 100, p.ran_out());
    frame(&mut p, w as f32, h as f32, k, 0.0);
    p.draw(&mut out, w, [0, 0, w as i32, h as i32]);
    mem("end");
    let mut f = format!("P6 {w} {h} 255\n").into_bytes();
    for v in out { f.extend([(v >> 16) as u8, (v >> 8) as u8, v as u8]); }
    std::fs::write(std::env::args().nth(1).unwrap(), f).unwrap();
}
