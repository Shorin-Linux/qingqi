//! Draws a made-up folder and reports time and memory: `paint out.ppm [scale]`.
use bowu_ui::{font::Style, paint::Painter};
use std::time::Instant;
fn mem(w: &str) {
    let s = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
    let g = |k: &str| s.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<f32>().ok()).unwrap_or(0.0) / 1024.0;
    println!("{w:14} rss {:5.1} pss {:5.1} dirty {:5.1} MiB", g("Rss:"), g("Pss:"), g("Private_Dirty:"));
}
fn frame(p: &mut Painter, w: f32, h: f32, k: f32, off: f32) {
    p.begin(w, h);
    p.rect([0.0, 0.0, w, h], 0.0, [50, 37, 43, 255]);
    p.rect([188.0 * k, 54.0 * k, w - 196.0 * k, h - 84.0 * k], 14.0 * k, [32, 26, 28, 255]);
    p.rect([194.0 * k, 8.0 * k, w - 240.0 * k, 38.0 * k], 12.0 * k, [255, 255, 255, 25]);
    let (s, b) = (Style { size: (14.7 * k * 64.0) as i32, bold: false }, Style { size: (14.7 * k * 64.0) as i32, bold: true });
    for (i, t) in ["位置", "Desktop", "回收站", "文档 Documents", "图片"].iter().enumerate() { let st = if i == 0 { b } else { s }; let l = p.line(t, st); p.text(&l, st, 14.0 * k, (80.0 + i as f32 * 36.0) * k, [235, 220, 226, 255]); }
    p.clip = [188.0 * k, 54.0 * k, w - 8.0 * k, h - 30.0 * k];
    for i in 0..60 {
        let (x, y) = ((196.0 + (i % 5) as f32 * 136.0) * k, (62.0 + (i / 5) as f32 * 97.0) * k - off);
        if i == 6 { p.rect([x + 4.0 * k, y, 128.0 * k, 92.0 * k], 10.0 * k, [90, 66, 78, 255]); }
        p.rect([x + 36.0 * k, y + 8.0 * k, 64.0 * k, 52.0 * k], 6.0 * k, [225, 190, 205, 255]);
        let l = p.line(&format!("{} {i}.txt", ["测试文件", "README", "Видео", "写真 😀", "AVAWA fi"][i % 5]), s);
        p.text(&l, s, x + 68.0 * k - l.width / 2.0, y + 80.0 * k, [235, 220, 226, 255]);
    }
    p.clip = [0.0, 0.0, w, h];
    let m = [560.0 * k, 300.0 * k, 270.0 * k, 200.0 * k];
    p.shadow([m[0], m[1] + 6.0 * k, m[2], m[3]], 12.0 * k, 24.0 * k, [0, 0, 0, 100]);
    p.rect(m, 12.0 * k, [42, 32, 36, 255]);
    p.outline(m, 12.0 * k, 1.0, [120, 100, 110, 255]);
}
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
