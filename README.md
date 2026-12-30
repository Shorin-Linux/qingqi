# 清气

Rust 编写的 GUI 框架，用于我们自己的程序。秒开、轻量、极速。

只支持 Linux 的 Wayland 会话。

## 示例

```rust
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
```

运行：`cargo run --release --example hello`

## 外观设置

圆角、菜单动画和菜单背景的不透明度写在 `~/.config/qingqi/design.conf`，对所有使用清气的程序生效。可以设置的项见 [data/design.conf](data/design.conf)。

## 许可证

[MIT](LICENSE)
