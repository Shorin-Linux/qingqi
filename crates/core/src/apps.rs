//! Opening files: installed apps and which types they take.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub file: PathBuf,
    pub mimes: Vec<String>,
}

fn parse(id: String, file: PathBuf, lang: &str) -> Option<App> {
    let s = std::fs::read_to_string(&file).ok()?;
    let body = s.split_once("[Desktop Entry]")?.1;
    let mut kv = HashMap::new();
    for l in body.lines().skip(1).take_while(|l| !l.starts_with('[')) {
        if let Some((k, v)) = l.split_once('=') { kv.entry(k.trim()).or_insert(v.trim()); }
    }
    let on = |k: &str| kv.get(k) == Some(&"true");
    if kv.get("Type") != Some(&"Application") || on("Hidden") || !kv.contains_key("Exec") { return None; }
    if kv.get("TryExec").is_some_and(|t| if t.starts_with('/') { !crate::is_executable(Path::new(t)) } else { crate::find_program(t).is_none() }) { return None; }
    let short = lang.split('_').next().unwrap_or("");
    let name = kv.get(format!("Name[{lang}]").as_str()).or_else(|| kv.get(format!("Name[{short}]").as_str())).or_else(|| kv.get("Name"))?;
    let mimes: Vec<String> = kv.get("MimeType").map(|m| m.split(';').filter(|s| !s.is_empty()).map(str::to_owned).collect()).unwrap_or_default();
    // Hidden from menus, and nothing says it opens files.
    if on("NoDisplay") && mimes.is_empty() { return None; }
    Some(App { id, name: (*name).to_owned(), icon: kv.get("Icon").unwrap_or(&"application-x-executable").to_string(), file, mimes })
}

/// Every installed app. Reads a few hundred files, so call it off the UI thread.
pub fn installed() -> Vec<App> {
    let lang = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty())).unwrap_or_default();
    let lang = lang.split(['.', '@']).next().unwrap_or("").to_owned();
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    fn walk(root: &Path, dir: &Path, f: &mut impl FnMut(String, PathBuf)) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { walk(root, &p, f); }
            else if p.extension().is_some_and(|x| x == "desktop") && let Ok(r) = p.strip_prefix(root) { f(r.to_string_lossy().replace('/', "-"), p); }
        }
    }
    for d in crate::data_dirs() {
        let d = d.join("applications");
        walk(&d, &d, &mut |id, p| if seen.insert(id.clone()) { out.extend(parse(id, p, &lang)); });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

fn lists() -> Vec<PathBuf> {
    let mut v = vec![crate::config_dir().join("mimeapps.list")];
    v.extend(crate::data_dirs().into_iter().map(|d| d.join("applications/mimeapps.list")));
    v
}

/// Apps for a type, the default one first.
pub fn for_mime<'a>(apps: &'a [App], mime: &str) -> Vec<&'a App> {
    let (mut default, mut added, mut removed) = (vec![], vec![], HashSet::new());
    for f in lists() {
        let mut section = String::new();
        for l in std::fs::read_to_string(f).unwrap_or_default().lines() {
            if l.starts_with('[') { section = l.trim().into(); continue; }
            let Some((_, ids)) = l.split_once('=').filter(|(k, _)| k.trim() == mime) else { continue };
            let ids = ids.split(';').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            match section.as_str() {
                "[Default Applications]" => default.extend(ids),
                "[Added Associations]" => added.extend(ids),
                "[Removed Associations]" => removed.extend(ids),
                _ => {}
            }
        }
    }
    let mut out: Vec<&App> = Vec::new();
    let mut push = |a: &'a App| if !removed.contains(&a.id) && !out.iter().any(|o| o.id == a.id) { out.push(a) };
    for id in default.iter().chain(&added) { if let Some(a) = apps.iter().find(|a| a.id == *id) { push(a); } }
    let text = mime.starts_with("text/") && mime != "text/plain";
    for a in apps { if a.mimes.iter().any(|m| m == mime) { push(a); } }
    for a in apps { if text && a.mimes.iter().any(|m| m == "text/plain") { push(a); } }
    out
}

/// Starts a program that outlives this one and stays out of its terminal.
pub fn spawn(cmd: &mut Command) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn().map_err(|e| format!("{}：{e}", cmd.get_program().to_string_lossy()))?;
    // Collects it when it ends, so no zombie stays behind.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The terminal the user likes best.
pub fn terminal() -> Option<PathBuf> {
    let own = std::env::var("TERMINAL").ok().filter(|t| !t.is_empty());
    // xdg-terminal-exec follows the terminal chosen for the desktop.
    std::iter::once("xdg-terminal-exec").chain(own.as_deref()).chain(["kitty", "foot", "ghostty", "alacritty", "wezterm", "konsole", "gnome-terminal", "xfce4-terminal", "xterm"]).find_map(crate::find_program)
}
/// A command that shows in a terminal of its own.
pub fn in_terminal(cmd: &[std::ffi::OsString]) -> Option<Command> {
    let t = terminal()?;
    let mut c = Command::new(&t);
    match t.file_name().and_then(|n| n.to_str()) { Some("xdg-terminal-exec") => {} Some("gnome-terminal") => { c.arg("--"); } Some("xfce4-terminal") => { c.arg("-x"); } _ => { c.arg("-e"); } }
    c.args(cmd);
    Some(c)
}

pub fn open(paths: &[PathBuf]) -> Result<(), String> { spawn(Command::new("gio").arg("open").args(paths)) }
pub fn open_with(app: &App, paths: &[PathBuf]) -> Result<(), String> { spawn(Command::new("gio").arg("launch").arg(&app.file).args(paths)) }
pub fn set_default(app: &App, mime: &str) -> Result<(), String> { spawn(Command::new("gio").args(["mime", mime, &app.id])) }
