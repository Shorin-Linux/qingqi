//! Opening files: installed apps and which types they take.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub file: PathBuf,
    pub mimes: Vec<String>,
}

impl App {
    /// What it's called on D-Bus, if it's started that way.
    pub fn bus_name(&self) -> Option<String> {
        let s = std::fs::read_to_string(&self.file).ok()?;
        let on = s.split_once("[Desktop Entry]")?.1.lines().skip(1).take_while(|l| !l.starts_with('[')).filter_map(|l| l.split_once('=')).any(|(k, v)| k.trim() == "DBusActivatable" && v.trim() == "true");
        let name = self.file.file_name()?.to_str()?.strip_suffix(".desktop")?;
        // Such a name has at least two parts, of these characters only.
        (on && name.contains('.') && name.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)))).then(|| name.to_owned())
    }
}

fn parse(id: String, file: PathBuf, tags: &[String]) -> Option<App> {
    let s = std::fs::read_to_string(&file).ok()?;
    let body = s.split_once("[Desktop Entry]")?.1;
    let mut kv = HashMap::new();
    for l in body.lines().skip(1).take_while(|l| !l.starts_with('[')) {
        if let Some((k, v)) = l.split_once('=') { kv.entry(k.trim()).or_insert(v.trim()); }
    }
    let on = |k: &str| kv.get(k) == Some(&"true");
    if kv.get("Type") != Some(&"Application") || on("Hidden") || !kv.contains_key("Exec") { return None; }
    if kv.get("TryExec").is_some_and(|t| if t.starts_with('/') { !crate::is_executable(Path::new(t)) } else { crate::find_program(t).is_none() }) { return None; }
    let name = tags.iter().flat_map(|l| [l, l.split('_').next().unwrap_or("")]).find_map(|l| kv.get(format!("Name[{l}]").as_str())).or_else(|| kv.get("Name"))?;
    let mimes: Vec<String> = kv.get("MimeType").map(|m| m.split(';').filter(|s| !s.is_empty()).map(str::to_owned).collect()).unwrap_or_default();
    // Hidden from menus, and nothing says it opens files.
    if on("NoDisplay") && mimes.is_empty() { return None; }
    Some(App { id, name: (*name).to_owned(), icon: kv.get("Icon").unwrap_or(&"application-x-executable").to_string(), file, mimes })
}

/// Every installed app. Reads a few hundred files, so call it off the UI thread.
pub fn installed() -> Vec<App> {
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
        walk(&d, &d, &mut |id, p| if seen.insert(id.clone()) { out.extend(parse(id, p, crate::lang::tags())); });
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

/// Lets the windows of programs the user starts come to the front. The compositor gives a token for each (xdg-activation), which goes to that program alone.
/// `Window::focus` has one for the user's last press or key. The default asks nobody, and programs start as they are.
/// Asking takes a moment, and up to a tenth of a second if there's no answer, so call all of this off the UI thread.
#[derive(Clone, Default)]
pub struct Focus(Option<Arc<Ask>>);
type Ask = dyn Fn(&str) -> Option<String> + Send + Sync;

/// What a program finds its token by: one for Wayland's, one for X11's.
const TOKENS: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];

impl Focus {
    /// `ask` gets the id of the program's desktop file, or nothing where that isn't known.
    pub fn new(ask: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self { Focus(Some(Arc::new(ask))) }
    fn token(&self, id: &str) -> Option<String> { self.0.as_ref().and_then(|a| a(id)).filter(|t| !t.is_empty() && !t.contains('\0')) }

    /// Starts a program that outlives this one and stays out of its terminal. `id` is that of its desktop file, or empty.
    pub fn spawn(&self, cmd: &mut Command, id: &str) -> Result<(), String> { launch(cmd, self.token(id).as_deref()) }
    /// Opens files with their default program, whichever that is. One that's started over D-Bus gets no token this way.
    pub fn open(&self, paths: &[PathBuf]) -> Result<(), String> { self.spawn(Command::new("gio").arg("open").args(paths), "") }
    pub fn open_with(&self, app: &App, paths: &[PathBuf]) -> Result<(), String> {
        let token = self.token(app.id.strip_suffix(".desktop").unwrap_or(&app.id));
        // `gio` has no way to pass a token on to those.
        if let Some(t) = &token && let Some(mut c) = app.bus_name().map(|n| over_bus(&n, t, paths)) && gets_there(&mut c) { return Ok(()); }
        launch(Command::new("gio").arg("launch").arg(&app.file).args(paths), token.as_deref())
    }
}

/// Whether a call is answered, or at least isn't refused right away: a program may take long to start, and it's called already.
/// Whoever calls has to stay for that long, as the bus forgets a call for a program it's still starting otherwise.
fn gets_there(c: &mut Command) -> bool {
    use std::os::unix::process::CommandExt;
    let Ok(mut child) = c.process_group(0).spawn() else { return false };
    let (to, end) = std::sync::mpsc::channel();
    std::thread::spawn(move || to.send(child.wait().is_ok_and(|s| s.success())));
    end.recv_timeout(std::time::Duration::from_secs(1)).unwrap_or(true)
}
/// Has a program show itself or open files, as the desktop entry specification says.
fn over_bus(name: &str, token: &str, paths: &[PathBuf]) -> Command {
    let object = format!("/{}", name.replace('.', "/").replace('-', "_"));
    let mut c = Command::new("busctl");
    c.args(["--user", "--quiet", "call", name, &object, "org.freedesktop.Application"]);
    if paths.is_empty() { c.args(["Activate", "a{sv}"]); } else { c.args(["Open", "asa{sv}"]).arg(paths.len().to_string()).args(paths.iter().map(|p| crate::to_uri(&std::path::absolute(p).unwrap_or_else(|_| p.clone())))); }
    c.args(["2", "activation-token", "s", token, "desktop-startup-id", "s", token]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c
}

fn launch(cmd: &mut Command, token: Option<&str>) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    // One this program was started with itself isn't meant for others.
    for k in TOKENS { match token { Some(t) => cmd.env(k, t), None => cmd.env_remove(k) }; }
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn().map_err(|e| crate::lang::about(cmd.get_program().to_string_lossy(), e))?;
    // Collects it when it ends, so no zombie stays behind.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The token this program was started with, once: what it starts must not find it too. To be called before there are other threads.
pub fn own_token() -> Option<String> {
    let t = std::env::var(TOKENS[0]).ok().filter(|t| !t.is_empty());
    // SAFETY: there are no other threads that could read the environment meanwhile.
    for k in TOKENS { if std::env::var_os(k).is_some() { unsafe { std::env::remove_var(k); } } }
    t
}

/// Starts a program the way `Focus::spawn` does, without a token.
pub fn spawn(cmd: &mut Command) -> Result<(), String> { launch(cmd, None) }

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

pub fn open(paths: &[PathBuf]) -> Result<(), String> { Focus::default().open(paths) }
pub fn open_with(app: &App, paths: &[PathBuf]) -> Result<(), String> { Focus::default().open_with(app, paths) }
pub fn set_default(app: &App, mime: &str) -> Result<(), String> { spawn(Command::new("gio").args(["mime", mime, &app.id])) }

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn a_token_goes_to_one_program_alone() {
        let before = TOKENS.map(std::env::var_os);
        let d = tempfile::tempdir().unwrap();
        let asked = Arc::new(Mutex::new(vec![]));
        let (seen, out) = (asked.clone(), d.path().join("out"));
        let f = Focus::new(move |id| { let mut v = seen.lock().unwrap(); v.push(id.to_owned()); (id != "none").then(|| format!("token {}", v.len())) });
        let say = |f: &Focus, id: &str| {
            std::fs::remove_file(&out).ok();
            let new = d.path().join("new");
            f.spawn(Command::new("sh").args(["-c", "echo \"$XDG_ACTIVATION_TOKEN|$DESKTOP_STARTUP_ID\" > \"$0\"; mv \"$0\" \"$1\""]).arg(&new).arg(&out).env("DESKTOP_STARTUP_ID", "old"), id).unwrap();
            for _ in 0..500 { if let Ok(s) = std::fs::read_to_string(&out) { return s.trim().to_owned(); } std::thread::sleep(std::time::Duration::from_millis(10)); }
            panic!("it never ran");
        };
        assert_eq!([say(&f, "a"), say(&f, ""), say(&f, "none"), say(&Focus::default(), "a")], ["token 1|token 1", "token 2|token 2", "|", "|"]);
        assert_eq!(*asked.lock().unwrap(), ["a", "", "none"]);
        // Not even for a moment in this one.
        assert!(before == TOKENS.map(std::env::var_os));
    }
    #[test]
    fn some_are_started_over_the_bus() {
        let d = tempfile::tempdir().unwrap();
        let app = |id: &str, more: &str| { let file = d.path().join(id); std::fs::write(&file, format!("[Desktop Entry]\nType=Application\nName=x\nExec=x\n{more}\n[Desktop Action a]\nDBusActivatable=true\n")).unwrap(); App { id: id.into(), name: String::new(), icon: String::new(), file, mimes: vec![] } };
        assert_eq!(app("org.x.My-App.desktop", "DBusActivatable = true").bus_name().as_deref(), Some("org.x.My-App"));
        assert_eq!([app("org.x.A.desktop", ""), app("org.x.B.desktop", "DBusActivatable=false"), app("plain.desktop", "DBusActivatable=true"), app("a..b.desktop", "DBusActivatable=true")].map(|a| a.bus_name()), [const { None }; 4]);
        let args = |c: Command| c.get_args().skip(3).map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(args(over_bus("org.x.My-App", "t 1", &["/a b".into(), "/c".into()])), ["org.x.My-App", "/org/x/My_App", "org.freedesktop.Application", "Open", "asa{sv}", "2", "file:///a%20b", "file:///c", "2", "activation-token", "s", "t 1", "desktop-startup-id", "s", "t 1"]);
        assert_eq!(args(over_bus("org.x.A", "t", &[]))[3..6], ["Activate", "a{sv}", "2"]);
    }
}
