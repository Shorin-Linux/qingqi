//! MIME types by file name, from shared-mime-info.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::lang::tr;

#[derive(Default)]
struct Db {
    /// "tar.gz" for "*.tar.gz".
    suffix: HashMap<&'static str, &'static str>,
    literal: HashMap<&'static str, &'static str>,
    generic: HashMap<&'static str, &'static str>,
}

fn db() -> &'static Db {
    static DB: OnceLock<Db> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = Db::default();
        for dir in crate::data_dirs() {
            // Kept for the whole run, so names can be `&'static str`.
            if let Ok(s) = std::fs::read_to_string(dir.join("mime/globs2")) { parse(&mut db, s.leak()); }
            if let Ok(s) = std::fs::read_to_string(dir.join("mime/generic-icons")) {
                for (m, i) in s.leak().lines().filter_map(|l| l.split_once(':')) { db.generic.entry(m).or_insert(i); }
            }
        }
        db
    })
}

/// Lines are `weight:type:glob`, best first.
fn parse(db: &mut Db, s: &'static str) {
    for l in s.lines().filter(|l| !l.starts_with('#')) {
        let mut p = l.splitn(4, ':');
        let (Some(_), Some(mime), Some(glob)) = (p.next(), p.next(), p.next()) else { continue };
        let wild = |s: &str| s.contains(['*', '?', '[']);
        match glob.strip_prefix("*.") {
            Some(ext) if !wild(ext) => { db.suffix.entry(ext).or_insert(mime); }
            None if !wild(glob) => { db.literal.entry(glob).or_insert(mime); }
            _ => {}
        }
    }
}

/// What each type is a kind of, and other names for types.
#[derive(Default)]
struct Kin { parents: HashMap<&'static str, Vec<&'static str>>, alias: HashMap<&'static str, &'static str> }

fn kin() -> &'static Kin {
    static KIN: OnceLock<Kin> = OnceLock::new();
    KIN.get_or_init(|| {
        let mut k = Kin::default();
        for dir in crate::data_dirs() {
            let lines = |f: &str| std::fs::read_to_string(dir.join("mime").join(f)).unwrap_or_default().leak().lines().filter_map(|l| l.split_once(' '));
            for (a, b) in lines("subclasses") { k.parents.entry(a).or_default().push(b); }
            for (a, b) in lines("aliases") { k.alias.entry(a).or_insert(b); }
        }
        k
    })
}

/// Whether a type is `want` or a kind of it. `want` may be like "image/*".
pub fn is_a(mime: &str, want: &str) -> bool { related(kin(), mime, want, 0) }

fn related(k: &Kin, mime: &str, want: &str, depth: u8) -> bool {
    let real = |m| k.alias.get(m).copied().unwrap_or(m);
    // Aliases may lead elsewhere, so these look at the name as it is too.
    if want == "*" || want == "*/*" || want.strip_suffix('*').is_some_and(|w| w.ends_with('/') && (mime.starts_with(w) || real(mime).starts_with(w))) { return true; }
    let (mime, want) = (real(mime), real(want));
    mime == want || want == UNKNOWN && !mime.starts_with("inode/") || want == "text/plain" && mime.starts_with("text/")
        || depth < 8 && k.parents.get(mime).is_some_and(|p| p.iter().any(|p| related(k, p, want, depth + 1)))
}

pub const UNKNOWN: &str = "application/octet-stream";

pub fn of_name(name: &str) -> &'static str {
    let db = db();
    let lower = name.to_lowercase();
    if let Some(m) = db.literal.get(name).or_else(|| db.literal.get(lower.as_str())) { return m; }
    // The longest suffix wins: "tar.gz" before "gz". "*.C" and "*.c" differ, so try the real case first.
    for n in [name, lower.as_str()] {
        for (i, _) in n.match_indices('.') {
            if let Some(m) = db.suffix.get(&n[i + 1..]) { return m; }
        }
    }
    UNKNOWN
}

/// The system's patterns for names as they are now. `of_name` knows those from when the program started.
pub struct Names(Vec<Pattern>);
struct Pattern { mime: String, glob: String, exact: bool }

impl Names {
    pub fn read() -> Self { Self::of(crate::data_dirs().iter().filter_map(|d| std::fs::read_to_string(d.join("mime/globs2")).ok())) }
    fn of(files: impl Iterator<Item = String>) -> Self {
        let mut v = vec![];
        for s in files {
            for l in s.lines().filter(|l| !l.starts_with('#')) {
                let mut p = l.splitn(4, ':').skip(1);
                let (Some(mime), Some(glob), flags) = (p.next(), p.next(), p.next()) else { continue };
                // This one takes back what others say, so that nothing is sure.
                if glob == "__NOGLOBS__" { return Names(vec![]); }
                v.push(Pattern { mime: mime.into(), glob: glob.to_ascii_lowercase(), exact: flags.is_none_or(str::is_empty) && !glob.strip_prefix('*').unwrap_or(glob).contains(['*', '?', '[']) });
            }
        }
        Names(v)
    }
    /// The type of a file with something in it, if its name leaves no choice. Otherwise the system looks inside. Rather none than a wrong one: any other pattern that might fit is a doubt.
    pub fn only(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        let fits = || self.0.iter().filter(|p| like(p.glob.as_bytes(), name.as_bytes()));
        let sure = fits().find(|p| p.exact && p.glob.strip_prefix('*').is_none_or(|end| end.len() < name.len()))?;
        fits().all(|p| p.exact && p.mime == sure.mime).then_some(&sure.mime)
    }
}
/// Whether a name fits, with any letter where a pattern has a choice of them.
fn like(glob: &[u8], name: &[u8]) -> bool {
    match glob {
        [] => name.is_empty(),
        [b'*', rest @ ..] if !rest.contains(&b'*') && !rest.contains(&b'[') => name.len() >= rest.len() && like(rest, &name[name.len() - rest.len()..]),
        [b'*', rest @ ..] => (0..=name.len()).any(|i| like(rest, &name[i..])),
        [b'[', rest @ ..] => !name.is_empty() && rest.iter().position(|c| *c == b']').is_some_and(|e| like(&rest[e + 1..], &name[1..])),
        [c, rest @ ..] => name.first().is_some_and(|n| *c == b'?' || c == n) && like(rest, &name[1..]),
    }
}

/// What the user's language calls a type, like "Markdown 文档".
pub fn describe(mime: &'static str) -> &'static str {
    static SEEN: OnceLock<std::sync::Mutex<HashMap<&'static str, &'static str>>> = OnceLock::new();
    if mime == "inode/directory" { return tr("Folder", "文件夹"); }
    SEEN.get_or_init(Default::default).lock().unwrap().entry(mime).or_insert_with(|| {
        let s = crate::data_dirs().iter().find_map(|d| std::fs::read_to_string(d.join("mime").join(format!("{mime}.xml"))).ok()).unwrap_or_default();
        crate::lang::tags().iter().find_map(|l| comment(&s, l)).or_else(|| within(&s, "<comment>")).map_or(mime, |c| c.leak())
    })
}

fn comment(xml: &str, lang: &str) -> Option<String> {
    let (l, r) = lang.split_once('_').unwrap_or((lang, ""));
    let script = match lang { "zh_CN" | "zh_SG" => "zh-Hans", "zh_TW" | "zh_HK" => "zh-Hant", _ => l };
    let tags = [format!("{l}_{r}"), format!("{l}-{r}"), format!("{script}-{r}"), script.to_owned(), l.to_owned()].map(|t| format!("<comment xml:lang=\"{t}\">"));
    tags.iter().find_map(|t| within(xml, t))
}
fn within(xml: &str, tag: &str) -> Option<String> { xml.split_once(tag)?.1.split_once("</comment>").map(|(c, _)| c.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&")) }

/// Icon names to try for a type, best first.
pub fn icons(mime: &str, executable: bool) -> Vec<String> {
    if mime == "inode/directory" { return vec!["folder".into()]; }
    if mime == UNKNOWN {
        return vec![if executable { "application-x-executable" } else { "text-x-generic" }.into()];
    }
    let mut v = vec![mime.replace('/', "-")];
    if let Some(g) = db().generic.get(mime) { v.push((*g).into()); }
    if let Some((major, _)) = mime.split_once('/') { v.push(format!("{major}-x-generic")); }
    v.push("text-x-generic".into());
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn types_have_names() {
        let x = "<comment>Zip archive</comment><comment xml:lang=\"zh-Hans-CN\">Zip &amp; 归档</comment><comment xml:lang=\"de\">Zip-Archiv</comment>";
        assert_eq!(["zh_CN", "zh", "de_AT", "fr"].map(|l| comment(x, l)), [Some("Zip & 归档".into()), None, Some("Zip-Archiv".into()), None]);
        assert_eq!(within(x, "<comment>").unwrap(), "Zip archive");
    }
    #[test]
    fn types_have_kin() {
        let k = Kin { parents: HashMap::from([("image/svg+xml", vec!["application/xml"]), ("application/xml", vec!["text/plain"]), ("a/loop", vec!["a/loop"])]), alias: HashMap::from([("image/jpg", "image/jpeg")]) };
        let is = |m, w| related(&k, m, w, 0);
        assert!(is("image/png", "image/*") && is("image/jpeg", "image/jpg") && is("image/svg+xml", "text/plain") && is("text/x-c", "text/plain") && is("a/b", UNKNOWN));
        assert!(!is("image/png", "image/jpeg") && !is("imagex/png", "image/*") && !is("inode/directory", UNKNOWN) && !is("a/loop", "b/c"));
    }
    #[test]
    fn some_names_leave_no_choice() {
        let n = Names::of([String::from("# c\n50:text/csv:*.csv\n50:a/gz:*.gz\n50:a/tgz:*.tar.gz\n50:a/c:*.c\n50:a/cpp:*.C:cs\n50:a/big:*.BIG:cs\n50:a/man:*.[1-9]\n50:a/read:readme*\n50:a/make:makefile\n50:a/core:core\n50:a/core:core:cs\n50:a/ts:*.ts\n"), "50:b/ts:*.ts\n50:text/csv:*.csv\n".into()].into_iter());
        assert_eq!(["a.csv", "A.B.CSV", "a.gz", "Makefile"].map(|s| n.only(s)), ["text/csv", "text/csv", "a/gz", "a/make"].map(Some));
        assert_eq!(["a.tar.gz", "a.c", "a.C", "a.BIG", "a.big", "a.1", "a.z", "README", "readme.csv", "a.ts", ".csv", "csv", "a.nosuch", "CORE", ""].map(|s| n.only(s)), [None; 15]);
        assert_eq!(Names::of([String::from("50:a/b:*.b\n0:a/b:__NOGLOBS__\n")].into_iter()).only("a.b"), None);
    }
    /// Files with every ending there is, and a picture inside, by the system's own judgement.
    #[test]
    fn the_system_says_the_same() {
        let (d, names) = (tempfile::tempdir().unwrap(), Names::read());
        let mut all: Vec<String> = names.0.iter().flat_map(|p| { let s = p.glob.replace(['*', '?'], "x").replace("[0-9]", "7").replace("[1-9]", "1").replace("[1-9j]", "j").replace('/', ""); [s.to_uppercase(), format!("a.{s}"), s] }).collect();
        all.sort();
        all.dedup();
        for n in &all { std::fs::write(d.path().join(n), b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap(); }
        let o = std::process::Command::new("gio").args(["info", "-a", "standard::content-type"]).args(&all).current_dir(d.path()).env("LC_ALL", "C").output().unwrap();
        let said = String::from_utf8(o.stdout).unwrap();
        let types: Vec<_> = said.lines().filter_map(|l| l.trim().strip_prefix("standard::content-type: ")).collect();
        assert_eq!(types.len(), all.len());
        let (sure, wrong) = all.iter().zip(types).filter_map(|(n, t)| Some((n, names.only(n)?, t))).fold((0, vec![]), |(k, mut v), x| { if x.1 != x.2 { v.push(x); } (k + 1, v) });
        assert!(wrong.is_empty() && sure > all.len() / 2, "{sure} of {}, {wrong:?}", all.len());
    }
    #[test]
    fn longest_suffix_wins() {
        let mut db = Db::default();
        parse(&mut db, "# c\n80:application/x-compressed-tar:*.tar.gz\n50:application/gzip:*.gz\n50:text/x-makefile:makefile\n10:x/y:*.gz\n");
        assert_eq!(db.suffix["tar.gz"], "application/x-compressed-tar");
        assert_eq!(db.suffix["gz"], "application/gzip");
        assert_eq!(db.literal["makefile"], "text/x-makefile");
    }
}
