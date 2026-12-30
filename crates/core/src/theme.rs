//! The user's GTK 3 look: named colours from gtk.css and what it imports, icon theme and font.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// sRGB with alpha, each 0 to 1.
pub type Rgba = [f32; 4];

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// Sidebar, toolbar and status bar.
    pub chrome: Rgba,
    pub view: Rgba,
    pub text: Rgba,
    pub accent: Rgba,
    pub accent_text: Rgba,
    pub menu: Rgba,
    pub border: Rgba,
    pub selected: Rgba,
    /// The light look made here, as the user has no colours of their own.
    pub airy: bool,
    pub icon_theme: String,
    pub font: String,
    pub font_size: f32,
}

type Defs = HashMap<String, String>;

fn read_css(path: &Path, defs: &mut Defs, depth: u8) {
    let Ok(css) = std::fs::read_to_string(path) else { return };
    let mut css = css.as_str();
    let mut clean = String::with_capacity(css.len());
    while let Some((a, b)) = css.split_once("/*") {
        clean.push_str(a);
        css = b.split_once("*/").map_or("", |x| x.1);
    }
    clean.push_str(css);
    for part in clean.split(';') {
        // A rule's closing brace can come before the statement.
        let part = part.rsplit(['}', '{']).next().unwrap_or("").trim();
        if let Some(d) = part.strip_prefix("@define-color") {
            if let Some((name, value)) = d.trim().split_once(char::is_whitespace) { defs.insert(name.into(), value.trim().into()); }
        } else if let Some(i) = part.strip_prefix("@import") && depth < 8 {
            let f = i.trim().trim_start_matches("url(").trim_end_matches(')').trim_matches(['"', '\'']);
            let f = f.strip_prefix("file://").unwrap_or(f);
            read_css(&path.parent().unwrap_or(Path::new("/")).join(f), defs, depth + 1);
        }
    }
}

/// Splits at commas that aren't inside brackets.
fn args(s: &str) -> Vec<&str> {
    let (mut depth, mut from, mut out) = (0, 0, vec![]);
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => { out.push(s[from..i].trim()); from = i + 1; }
            _ => {}
        }
    }
    out.push(s[from..].trim());
    out
}

fn eval(s: &str, defs: &Defs, depth: u8) -> Option<Rgba> {
    if depth > 16 { return None; }
    let s = s.trim();
    if let Some(name) = s.strip_prefix('@') { return eval(defs.get(name)?, defs, depth + 1); }
    if let Some(h) = s.strip_prefix('#') {
        let h = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect() } else { h.to_owned() };
        let p = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).map(|v| f32::from(v) / 255.0);
        return Some([p(0)?, p(2)?, p(4)?, if h.len() == 8 { p(6)? } else { 1.0 }]);
    }
    match s { "white" => return Some([1.0; 4]), "black" => return Some([0.0, 0.0, 0.0, 1.0]), "transparent" => return Some([0.0; 4]), _ => {} }
    let (f, rest) = s.split_once('(')?;
    let a = args(rest.strip_suffix(')')?);
    let num = |i: usize| -> Option<f32> { a.get(i)?.parse().ok() };
    let col = |i: usize| eval(a.get(i)?, defs, depth + 1);
    match f.trim() {
        "mix" => { let (x, y, t) = (col(0)?, col(1)?, num(2)?); Some(std::array::from_fn(|i| x[i] + (y[i] - x[i]) * t)) }
        "alpha" => { let mut c = col(0)?; c[3] *= num(1)?; Some(c) }
        "shade" => { let (c, k) = (col(0)?, num(1)?); Some([(c[0] * k).min(1.0), (c[1] * k).min(1.0), (c[2] * k).min(1.0), c[3]]) }
        "rgb" | "rgba" => Some([num(0)? / 255.0, num(1)? / 255.0, num(2)? / 255.0, num(3).unwrap_or(1.0)]),
        _ => None,
    }
}

fn cache_file() -> PathBuf { crate::cache_dir().join(crate::name()).join("interface") }

/// What this program knows of it. Another one may have asked before, and written it down.
static KNOWN: Mutex<String> = Mutex::new(String::new());

/// What `gsettings` said last time. Asking it takes a process, which would slow the start down.
fn cached_interface() -> Option<(String, String, bool)> {
    let s = std::fs::read_to_string(cache_file()).ok()?;
    s.clone_into(&mut KNOWN.lock().unwrap());
    let mut l = s.lines().map(str::to_owned);
    Some((l.next()?, l.next()?, l.next()? == "dark"))
}

/// Whether `gsettings` has ever been asked. Without that, the first window may start with another font.
pub fn is_known() -> bool { cached_interface().is_some() }
/// Whether the desktop wants things to move, as far as `gsettings` had said when [`load`] was last called.
pub fn motion() -> bool { KNOWN.lock().unwrap().lines().nth(3) != Some(STILL) }
/// What's written down for a desktop that doesn't. Nothing is for one that does.
const STILL: &str = "still";

/// Whether the portal says that motion is to be reduced. It isn't started for this, and may not know the setting.
fn reduced() -> bool {
    std::process::Command::new("busctl").args(["--user", "--auto-start=no", "--timeout=1", "call", "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings", "ReadOne", "ss", "org.freedesktop.appearance", "reduced-motion"])
        .stderr(std::process::Stdio::null()).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "v u 1")
}

/// What's remembered of all that.
fn known(icons: &str, font: &str, dark: bool, still: bool) -> String { format!("{icons}\n{font}\n{}\n{}", if dark { "dark" } else { "light" }, if still { format!("{STILL}\n") } else { String::new() }) }

/// One value from what `gsettings list-recursively` prints: the schema, the key and the value on each line.
fn setting(all: &str, key: &str) -> Option<String> {
    all.lines().find_map(|l| l.split_once(' ')?.1.strip_prefix(key)?.strip_prefix(' ')).map(|v| v.trim().trim_matches('\'').to_owned())
}

/// What the desktop wants of title bars: which buttons, and what presses beside them do. Empty where it doesn't say.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Bars { pub layout: Option<String>, pub double: String, pub middle: String, pub right: String }
fn bars_file() -> PathBuf { cache_file().with_file_name("titlebar") }
/// What's known of it, once a window of this program needs it.
static BARS: Mutex<Option<Bars>> = Mutex::new(None);
/// What it said last time. Only the very first time that's asked for here.
pub fn bars() -> Bars {
    if let Some(b) = &*BARS.lock().unwrap() { return b.clone(); }
    let old = std::fs::read_to_string(bars_file());
    if old.is_err() { refresh_bars(); }
    BARS.lock().unwrap().get_or_insert_with(|| bars_of(&old.unwrap_or_default())).clone()
}
fn bars_of(all: &str) -> Bars {
    let act = |k: &str| setting(all, &format!("action-{k}-click-titlebar")).unwrap_or_default();
    Bars { layout: setting(all, "button-layout"), double: act("double"), middle: act("middle"), right: act("right") }
}
/// Asks for it again. That takes a process, so it's only for programs that draw one, and not on the window's thread. True if something is new.
pub fn refresh_bars() -> bool {
    let all = std::process::Command::new("gsettings").args(["list-recursively", "org.gnome.desktop.wm.preferences"]).stderr(std::process::Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let new: String = all.lines().filter(|l| l.contains("button-layout") || l.contains("-click-titlebar")).flat_map(|l| [l, "\n"]).collect();
    let file = bars_file();
    if std::fs::read_to_string(&file).is_ok_and(|old| old != new) || !file.exists() { std::fs::create_dir_all(file.parent().unwrap()).and_then(|()| std::fs::write(&file, &new)).ok(); }
    let new = Some(bars_of(&new));
    let mut b = BARS.lock().unwrap();
    let other = *b != new;
    *b = new;
    other
}

/// Asks `gsettings` and remembers the answer for [`load`]. True when that would say something new.
pub fn refresh_interface() -> bool {
    let Ok(o) = std::process::Command::new("gsettings").args(["list-recursively", "org.gnome.desktop.interface"]).output() else { return false };
    let all = String::from_utf8_lossy(&o.stdout);
    let get = |k: &str| setting(&all, k);
    let (Some(icons), Some(font)) = (get("icon-theme"), get("font-name")) else { return false };
    let new = known(&icons, &font, get("color-scheme").is_some_and(|s| s.contains("dark")), get("enable-animations").is_some_and(|s| s == "false") || reduced());
    let file = cache_file();
    // Only for those that draw their own.
    let drawn = BARS.lock().unwrap().is_some();
    let bars = drawn && refresh_bars();
    let there = std::fs::read_to_string(&file).is_ok_and(|old| old == new) || std::fs::create_dir_all(file.parent().unwrap()).and_then(|()| std::fs::write(&file, &new)).is_ok();
    bars || there && *KNOWN.lock().unwrap() != new
}

static LAST: Mutex<Option<(f32, Rgba)>> = Mutex::new(None);
/// The size of the font and the ground of windows, as `load` last found them. Reads nothing after that.
pub fn last() -> (f32, Rgba) { let l = *LAST.lock().unwrap(); l.unwrap_or_else(|| { let t = load(); (t.font_size, t.chrome) }) }

pub fn load() -> Theme {
    let dir = crate::config_dir().join("gtk-3.0");
    let mut defs = Defs::new();
    read_css(&dir.join("colors.css"), &mut defs, 0);
    read_css(&dir.join("gtk.css"), &mut defs, 0);
    let ini = std::fs::read_to_string(dir.join("settings.ini")).unwrap_or_default();
    let t = build(&defs, &ini, cached_interface());
    *LAST.lock().unwrap() = Some((t.font_size, t.chrome));
    t
}

fn build(defs: &Defs, ini: &str, interface: Option<(String, String, bool)>) -> Theme {
    let ini = |k: &str| ini.lines().find_map(|l| l.split_once('=').filter(|(a, _)| a.trim() == k).map(|(_, v)| v.trim().to_owned()));
    let (icons, font, dark) = interface.unwrap_or_else(|| (
        ini("gtk-icon-theme-name").unwrap_or_else(|| "Adwaita".into()),
        ini("gtk-font-name").unwrap_or_else(|| "Sans 11".into()),
        ini("gtk-theme-name").is_some_and(|t| t.contains("dark")) || ini("gtk-application-prefer-dark-theme").is_some_and(|v| v == "1" || v == "true"),
    ));
    const NAMES: [&str; 8] = ["headerbar_bg_color", "view_bg_color", "accent_bg_color", "window_fg_color", "accent_fg_color", "popover_bg_color", "borders", "theme_selected_bg_color"];
    let airy = !dark && !NAMES.iter().any(|n| defs.contains_key(*n));
    // adw-gtk3's own colours where the user sets some, but not these.
    let c = |name: &str, d: &str, l: &str| eval(&format!("@{name}"), defs, 0).or_else(|| eval(if dark { d } else { l }, defs, 0)).unwrap_or([0.5, 0.5, 0.5, 1.0]);
    let mix = |a: Rgba, b: Rgba, t: f32| -> Rgba { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t) };
    let (head, view) = (c("headerbar_bg_color", "#303030", "#ebebeb"), c("view_bg_color", "#1e1e1e", "#ffffff"));
    let accent = c("accent_bg_color", "#3584e4", "#3584e4");
    let (font, size) = font.rsplit_once(' ').and_then(|(f, s)| Some((f.to_owned(), s.parse::<f32>().ok()?))).unwrap_or((font.clone(), 11.0));
    let own = Theme {
        airy,
        chrome: mix(head, accent, 0.06),
        view,
        text: c("window_fg_color", "#ffffff", "#323232"),
        accent,
        accent_text: c("accent_fg_color", "#ffffff", "#ffffff"),
        menu: c("popover_bg_color", "#383838", "#ffffff"),
        border: c("borders", "#454545", "#d5d5d5"),
        selected: eval("@theme_selected_bg_color", defs, 0).unwrap_or_else(|| mix(view, accent, 0.28)),
        icon_theme: icons,
        font,
        // GTK sizes are points at 96 dpi.
        font_size: size * 96.0 / 72.0,
    };
    if !airy { return own; }
    let c = |s: &str| eval(s, defs, 0).unwrap();
    // White has to be readable on the accent.
    Theme { chrome: c("#f3f8fd"), text: c("#24262b"), accent: c("#1c71d8"), border: c("#e3e5e9"), selected: c("#dfeafb"), ..own }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whats_known_of_the_look_isnt_read_again() {
        let t = load();
        assert_eq!(last(), (t.font_size, t.chrome));
        *LAST.lock().unwrap() = Some((99.0, t.chrome));
        assert_eq!(last().0, 99.0);
        load();
        assert_eq!(last().0, t.font_size);
    }

    #[test]
    fn settings_are_told_apart() {
        let s = "org.gnome.desktop.interface document-font-name 'Serif 12'\norg.gnome.desktop.interface font-name 'Noto Sans 11'\norg.gnome.desktop.interface gtk-color-scheme ''\norg.gnome.desktop.interface color-scheme 'prefer-dark'\n";
        assert_eq!(["font-name", "color-scheme", "icon-theme"].map(|k| setting(s, k)), [Some("Noto Sans 11".into()), Some("prefer-dark".into()), None]);
    }

    #[test]
    fn title_bars_are_as_the_desktop_says() {
        let s = "org.gnome.desktop.wm.preferences action-double-click-titlebar 'toggle-maximize'\norg.gnome.desktop.wm.preferences button-layout ''\norg.gnome.desktop.wm.preferences action-right-click-titlebar 'menu'\n";
        assert_eq!(bars_of(s), Bars { layout: Some(String::new()), double: "toggle-maximize".into(), middle: String::new(), right: "menu".into() });
        assert_eq!(bars_of(""), Bars::default());
    }
    #[test]
    fn a_still_desktop_is_remembered() {
        assert_eq!(known("Papirus", "Inter 11", true, false), "Papirus\nInter 11\ndark\n");
        for still in [false, true] { known("Papirus", "Inter 11", false, still).clone_into(&mut KNOWN.lock().unwrap()); assert_eq!(motion(), !still); }
        KNOWN.lock().unwrap().clear();
        assert!(motion());
    }

    #[test]
    fn the_light_look_is_for_those_without_colours() {
        let hex = |c: Rgba| c.iter().take(3).map(|v| format!("{:02x}", (v * 255.0).round() as u8)).collect::<String>();
        let all = |defs: &[(&str, &str)], dark: bool| {
            let t = build(&defs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), "", Some(("i".into(), "f 11".into(), dark)));
            (t.airy, [t.chrome, t.view, t.text, t.accent, t.accent_text, t.menu, t.border, t.selected].map(hex).join(" "))
        };
        assert_eq!(all(&[("other", "#123456")], false), (true, "f3f8fd ffffff 24262b 1c71d8 ffffff ffffff e3e5e9 dfeafb".into()));
        // As it's always been.
        assert_eq!(all(&[], true), (false, "30353b 1e1e1e ffffff 3584e4 ffffff 383838 454545 243b55".into()));
        assert_eq!(all(&[("view_bg_color", "#fffffe")], false), (false, "e0e5eb fffffe 323232 3584e4 ffffff ffffff d5d5d5 c6ddf7".into()));
        assert_eq!(all(&[("theme_selected_bg_color", "#abcdef")], false).1.rsplit(' ').next(), Some("abcdef"));
        // Whatever is read can be, on what it's on.
        let t = build(&Defs::new(), "", None);
        let light = |c: Rgba| { let f = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }; 0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2]) };
        let on = |a: Rgba, k: f32, b: Rgba| { let m: Rgba = std::array::from_fn(|i| b[i] + (a[i] - b[i]) * k); let (x, y) = (light(m), light(b)); (x.max(y) + 0.05) / (x.min(y) + 0.05) };
        for b in [t.chrome, t.view, t.selected] { assert!(on(t.text, 1.0, b) > 4.5 && on(t.text, 0.6, b) > 3.0); }
        assert!(on(t.accent_text, 1.0, t.accent) > 4.5);
    }

    #[test]
    fn colours_follow_references_and_functions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("c.css"), "@define-color a #ff0000;\n@define-color b @a;").unwrap();
        std::fs::write(dir.path().join("gtk.css"), "/* @define-color a #000; */ @import url(\"c.css\");\n.x { color: red; }\n@define-color m mix(@b, alpha(#00ff00, 1.0), 0.5);\n@define-color loop @loop;").unwrap();
        let mut d = Defs::new();
        read_css(&dir.path().join("gtk.css"), &mut d, 0);
        assert_eq!(eval("@m", &d, 0), Some([0.5, 0.5, 0.0, 1.0]));
        assert_eq!(eval("@loop", &d, 0), None);
        let t = build(&d, "gtk-font-name=Adwaita Sans 12", None);
        assert_eq!((t.font.as_str(), t.font_size), ("Adwaita Sans", 16.0));
    }
}
