//! The smallest window: some text in the colours and the font of the desktop.
use qingqi::{el::{El, col, text}, memory, paint::Painter, theme::{self, Theme}, window::{Event, Program, Window, run}};

struct Hello(Theme);

impl Program for Hello {
    fn event(&mut self, e: Event, w: &mut Window) { if let Event::Close = e { w.close(); } }

    fn draw(&mut self, p: &mut Painter, _: &mut Window, (w, h): (f32, f32), scale: f32) {
        let colour = |c: [f32; 4]| c.map(|v| (v * 255.0).round() as u8);
        p.begin(w, h);
        let mut page: El<()> = col().fill(colour(self.0.view)).center().child(text("你好", self.0.font_size, colour(self.0.text)));
        page.layout(p, scale, [0.0, 0.0, w / scale, h / scale]);
        page.paint(p, scale, "", false);
    }

    fn idle(&mut self) { memory::release(); }
}

fn main() {
    qingqi::set_name("hello");
    let theme = theme::load();
    let font = theme.font.clone();
    if let Err(e) = run("hello", "你好", None, (480, 320), (240, 160), &font, |_| Hello(theme)) { eprintln!("hello: {e}"); }
}
