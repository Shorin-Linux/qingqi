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

## 语言

系统语言为中文时，程序显示中文，其他语言显示英文。两种语言写在用到的地方，英文在前：

```rust
use qingqi::{count, lang::tr, trf};

tr("New folder", "新建文件夹");
trf!("“{name}” already exists", "“{name}”已存在");
count!(n, "{n} file", "{n} files", "{n} 个文件");
```

测试中用 `lang::unpaired` 找出只有中文的文字。

## 标题栏

合成器不画边框、交给程序画时，窗口有自己的按钮、圆角和影子，四边可以拖动改大小。按钮的种类和位置跟随 `org.gnome.desktop.wm.preferences` 的 `button-layout`，双击、中键和右键跟随 `action-*-click-titlebar`。

默认在窗口上方加一条带标题的标题栏。程序有工具栏时，把按钮放进工具栏：

```rust
fn bars(&self) -> bool { true }

// 画的时候，工具栏的宽度要减去按钮占的 `b.wide()`
let bar = match w.bar() { Some(b) => b.around(bar, ink, hover, Act::Window), None => bar };

// 按下时
if w.grip(tree.grip_at(x, y, &|e| e.action == Some(Act::Nothing)), button, x, y, clicks) { return; }

// 标签页、地址栏这类点击另有用途的地方，加上 `lends()` 后按住拖动也能移动窗口，单击照旧
let path = path.lends();

// 合成器自称负责标题栏时，默认不处理。有些平铺合成器其实什么都不画，程序想在那里也能拖动时，加上：
fn moves(&self) -> bool { true }

// 按钮的动作
Act::Window(c) => w.control(c),
```

## 启动其他程序

用户在窗口里启动别的程序时，用 `w.focus()` 启动，它的窗口才能获得焦点（xdg-activation）：

```rust
let (focus, busy) = (w.focus(), Busy::new()); // 处理这次点击或按键时取得
std::thread::spawn(move || { // 要等合成器答复，不能放在界面线程
    let started = focus.open_with(&app, &files);
    drop(busy); // 已经启动
    let result = started.and_then(Started::outcome); // 程序拒绝打开时的错误
});
```

`Busy` 存在时关闭窗口，窗口立即消失，进程最多再留 2 秒，等程序启动完。同一次操作打开多个文件时共用一个 `focus`。

启动命令用 `focus.spawn(&mut cmd, id)`，`id` 是桌面文件名去掉 `.desktop`，不知道时留空。桌面按它显示启动中的图标。用 `focus.open(&files)` 交给系统选择程序时，先调用 `focus.ask(|| id)` 说明大概会是哪个程序，猜错只影响图标。合成器不支持或 0.1 秒内没有答复时，程序照常启动。

自己的窗口由 `run` 处理，不用写代码。

## 外观设置

圆角、菜单动画和菜单背景的不透明度写在 `~/.config/qingqi/design.conf`，对所有使用清气的程序生效。可以设置的项见 [data/design.conf](data/design.conf)。

系统或桌面环境可以在 `/etc/xdg/qingqi/design.conf` 提供默认值（目录由 `XDG_CONFIG_DIRS` 决定），只写需要改的项。用户的设置优先。

## 许可证

[MIT](LICENSE)
