//! Opening files: installed apps and which types they take.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock, atomic::{AtomicUsize, Ordering::SeqCst}, mpsc};
use std::time::Duration;

use crate::{count, trf};

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub file: PathBuf,
    pub mimes: Vec<String>,
}

impl App {
    /// What it's called on D-Bus, if it's started that way, and whether it's a Flatpak.
    fn bus(&self) -> Option<(String, bool)> {
        let s = std::fs::read_to_string(&self.file).ok()?;
        let keys: Vec<(&str, &str)> = s.split_once("[Desktop Entry]")?.1.lines().skip(1).take_while(|l| !l.starts_with('[')).filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim())).collect();
        let name = self.file.file_name()?.to_str()?.strip_suffix(".desktop")?;
        // Such a name has at least two parts, of these characters only.
        let valid = name.contains('.') && name.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)));
        (valid && keys.contains(&("DBusActivatable", "true"))).then(|| (name.to_owned(), keys.iter().any(|k| k.0 == "X-Flatpak")))
    }
    /// Its id without the ending, as others know it. For `kde/a.desktop` that's `kde-a`.
    pub fn short_id(&self) -> &str { self.id.strip_suffix(".desktop").unwrap_or(&self.id) }
    pub fn bus_name(&self) -> Option<String> { self.bus().map(|b| b.0) }
    /// The name if it can be given these files as they are. GLib shares them with a Flatpak first, and has addresses of its own for what's on a server.
    fn takes_over_bus(&self, paths: &[PathBuf]) -> Option<String> {
        let (name, flatpak) = self.bus()?;
        let far = |p: &PathBuf| std::path::absolute(p).is_ok_and(|p| p.starts_with("/run/user") || p.starts_with(crate::home().join(".gvfs")));
        (paths.is_empty() || !flatpak && !paths.iter().any(far)).then_some(name)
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

/// Lets the windows of programs the user starts come to the front. The compositor gives a token (xdg-activation) for what one action starts, which goes to those programs alone.
/// `Window::focus` has one for the user's last press or key. The default asks nobody, and programs start as they are.
/// Asking takes a moment, and up to a tenth of a second if there's no answer, so call all of this off the UI thread, and have a `Busy` until it's done.
/// It's a nicety: whatever isn't sure to start the same program the same way is left to `gio`, without a token if need be.
#[derive(Clone, Default)]
pub struct Focus(Option<Arc<(Box<Ask>, OnceLock<Option<String>>)>>);
type Ask = dyn Fn(&str) -> Option<String> + Send + Sync;

fn usable(token: &String) -> bool { !token.is_empty() && !token.contains('\0') }

/// What a program finds its token by: one for Wayland's, one for X11's.
const TOKENS: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];

impl Focus {
    /// `ask` gets the id of the program's desktop file, or nothing where that isn't known. It's called once at most.
    pub fn new(ask: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self { Focus(Some(Arc::new((Box::new(ask), OnceLock::new())))) }
    fn token(&self, id: &str) -> Option<&str> { let f = self.0.as_ref()?; f.1.get_or_init(|| (f.0)(id).filter(usable)).as_deref() }

    /// Asks already, for the program that will be shown while it starts: `id` is only worked out if nothing has been asked yet. What follows gets that token, and it may well be a guess, as with `open`.
    pub fn ask(&self, id: impl FnOnce() -> String) { if let Some(f) = &self.0 { f.1.get_or_init(|| (f.0)(&id()).filter(usable)); } }

    /// Starts a program that outlives this one and stays out of its terminal. `id` is that of its desktop file, or empty.
    pub fn spawn(&self, cmd: &mut Command, id: &str) -> Result<Started, String> { launch(cmd, self.token(id)).map(|()| Started(None)) }
    /// Opens files with their default program, whichever that is, so `ask` first if it's known. One that's started over D-Bus gets no token this way.
    pub fn open(&self, paths: &[PathBuf]) -> Result<Started, String> { self.spawn(Command::new("gio").arg("open").args(paths), "") }
    /// Opens a file with its default program, which the system has said is this one.
    pub fn open_by_default(&self, app: &App, path: &PathBuf) -> Result<Started, String> {
        let paths = std::slice::from_ref(path);
        let token = self.token_for(app);
        if token.is_some() && let Some(s) = over_bus(app, token, paths) { return Ok(s); }
        launch(Command::new("gio").arg("open").args(paths), token).map(|()| Started(None))
    }
    pub fn open_with(&self, app: &App, paths: &[PathBuf]) -> Result<Started, String> {
        let token = self.token_for(app);
        // Without a token too: `gio launch` is gone before the bus has started the program, and some buses forget the call then.
        if let Some(s) = over_bus(app, token, paths) { return Ok(s); }
        launch(Command::new("gio").arg("launch").arg(&app.file).args(paths), token).map(|()| Started(None))
    }
    fn token_for(&self, app: &App) -> Option<&str> { self.token(app.short_id()) }
}

/// Something that's on its way, whatever becomes of this program.
pub struct Started(Option<mpsc::Receiver<Result<(), String>>>);
impl Started {
    /// What it said against it, if it's asked over D-Bus. Waits for its answer, but one that takes very long isn't a refusal.
    pub fn outcome(self) -> Result<(), String> { self.0.map_or(Ok(()), |r| r.recv_timeout(Duration::from_secs(20)).unwrap_or(Ok(()))) }
}

static BUSY: AtomicUsize = AtomicUsize::new(0);
/// While there's one of these, something the user started isn't on its way yet, and the program stays for a moment after its window has closed.
pub struct Busy(());
impl Busy {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self { BUSY.fetch_add(1, SeqCst); Busy(()) }
    pub fn any() -> bool { BUSY.load(SeqCst) > 0 }
}
impl Clone for Busy { fn clone(&self) -> Self { Busy::new() } }
impl Drop for Busy { fn drop(&mut self) { BUSY.fetch_sub(1, SeqCst); } }

fn busctl() -> Command { let mut c = Command::new("busctl"); c.arg("--user").env("LC_ALL", "C").env_remove("LANGUAGE").stdin(Stdio::null()); c }
/// Whether there's a program by that name on the session's bus, or one the bus can start.
fn is_there(name: &str) -> bool {
    let ask = |what: &[&str]| busctl().args(["--timeout=2", "call", "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus"]).args(what).stderr(Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    ask(&["NameHasOwner", "s", name]).trim() == "b true" || ask(&["ListActivatableNames"]).contains(&format!("\"{name}\""))
}
/// Has a program started over D-Bus show itself or open files. None if it isn't one, or isn't there. Once a call is out it's never made again.
fn over_bus(app: &App, token: Option<&str>, paths: &[PathBuf]) -> Option<Started> {
    let name = app.takes_over_bus(paths).filter(|n| is_there(n))?;
    call(request(&name, token, paths), match paths.len() { 0 => trf!("“{}” didn't start", "“{}”没有启动", app.name), n => count!(n, "“{}” didn't open this file", "“{}” didn't open these files", "“{}”没有打开这个文件", app.name) })
}
/// As the desktop entry specification says.
fn request(name: &str, token: Option<&str>, paths: &[PathBuf]) -> Command {
    let object = format!("/{}", name.replace('.', "/").replace('-', "_"));
    let mut c = busctl();
    c.args(["--quiet", "call", name, &object, "org.freedesktop.Application"]);
    if paths.is_empty() { c.args(["Activate", "a{sv}"]); } else { c.args(["Open", "asa{sv}"]).arg(paths.len().to_string()).args(paths.iter().map(|p| crate::to_uri(&std::path::absolute(p).unwrap_or_else(|_| p.clone())))); }
    match token { Some(t) => c.args(["2", "activation-token", "s", t, "desktop-startup-id", "s", t]), None => c.arg("0") };
    c
}
/// Makes a call. It's a process of its own that waits for the answer, as the bus forgets a call for a program it's still starting when the caller goes. None if it can't be made. If it's refused, `no` is what the user is told: what the bus says is meant for programs.
fn call(mut c: Command, no: String) -> Option<Started> {
    use std::os::unix::process::CommandExt;
    let child = c.stdout(Stdio::null()).stderr(Stdio::piped()).process_group(0).spawn().ok()?;
    let (to, end) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok(o) = child.wait_with_output() else { return };
        to.send(if o.status.success() || left(&String::from_utf8_lossy(&o.stderr)) { Ok(()) } else { Err(no) }).ok();
    });
    Some(Started(Some(end)))
}

/// Whether the program was gone before it answered. It may well have done what it was asked, and it isn't a refusal. In the words of dbus-daemon and dbus-broker.
fn left(says: &str) -> bool { ["Message recipient disconnected from message bus without replying", "Remote peer disconnected"].contains(&says.trim().trim_start_matches("Call failed: ")) }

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

pub fn open(paths: &[PathBuf]) -> Result<(), String> { Focus::default().open(paths).map(drop) }
pub fn open_with(app: &App, paths: &[PathBuf]) -> Result<(), String> { Focus::default().open_with(app, paths).map(drop) }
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
        let f = move || { let seen = seen.clone(); Focus::new(move |id| { let mut v = seen.lock().unwrap(); v.push(id.to_owned()); (id != "none").then(|| format!("token {}", v.len())) }) };
        let say = |f: &Focus, id: &str| {
            std::fs::remove_file(&out).ok();
            let new = d.path().join("new");
            f.spawn(Command::new("sh").args(["-c", "echo \"$XDG_ACTIVATION_TOKEN|$DESKTOP_STARTUP_ID\" > \"$0\"; mv \"$0\" \"$1\""]).arg(&new).arg(&out).env("DESKTOP_STARTUP_ID", "old"), id).unwrap();
            for _ in 0..500 { if let Ok(s) = std::fs::read_to_string(&out) { return s.trim().to_owned(); } std::thread::sleep(std::time::Duration::from_millis(10)); }
            panic!("it never ran");
        };
        let (one, none) = (f(), f());
        // All that one action starts shares one, and there's one wait for it at most.
        assert_eq!([say(&one, "a"), say(&one, "b"), say(&f(), ""), say(&none, "none"), say(&none, "a"), say(&Focus::default(), "a")], ["token 1|token 1", "token 1|token 1", "token 2|token 2", "|", "|", "|"]);
        assert_eq!(*asked.lock().unwrap(), ["a", "", "none"]);
        // The first to know the program says so, and it's only worked out for that.
        let early = f();
        early.ask(|| "b".into());
        early.ask(|| panic!());
        assert_eq!([say(&early, ""), say(&early, "c")], ["token 4|token 4"; 2]);
        assert_eq!(asked.lock().unwrap().last().unwrap(), "b");
        Focus::default().ask(|| panic!());
        // Not even for a moment in this one.
        assert!(before == TOKENS.map(std::env::var_os));
    }
    #[test]
    fn some_are_started_over_the_bus() {
        let d = tempfile::tempdir().unwrap();
        let app = |id: &str, more: &str| { let file = d.path().join(id); std::fs::write(&file, format!("[Desktop Entry]\nType=Application\nName=x\nExec=x\n{more}\n[Desktop Action a]\nDBusActivatable=true\n")).unwrap(); App { id: id.into(), name: String::new(), icon: String::new(), file, mimes: vec![] } };
        assert_eq!(app("org.x.My-App.desktop", "DBusActivatable = true").bus_name().as_deref(), Some("org.x.My-App"));
        assert_eq!([app("org.x.A.desktop", ""), app("org.x.B.desktop", "DBusActivatable=false"), app("plain.desktop", "DBusActivatable=true"), app("a..b.desktop", "DBusActivatable=true")].map(|a| a.bus_name()), [const { None }; 4]);
        let flatpak = app("org.x.C.desktop", "DBusActivatable=true\nX-Flatpak=org.x.C");
        assert_eq!((flatpak.takes_over_bus(&["/a".into()]), flatpak.takes_over_bus(&[]).as_deref()), (None, Some("org.x.C")));
        let usual = app("org.x.D.desktop", "DBusActivatable=true");
        assert_eq!([&["/a"][..], &["/a", "/run/user/1000/gvfs/smb-share:server=h,share=s/a"]].map(|v| usual.takes_over_bus(&v.iter().map(PathBuf::from).collect::<Vec<_>>()).is_some()), [true, false]);
        let args = |c: Command| c.get_args().skip(3).map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(args(request("org.x.My-App", Some("t 1"), &["/a b".into(), "/c".into()])), ["org.x.My-App", "/org/x/My_App", "org.freedesktop.Application", "Open", "asa{sv}", "2", "file:///a%20b", "file:///c", "2", "activation-token", "s", "t 1", "desktop-startup-id", "s", "t 1"]);
        assert!(left("Call failed: Message recipient disconnected from message bus without replying\n") && left("Call failed: Remote peer disconnected\n") && !left("Call failed: The disk was disconnected\n") && !left(""));
        assert_eq!(args(request("org.x.A", None, &[]))[3..], ["Activate", "a{sv}", "0"]);
    }
}
