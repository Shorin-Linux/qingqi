//! Prints every event, scrolls a made-up folder, and edits a line of text.
mod common;
use qingqi::{edit::TextEdit, keys::Key, paint::Painter, window::*};
struct T { edit: TextEdit, off: f32, held: Option<(f32, f32)> }
impl Program for T {
    fn event(&mut self, e: Event, w: &mut Window) {
        if !matches!(e, Event::Motion(..) | Event::DragOver(..)) { println!("{e:?}"); }
        match e {
            Event::Close => w.close(),
            Event::DragOver(..) => w.take_drop(Some(Take::Copy), false),
            Event::Scroll { dy, .. } => self.off = (self.off + dy).clamp(0.0, 600.0),
            Event::Key(Key::Text(t)) | Event::Commit(t) => self.edit.insert(&t),
            Event::Key(Key::Backspace) => self.edit.erase(false, false),
            Event::Key(Key::Command('c')) => w.copy_text(&self.edit.text),
            Event::Key(Key::Command('v')) => { println!("{:?}", w.formats()); w.read("text/plain;charset=utf-8"); }
            Event::Data(_, Some(d)) => self.edit.insert(&String::from_utf8_lossy(&d)),
            Event::Preedit(t) => self.edit.preedit = t,
            Event::Down { x, y, .. } => self.held = Some((x, y)),
            Event::Up { .. } => self.held = None,
            Event::Motion(x, y) => if let Some(h) = self.held && (h.0 - x).hypot(h.1 - y) > 6.0 { self.held = None; w.drag(vec![("text/uri-list".into(), b"file:///tmp/a%20b\r\n".to_vec())]); },
            _ => return,
        }
        w.redraw();
    }
    fn draw(&mut self, p: &mut Painter, w: &mut Window, s: (f32, f32), k: f32) {
        common::frame(p, s.0, s.1, k, self.off * k);
        let st = qingqi::font::Style { size: (15.0 * k * 64.0) as i32, bold: false, mono: false };
        let l = p.line(&self.edit.shown().0, st);
        p.text(&l, st, 210.0 * k, 32.0 * k, [255; 4]);
        w.set_ime(Some([210.0 + l.width / k, 16.0, 1.0, 20.0]));
    }
    fn idle(&mut self) { qingqi::memory::release(); common::mem("idle"); }
}
fn main() { run("qingqi-test", "qingqi-test", None, (1000, 740), (480, 320), "Adwaita Sans", |_| T { edit: TextEdit::new(""), off: 0.0, held: None }).unwrap(); }
