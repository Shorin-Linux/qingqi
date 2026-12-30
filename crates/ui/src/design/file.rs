//! What the user sets by hand: one file for all programs that draw with this, and one for each program, which goes before it.
//! The system may have the same two, for everybody. Those of the user go before them.
//!
//! They're read before the window opens and again when they change. Nothing runs in between: the window waits for that along
//! with everything else.

use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

use qingqi_core::{config::{self, Said}, trf};

use super::Design;

/// The folder of the file for everybody, and what it's called there and in a program's own folder.
const SHARED: &str = "qingqi";
const FILE: &str = "design.conf";
/// Nobody writes more than this by hand, nor wants to be told of more mistakes.
const MOST: u64 = 64 << 10;
const TOLD: usize = 20;
/// Some programs move a file away before they write the new one. Nothing takes longer than that to show, however often it changes meanwhile.
const SETTLE: Duration = Duration::from_millis(100);

/// A key, the least and the most it can be, what it's divided by, and where it goes. One with four numbers has four places.
pub type Key = (&'static str, f32, f32, f32, fn(&mut Design) -> &mut [f32]);
pub const KEYS: [Key; 9] = [
    ("corner-smoothing", 0.0, 1.0, 1.0, |d| std::slice::from_mut(&mut d.smoothing)),
    ("menu-open-ms", 0.0, 1000.0, 1000.0, |d| std::slice::from_mut(&mut d.open)),
    ("menu-open-scale", 0.5, 1.0, 1.0, |d| std::slice::from_mut(&mut d.open_from)),
    // Past 0 or 1 it would be larger than the room it has.
    ("menu-open-curve", 0.0, 1.0, 1.0, |d| &mut d.open_ease),
    ("menu-text-ms", 0.0, 1000.0, 1000.0, |d| std::slice::from_mut(&mut d.ink)),
    ("menu-text-from", 0.0, 1.0, 1.0, |d| std::slice::from_mut(&mut d.ink_from)),
    ("menu-close-ms", 0.0, 1000.0, 1000.0, |d| std::slice::from_mut(&mut d.close)),
    ("menu-close-scale", 0.5, 1.0, 1.0, |d| std::slice::from_mut(&mut d.close_to)),
    ("menu-background-opacity", 0.0, 1.0, 1.0, |d| std::slice::from_mut(&mut d.ground)),
];

/// Takes what `s` says into `d`. Says what's wrong with it, by line. What's wrong stays as it was before the file.
pub fn read(s: &str, d: &mut Design) -> Vec<(usize, String)> {
    let (mut wrong, mut below) = (vec![], *d);
    for (i, l) in s.trim_start_matches('\u{feff}').lines().enumerate() {
        let l = l.split('#').next().unwrap_or_default().trim();
        if l.is_empty() { continue; }
        let short = |s: &str| s.escape_debug().take(40).collect::<String>();
        let Some((k, v)) = l.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else { wrong.push((i + 1, trf!("should be “name = value”: {}", "应为“名称 = 值”：{}", short(l)))); continue };
        let Some((_, low, high, per, at)) = KEYS.iter().find(|x| x.0 == k) else { wrong.push((i + 1, trf!("no such setting: {}", "没有这一项：{}", short(k)))); continue };
        let to = at(d);
        let n: Option<Vec<f32>> = v.split_whitespace().map(|n| n.parse().ok().filter(|n| (*low..=*high).contains(n)).map(|n: f32| n / per)).collect();
        if let Some(n) = n.filter(|n| n.len() == to.len()) { to.copy_from_slice(&n); continue; }
        wrong.push((i + 1, match to.len() { 1 => trf!("{k} should be a number from {low} to {high}, ignored", "{k} 应为 {low} 到 {high} 之间的数字，已忽略"), n => trf!("{k} should be {n} numbers from {low} to {high}, ignored", "{k} 应为 {n} 个 {low} 到 {high} 之间的数字，已忽略") }));
        to.copy_from_slice(at(&mut below));
    }
    wrong
}

fn text(p: &Path) -> Said { config::text(p, MOST) }

/// The names by which this path is found, each with the folder it's in: its own, those of links it leads through, and the first one that isn't there. It leads elsewhere, or somewhere at all, once one of them changes.
fn ways(p: &Path) -> Vec<(PathBuf, OsString)> {
    let (mut out, mut links) = (vec![], 0);
    let mut left: Vec<OsString> = p.components().rev().map(|c| c.as_os_str().to_owned()).collect();
    let mut at = PathBuf::new();
    while let Some(n) = left.pop() {
        // There's no link in what it has come through, so the way back is the same.
        match Path::new(&n).components().next() { Some(Component::Normal(_)) => {} Some(Component::ParentDir) => { at.pop(); continue; } _ => { at.push(&n); continue; } }
        let next = at.join(&n);
        match next.symlink_metadata() {
            Ok(m) if m.is_symlink() => {
                out.push((at.clone(), n));
                links += 1;
                // No system follows more links than that.
                let Some(to) = next.read_link().ok().filter(|_| links <= 40) else { return out };
                left.extend(to.components().rev().map(|c| c.as_os_str().to_owned()));
            }
            Ok(_) => { if left.is_empty() { out.push((at.clone(), n)); } at = next; }
            // Any other trouble may be a dead server's, which isn't asked twice.
            Err(e) => { if e.kind() == ErrorKind::NotFound { out.push((at, n)); } return out; }
        }
    }
    out
}

/// The files, what they said last, and what they're laid over.
pub(super) struct Files { paths: Vec<PathBuf>, said: Vec<Said> }
impl Files {
    pub fn new() -> Self { Self::of(config::all_dirs().iter().flat_map(|d| [SHARED, qingqi_core::name()].map(|n| d.join(n).join(FILE))).collect()) }
    fn of(paths: Vec<PathBuf>) -> Self { Files { said: vec![Default::default(); paths.len()], paths } }
    /// Reads them again. Says whether anything is new, and what's wrong with that. If something `came` meanwhile, it may have been half of it, and doesn't count.
    pub fn look(&mut self, came: impl Fn() -> bool) -> Option<Vec<String>> {
        let now: Vec<Said> = self.paths.iter().map(|p| text(p)).collect();
        if came() || now == self.said { return None; }
        let old = std::mem::replace(&mut self.said, now);
        let mut d = Design::default();
        // What was said before isn't said again because of the other one.
        Some(self.paths.iter().zip(&self.said).zip(&old).filter(|((_, s), o)| s != o).flat_map(|((p, s), _)| s.1.iter().map(|e| format!("{}: {e}", p.display())).chain(read(&s.0, &mut d).into_iter().take(TOLD).map(|(l, e)| format!("{}:{l}: {e}", p.display()))).collect::<Vec<_>>()).collect())
    }
    /// What they make of what the program would have on its own.
    pub fn over(&self, base: Design) -> Design { let mut d = base; for s in &self.said { read(&s.0, &mut d); } d }
}

/// Tells when they may have changed.
pub(crate) struct Watch { fd: OwnedFd, ways: Vec<(i32, PathBuf, OsString)>, due: Option<Instant>, /** Those somebody is writing. */ open: Vec<(i32, OsString)> }
impl Watch {
    pub fn new() -> Option<Self> { let mut w = Watch { fd: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).ok()?, ways: vec![], due: None, open: vec![] }; w.follow(&super::paths()); Some(w) }
    pub fn fd(&self) -> &OwnedFd { &self.fd }
    /// Watches where they are by now.
    fn follow(&mut self, paths: &[PathBuf]) {
        let f = WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::MOVED_FROM | WatchFlags::MOVED_TO | WatchFlags::MODIFY | WatchFlags::CLOSE_WRITE | WatchFlags::ATTRIB | WatchFlags::DELETE_SELF | WatchFlags::MOVE_SELF | WatchFlags::ONLYDIR;
        let now: Vec<_> = paths.iter().flat_map(|p| ways(p)).filter_map(|(d, n)| Some((inotify::add_watch(&self.fd, &d, f).ok()?, d, n))).collect();
        // The same folder has the same number as before.
        for (wd, ..) in std::mem::replace(&mut self.ways, now) { if !self.ways.iter().any(|w| w.0 == wd) { inotify::remove_watch(&self.fd, wd).ok(); } }
        self.open.retain(|o| self.ways.iter().any(|w| (w.0, &w.2) == (o.0, &o.1)));
    }
    /// Takes in what has happened. Most of it is about other files in those folders.
    pub fn hear(&mut self) {
        let mut buf = [MaybeUninit::uninit(); 4096];
        let mut r = inotify::Reader::new(&self.fd, &mut buf);
        let mut ours = false;
        while let Ok(e) = r.next() {
            let n = e.file_name().map(|n| <OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(n.to_bytes()));
            // Without a name it's about the folder itself, or there was too much to tell. What happens to its own times and rights changes nothing.
            use inotify::ReadFlags as R;
            if let Some(n) = n.filter(|n| self.ways.iter().any(|w| w.0 == e.wd() && w.2 == *n)) {
                // It's whole once it's closed, and another one in its place is from the start. An empty new one is only about to be written.
                let begun = e.events().contains(R::MODIFY) || e.events().contains(R::CREATE) && self.ways.iter().any(|w| w.0 == e.wd() && w.2 == n && w.1.join(n).symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == 0));
                if begun || e.events().intersects(R::CREATE | R::CLOSE_WRITE | R::MOVED_FROM | R::MOVED_TO | R::DELETE) { self.open.retain(|o| o.0 != e.wd() || o.1 != n); }
                if begun { self.open.push((e.wd(), n.to_owned())); }
            } else if e.events().contains(R::QUEUE_OVERFLOW) { self.open.clear(); }
            ours |= match n { Some(n) => self.ways.iter().any(|w| w.0 == e.wd() && w.2 == n), None => e.events().contains(inotify::ReadFlags::QUEUE_OVERFLOW) || !e.events().contains(inotify::ReadFlags::ATTRIB) && self.ways.iter().any(|w| w.0 == e.wd()) };
        }
        if ours { self.due.get_or_insert_with(|| Instant::now() + SETTLE); }
    }
    /// Whether there's more to hear.
    fn stirs(&self) -> bool { rustix::io::ioctl_fionread(&self.fd).is_ok_and(|n| n > 0) }
    /// Watches where they are by now, and says whether nothing happened to them meanwhile. That it no longer watches something is told as well, and means nothing.
    fn settled(&mut self, paths: &[PathBuf]) -> bool { self.follow(paths); self.hear(); self.due.is_none() }
    /// When to read them again. Not as long as one is being written: it tells when that's done.
    pub fn next(&self) -> Option<Instant> { self.due.filter(|_| self.open.is_empty()) }
    /// Reads them again once it's time. True if everything has to be drawn anew.
    pub fn due(&mut self, now: Instant) -> bool {
        if self.next().is_none_or(|t| t > now) { return false; }
        self.due = None;
        // Before it's read, so nothing happens in between.
        if !self.settled(&super::paths()) { return false; }
        // What comes while it's read is heard of next, and read then.
        super::load_unless(|| self.stirs())
    }
}

impl Files { pub fn paths(&self) -> Vec<PathBuf> { self.paths.clone() } }

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    /// Nothing that can be set is as it is by default.
    fn odd() -> Design { Design { smoothing: 0.9, open: 0.9, open_from: 0.6, open_ease: [0.9, 0.1, 0.9, 0.1], ink: 0.9, ink_from: 0.9, close: 0.9, close_to: 0.6, ground: 0.6, ..Default::default() } }
    fn of(s: &str) -> (Design, Vec<usize>) { let mut d = Design::default(); let w = read(s, &mut d); (d, w.into_iter().map(|w| w.0).collect()) }

    #[test]
    fn the_example_says_the_defaults() {
        let s = include_str!("../../../../data/design.conf");
        // As it is it changes nothing.
        assert_eq!(of(s), (Design::default(), vec![]));
        let on: Vec<_> = s.lines().filter_map(|l| l.strip_prefix('#')).filter(|l| !l.starts_with(' ')).collect();
        assert_eq!(on.iter().map(|l| l.split(" = ").next().unwrap()).collect::<Vec<_>>(), KEYS.map(|k| k.0));
        let mut d = odd();
        assert_eq!((read(&on.join("\n"), &mut d), d), (vec![], Design::default()));
        // The ranges it names are the real ones.
        for (k, low, high, ..) in KEYS { let up = s.split_once(&format!("#{k} = ")).unwrap().0.rsplit("\n\n").next().unwrap(); assert!(up.contains(&format!("{low} 到 {high}")) && up.contains(&format!("{low} to {high}")), "{k}"); }
    }
    #[test]
    fn each_key_stands_on_its_own() {
        let base = Design::default();
        assert_eq!(of("corner-smoothing=0\r\nmenu-open-ms = 200 # slow\r\n\r\n#menu-close-ms = 5\r\n"), (Design { smoothing: 0.0, open: 0.2, ..base }, vec![]));
        assert_eq!(of("\u{feff}menu-open-curve = 0  0.5\t1 1\nwhat = 1\nmenu-close-ms\nmenu-text-from = x\nmenu-close-scale = 0.5"), (Design { open_ease: [0.0, 0.5, 1.0, 1.0], close_to: 0.5, ..base }, vec![2, 3, 4]));
        // A mistake doesn't leave what came before it.
        assert_eq!(of("menu-open-ms = 300\nmenu-open-ms = fast\nmenu-text-ms = 0"), (Design { ink: 0.0, ..base }, vec![2]));
        assert_eq!(of("menu-open-curve = 0 0 1\nmenu-open-curve = 0 0 1 1 1\nmenu-open-curve = 0 0 1 1.1\nmenu-open-ms = 1 2\nmenu-open-ms =\n= 3\n=\nMenu-Open-Ms = 4"), (base, (1..=8).collect()));
    }
    #[test]
    fn only_numbers_in_range_count() {
        for (k, low, high, per, at) in KEYS {
            let n = at(&mut Design::default()).len();
            let try_ = |v: &str| { let mut d = odd(); let w = read(&format!("{k} = {}", vec![v; n].join(" ")), &mut d); (at(&mut d).to_vec(), w.len()) };
            for v in [low, high] { assert_eq!(try_(&v.to_string()), (vec![v / per; n], 0), "{k} {v}"); }
            // What was there before the file stays.
            for v in ["NaN", "nan", "inf", "-inf", "infinity", "1e99", "-1e99", "-0.001", "1000.1", "0x1", "1,5", "½"] { assert_eq!(try_(v), (at(&mut odd()).to_vec(), 1), "{k} {v}"); }
        }
    }
    #[test]
    fn a_program_goes_before_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let (all, own) = (dir.path().join("qingqi/design.conf"), dir.path().join("x/design.conf"));
        let mut f = Files::of(vec![all.clone(), own.clone()]);
        let base = Design { smoothing: 0.0, ..Default::default() };
        let look = |f: &mut Files| f.look(|| false);
        assert!(look(&mut f).is_none() && f.over(base) == base);
        for p in [&all, &own] { std::fs::create_dir(p.parent().unwrap()).unwrap(); }
        std::fs::write(&all, "menu-background-opacity = 0.27\nmenu-close-ms = 50\n").unwrap();
        assert!(f.look(|| true).is_none());
        assert_eq!((look(&mut f), look(&mut f), f.over(base)), (Some(vec![]), None, Design { ground: 0.27, close: 0.05, ..base }));
        // Only what's wrong in the one that's new is said. It leaves what everybody has.
        std::fs::write(&own, "menu-background-opacity = 7\nmenu-close-ms = 0\ncorner-smoothing = 1").unwrap();
        assert_eq!((look(&mut f).unwrap().len(), f.over(base)), (1, Design { ground: 0.27, close: 0.0, smoothing: 1.0, ..base }));
        std::fs::write(&all, "x").unwrap();
        assert_eq!((look(&mut f).unwrap().iter().map(|l| l.contains("qingqi/design.conf:1:")).collect::<Vec<_>>(), f.over(base)), (vec![true], Design { close: 0.0, smoothing: 1.0, ..base }));
        std::fs::remove_file(&own).unwrap();
        std::fs::remove_file(&all).unwrap();
        assert_eq!((look(&mut f), f.over(base)), (Some(vec![]), base));
    }
    /// With its folder there, the one above is no longer watched. That's no reason not to read it.
    #[test]
    fn a_folder_and_its_file_come_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = [dir.path().join("new").join(FILE)];
        let mut w = Watch { fd: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap(), ways: vec![], due: None, open: vec![] };
        w.follow(&p);
        std::fs::create_dir(p[0].parent().unwrap()).unwrap();
        std::fs::write(&p[0], "menu-open-ms = 1").unwrap();
        w.hear();
        assert!(w.due.take().is_some());
        assert!(w.settled(&p) && !w.stirs());
        std::fs::write(&p[0], "menu-open-ms = 2").unwrap();
        assert!(!w.settled(&p));
    }
    /// The system's two, then the user's two. A mistake leaves what the one before it says.
    #[test]
    fn the_system_goes_before_nobody() {
        let dir = tempfile::tempdir().unwrap();
        let p: Vec<PathBuf> = ["1", "2", "3", "4"].iter().map(|n| dir.path().join(n)).collect();
        let mut f = Files::of(p.clone());
        for (p, s) in p.iter().zip(["menu-open-ms = 1\nmenu-text-ms = 1\nmenu-close-ms = 1\ncorner-smoothing = 0.1", "menu-open-ms = 2\nmenu-text-ms = 2\nmenu-close-ms = 2", "menu-open-ms = 3\nmenu-text-ms = 3", "menu-open-ms = 4\nmenu-text-ms = x"]) { std::fs::write(p, s).unwrap(); }
        assert_eq!(f.look(|| false).unwrap().len(), 1);
        assert_eq!(f.over(Design::default()), Design { open: 0.004, ink: 0.003, close: 0.002, smoothing: 0.1, ..Default::default() });
        std::fs::remove_file(&p[3]).unwrap();
        std::fs::remove_file(&p[2]).unwrap();
        assert_eq!((f.look(|| false), f.over(Design::default()).open), (Some(vec![]), 0.002));
    }
    #[test]
    fn every_way_to_it_is_known() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().canonicalize().unwrap();
        for n in ["a", "b", "c"] { std::fs::create_dir(d.join(n)).unwrap(); }
        let look = |n: &str| ways(&d.join(n)).iter().map(|(p, n)| format!("{}/{}", p.strip_prefix(&d).unwrap().display(), n.display())).collect::<Vec<_>>();
        std::fs::write(d.join("c/f"), "").unwrap();
        symlink("../b/f", d.join("a/f")).unwrap();
        // It isn't there yet, and then it's a link itself.
        assert_eq!(look("a/f"), ["a/f", "b/f"]);
        symlink(d.join("c/f"), d.join("b/f")).unwrap();
        assert_eq!((look("a/f"), look("c/f"), look("c/none")), (vec!["a/f".into(), "b/f".into(), "c/f".into()], vec!["c/f".into()], vec!["c/none".into()]));
        // The first folder that isn't there is what comes.
        symlink(d.join("c/no/where/f"), d.join("a/g")).unwrap();
        assert_eq!((look("a/g"), look("none/f")), (vec!["a/g".to_owned(), "c/no".into()], vec!["/none".to_owned()]));
        // The folder itself may be a link that's turned to another one.
        symlink("c", d.join("l")).unwrap();
        assert_eq!(look("l/f"), ["/l", "c/f"]);
        symlink("h", d.join("a/h")).unwrap();
        assert_eq!(look("a/h").len(), 41);
        // A file where a folder should be.
        assert!(look("c/f/g").is_empty());
    }
    #[test]
    fn it_is_heard_of_however_it_changes() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().canonicalize().unwrap();
        let p = [d.join("q/f"), d.join("x/f")];
        let mut w = Watch { fd: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap(), ways: vec![], due: None, open: vec![] };
        w.follow(&p);
        let mut heard = |what: &str, f: &dyn Fn()| { f(); w.hear(); let r = w.due.take().is_some(); w.follow(&p); assert!({ w.hear(); w.due.is_none() }, "{what}: once"); r };
        assert!(!heard("another file", &|| std::fs::write(d.join("other"), "").unwrap()));
        assert!(heard("its folder comes", &|| std::fs::create_dir(d.join("q")).unwrap()));
        assert!(heard("it comes", &|| std::fs::write(d.join("q/f"), "1").unwrap()));
        assert!(!heard("one beside it", &|| std::fs::write(d.join("q/g"), "1").unwrap()));
        assert!(heard("it's written", &|| std::fs::write(d.join("q/f"), "2").unwrap()));
        assert!(heard("it's replaced", &|| std::fs::rename(d.join("q/g"), d.join("q/f")).unwrap()));
        assert!(heard("the folder goes", &|| std::fs::remove_dir_all(d.join("q")).unwrap()));
        std::fs::create_dir_all(d.join("far/a")).unwrap();
        std::fs::create_dir_all(d.join("far/b")).unwrap();
        assert!(heard("the folder is a link", &|| symlink("far/a", d.join("q")).unwrap()));
        assert!(heard("in what it leads to", &|| std::fs::write(d.join("far/a/f"), "1").unwrap()));
        assert!(heard("the link is turned", &|| { symlink("far/b", d.join("n")).unwrap(); std::fs::rename(d.join("n"), d.join("q")).unwrap(); }));
        assert!(!heard("where it led before", &|| std::fs::write(d.join("far/a/f"), "2").unwrap()));
        assert!(heard("the other one's folder", &|| std::fs::create_dir(d.join("x")).unwrap()));
        assert!(heard("the other one", &|| std::fs::write(d.join("x/f"), "2").unwrap()));
    }
    #[test]
    fn a_change_shows_soon_but_never_half() {
        let dir = tempfile::tempdir().unwrap();
        let p = [dir.path().canonicalize().unwrap().join("f")];
        let mut w = Watch { fd: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap(), ways: vec![], due: None, open: vec![] };
        w.follow(&p);
        // Written over and over, it's read when it would have been after the first time.
        std::fs::write(&p[0], "1").unwrap();
        w.hear();
        let first = w.next().unwrap();
        for i in 0..5 { std::thread::sleep(Duration::from_millis(5)); std::fs::write(&p[0], i.to_string()).unwrap(); assert!(w.stirs()); w.hear(); assert_eq!(w.next(), Some(first)); }
        // While somebody writes nobody reads, and then at once.
        for new in [false, true] {
            if new { std::fs::remove_file(&p[0]).unwrap(); }
            let mut f = std::fs::File::create(&p[0]).unwrap();
            w.hear();
            assert!(w.next().is_none(), "{new}");
            f.write_all(b"half").unwrap();
            w.hear();
            assert!(w.next().is_none() && !w.due(first + SETTLE));
            drop(f);
            w.hear();
            assert_eq!(w.next(), Some(first));
        }
        // One that's replaced meanwhile is whole.
        let _f = std::fs::File::create(&p[0]).unwrap();
        std::fs::write(p[0].with_extension("new"), "2").unwrap();
        std::fs::rename(p[0].with_extension("new"), &p[0]).unwrap();
        w.hear();
        assert_eq!(w.next(), Some(first));
    }
    #[test]
    fn whatever_is_in_its_place_is_survived() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        assert_eq!((text(&p), text(&p.join("g"))), Default::default());
        std::fs::create_dir(&p).unwrap();
        assert!(text(&p).1.is_some());
        std::fs::remove_dir(&p).unwrap();
        for (v, there) in [(&b""[..], ""), (b"corner-smoothing = 0\xff\n", "corner-smoothing = 0\u{fffd}\n"), (b"\0\0", "\0\0")] { std::fs::write(&p, v).unwrap(); assert_eq!(text(&p), (there.into(), None)); of(there); }
        std::fs::write(&p, "corner-smoothing = 0\n".repeat(1 << 20)).unwrap();
        let (s, e) = text(&p);
        assert!(s.len() as u64 <= MOST && s.ends_with(" = 0") && e.is_some());
        std::fs::write(&p, vec![b'x'; 1 << 20]).unwrap();
        assert_eq!(text(&p).0, "");
        for odd in ["/dev/zero", "/dev/tty", "/proc/self/mem"] { std::fs::remove_file(&p).ok(); std::os::unix::fs::symlink(odd, &p).unwrap(); let (s, e) = text(&p); assert!(s.is_empty() && e.is_some(), "{odd}"); }
        std::fs::remove_file(&p).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&p).status().unwrap().success());
        assert!(text(&p).1.is_some());
    }
}
