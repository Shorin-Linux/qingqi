//! Settings in files of lines like `name=value`: what the system says for everybody, and what the user has changed of it.
//!
//! The system's are in `XDG_CONFIG_DIRS`, by the names the user's have in `~/.config`. Each only has to say what it wants otherwise.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::lang::tr;

/// Nobody writes more than this, by hand or otherwise.
const MOST: u64 = 1 << 20;

/// The system's folders for settings, the most important first.
pub fn dirs() -> Vec<PathBuf> { split(std::env::var_os("XDG_CONFIG_DIRS").filter(|s| !s.is_empty()).unwrap_or_else(|| "/etc/xdg".into())) }
/// Those that depend on where the program was started don't count.
fn split(s: std::ffi::OsString) -> Vec<PathBuf> { std::env::split_paths(&s).filter(|p| p.is_absolute()).collect() }
/// Every folder there may be settings in, where each counts more than those before it. The user's own is the last one.
pub fn all_dirs() -> Vec<PathBuf> { dirs().into_iter().rev().chain([crate::config_dir()]).collect() }

/// What's in a file, and what's wrong with it as a whole. Nothing is if there's none.
pub type Said = (String, Option<String>);
/// No more than `most` of it, and only whole lines then.
pub fn text(p: &Path, most: u64) -> Said {
    // Something that isn't a file could keep the window waiting.
    let f = match std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK).open(p) { Ok(f) => f, Err(e) => return (String::new(), (!matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)).then(|| e.to_string())) };
    if !f.metadata().is_ok_and(|m| m.is_file()) { return (String::new(), Some(tr("not a file", "不是文件").into())); }
    let mut v = vec![];
    if let Err(e) = f.take(most + 1).read_to_end(&mut v) { return (String::new(), Some(e.to_string())); }
    let long = v.len() as u64 > most;
    // The last line may have been cut in two.
    if long { v.truncate(v[..most as usize].iter().rposition(|b| *b == b'\n').unwrap_or(0)); }
    (String::from_utf8_lossy(&v).into_owned(), long.then(|| crate::trf!("larger than {} KiB, the rest is ignored", "超过 {} KiB，后面的内容已忽略", most >> 10)))
}

/// Says what's wrong with a file to whoever listens. Nobody has to.
pub fn tell(v: &[String]) {
    let mut err = std::io::stderr().lock();
    for l in v { writeln!(err, "{}: {l}", crate::name()).ok(); }
}

/// Name and value in a line. None in one that's empty, a remark or something else.
fn pair(l: &str) -> Option<(&str, &str)> {
    let (k, v) = l.trim_start_matches('\u{feff}').split_once('=')?;
    let k = k.trim();
    (!k.is_empty() && !k.starts_with('#')).then(|| (k, v.trim()))
}

/// One file of settings, with all there is of it.
#[derive(Clone, Debug, Default)]
pub struct Settings { /** The user's comes last. */ files: Vec<(PathBuf, String)>, /** There's one of the user's. */ pub own: bool }
impl Settings {
    /// `name` is where it is in each of the folders, as in "hello/config". What's wrong with one of them is told, and then it's as if there was none.
    pub fn read(name: &str) -> Self { Self::from(all_dirs().into_iter().map(|d| d.join(name)).collect()) }
    fn from(paths: Vec<PathBuf>) -> Self {
        let own = paths.last().is_some_and(|p| p.exists());
        let files = paths.into_iter().map(|p| { let (s, wrong) = text(&p, MOST); if let Some(e) = wrong { tell(&[format!("{}: {e}", p.display())]); } (p, s) }).collect();
        Settings { files, own }
    }
    /// What the system says, without the user.
    pub fn system(&self) -> impl Iterator<Item = (&str, &str)> { self.files[..self.files.len().saturating_sub(1)].iter().flat_map(|f| f.1.lines()).filter_map(pair) }
    /// What the user says.
    pub fn user(&self) -> impl Iterator<Item = (&str, &str)> { self.files.last().into_iter().flat_map(|f| f.1.lines()).filter_map(pair) }
    /// All values of something there can be several of. They belong together, so it's only those of the most important file that has any. An empty one says that there are none.
    pub fn group(&self, key: &str) -> Option<Vec<&str>> { self.files.iter().rev().find_map(|f| group(&f.1, key)) }
    /// The same without the user.
    pub fn system_group(&self, key: &str) -> Option<Vec<&str>> { self.files.iter().rev().skip(1).find_map(|f| group(&f.1, key)) }
}
fn group<'a>(s: &'a str, key: &str) -> Option<Vec<&'a str>> { let v: Vec<&str> = s.lines().filter_map(pair).filter(|p| p.0 == key).map(|p| p.1).collect(); (!v.is_empty()).then(|| v.into_iter().filter(|v| !v.is_empty()).collect()) }

/// A user's file with these values, each with everything it's to have by then. All other lines stay as they are, whoever wrote them.
pub fn edit(old: &[u8], set: &[(&str, Vec<String>)]) -> Vec<u8> {
    let mut left: Vec<&(&str, Vec<String>)> = set.iter().collect();
    let mut out = vec![];
    let put = |out: &mut Vec<u8>, (k, v): &(&str, Vec<String>)| for v in v { out.extend_from_slice(format!("{k}={}\n", v.replace(['\n', '\r'], " ")).as_bytes()); };
    for l in old.split_inclusive(|b| *b == b'\n') {
        let s = String::from_utf8_lossy(l);
        let Some(k) = pair(&s).map(|p| p.0).filter(|k| set.iter().any(|s| s.0 == *k)) else { out.extend_from_slice(l); continue };
        // They go where the first one was.
        if let Some(i) = left.iter().position(|s| s.0 == k) { put(&mut out, left.remove(i)); }
    }
    if !left.is_empty() && out.last().is_some_and(|b| *b != b'\n') { out.push(b'\n'); }
    for s in left { put(&mut out, s); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_whole_paths_count() {
        assert_eq!(split("/a:b:./c::/d/e:../f".into()), [Path::new("/a"), Path::new("/d/e")]);
        assert!(split("x".into()).is_empty());
    }
    #[test]
    fn the_user_goes_before_the_system() {
        let d = tempfile::tempdir().unwrap();
        let p = ["far", "near", "own"].map(|n| d.path().join(n));
        let read = || Settings::from(p.to_vec());
        let is = |s: &Settings, k: &str| s.system().chain(s.user()).filter(|x| x.0 == k).last().map(|x| x.1.to_owned());
        let s = read();
        assert!(!s.own && is(&s, "sort").is_none() && s.group("hide").is_none());
        std::fs::write(&p[0], "# far=1\nsort = size\npreview=1\nhide=a\nhide=b\nplace=x\n").unwrap();
        std::fs::write(&p[1], "\u{feff}sort=modified\r\nnonsense\n=1\nhide=c\n").unwrap();
        let s = read();
        assert_eq!((s.own, is(&s, "sort").as_deref(), is(&s, "preview").as_deref(), is(&s, "# far"), is(&s, "far")), (false, Some("modified"), Some("1"), None, None));
        assert_eq!((s.group("hide"), s.group("place"), s.group("none")), (Some(vec!["c"]), Some(vec!["x"]), None));
        std::fs::write(&p[2], "sort=name\nhide=\n").unwrap();
        let s = read();
        assert_eq!((s.own, is(&s, "sort").as_deref(), s.group("hide"), s.system_group("hide"), s.group("place")), (true, Some("name"), Some(vec![]), Some(vec!["c"]), Some(vec!["x"])));
        // Whatever is in their place is as good as nothing.
        for n in &p[..2] { std::fs::remove_file(n).unwrap(); }
        std::fs::create_dir(&p[0]).unwrap();
        std::fs::write(&p[1], b"\xff\xfe\0=\0\nzoom=2\xff\npreview=1\n").unwrap();
        assert_eq!((is(&read(), "preview").as_deref(), is(&read(), "sort").as_deref()), (Some("1"), Some("name")));
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p[1], PermissionsExt::from_mode(0o000)).unwrap();
        // Root may read it anyway.
        if std::fs::read(&p[1]).is_err() { assert_eq!(is(&read(), "preview"), None); }
    }
    #[test]
    fn only_what_changes_is_written() {
        let e = |old: &[u8], set: &[(&str, &[&str])]| edit(old, &set.iter().map(|(k, v)| (*k, v.iter().map(|v| v.to_string()).collect())).collect::<Vec<_>>());
        assert_eq!(e(b"", &[("sort", &["name"])]), b"sort=name\n");
        assert_eq!(e(b"x=1", &[("sort", &["name"]), ("hide", &["", "a", "b"])]), b"x=1\nsort=name\nhide=\nhide=a\nhide=b\n");
        // By hand, unknown, and not even text.
        let old = b"# sort=1\n\n sort = size\r\nwhat=ever\nhide=a\n# why\nhide=b\n\xff\xfe=1\nsort=type\nlast";
        assert_eq!(e(old, &[("hide", &["", "c"]), ("sort", &["name"])]), b"# sort=1\n\nsort=name\nwhat=ever\nhide=\nhide=c\n# why\n\xff\xfe=1\nlast");
        assert_eq!(e(old, &[]), old);
        assert_eq!(e(b"a=1\n", &[("a", &["x\ny=2"])]), b"a=x y=2\n");
    }
}
