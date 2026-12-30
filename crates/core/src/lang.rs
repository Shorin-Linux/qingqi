//! What language programs speak: English, and Chinese where the user reads that. Both stand side by side where they're used, so none can be missing: `tr("Copy", "复制")`.
//! What's put into them is checked for both when they're compiled: `trf!("Copied {n}", "已复制 {n}")`, `count!(n, "1 file", "{n} files", "{n} 个文件")`.

use std::fmt;
use std::sync::OnceLock;

/// The languages the user reads, best first, as gettext has it. It ends with the first English one, as that's always there, and is empty if nothing is said.
pub fn tags() -> &'static [String] {
    static TAGS: OnceLock<Vec<String>> = OnceLock::new();
    TAGS.get_or_init(|| {
        let var = |v: &str| std::env::var(v).ok().filter(|s| !s.is_empty());
        wished(["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| var(v)).as_deref(), var("LANGUAGE").as_deref())
    })
}
fn wished(locale: Option<&str>, list: Option<&str>) -> Vec<String> {
    fn bare(s: &str) -> &str { s.split(['.', '@']).next().unwrap_or("") }
    let own = bare(locale.unwrap_or(""));
    if ["", "C", "POSIX"].contains(&own) { return vec![]; }
    let mut v = vec![];
    for l in list.unwrap_or(own).split(':').map(bare).filter(|l| !l.is_empty() && !l.contains('/')) {
        v.push(l.to_owned());
        if is(l, "en") || l == "C" || l == "POSIX" { break; }
    }
    v
}
fn is(tag: &str, l: &str) -> bool { tag.split(['_', '-']).next().is_some_and(|t| t.eq_ignore_ascii_case(l)) }

static ZH: OnceLock<bool> = OnceLock::new();
/// Whether it's Chinese that's spoken. It stays so until the program ends.
pub fn zh() -> bool { *ZH.get_or_init(|| tags().iter().any(|l| is(l, "zh"))) }
/// Decides it, whatever the user reads, but only before anything has been said.
pub fn fix(zh: bool) { ZH.set(zh).ok(); }

/// The tests of a crate that has this run in Chinese, whatever the machine's language is, and those that ask for it in English.
#[macro_export]
macro_rules! tests_in_chinese { () => { #[cfg(test)] #[used] #[unsafe(link_section = ".init_array")] static SPOKEN: extern "C" fn() = { extern "C" fn f() { $crate::lang::fix(::std::env::var_os($crate::lang::ENGLISH).is_none()); } f }; }; }
#[doc(hidden)]
pub const ENGLISH: &str = "QINGQI_TEST_ENGLISH";
/// For a test that's in English, by its full name. As it's only decided once, it's run once more by itself. True there, where it goes on.
pub fn in_english(test: &str) -> bool {
    if std::env::var_os(ENGLISH).is_some() { return true; }
    let o = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", test, "--nocapture"]).env(ENGLISH, "1").output().unwrap();
    let said = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success() && said.contains("1 passed"), "{said}\n{}", String::from_utf8_lossy(&o.stderr));
    false
}

/// The one of both that's spoken.
pub fn tr<T>(en: T, zh_: T) -> T { if zh() { zh_ } else { en } }
/// Both, for tables that are there before it's known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tr(pub &'static str, pub &'static str);
impl Tr { pub fn get(self) -> &'static str { tr(self.0, self.1) } }
impl fmt::Display for Tr { fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str(self.get()) } }

/// The same with values in them.
#[macro_export]
macro_rules! trf { ($en:literal, $zh:literal $(, $($a:tt)*)?) => { if $crate::lang::zh() { ::std::format!($zh $(, $($a)*)?) } else { ::std::format!($en $(, $($a)*)?) } }; }
/// The same for so many of something: English for one, English for any other number, Chinese.
#[macro_export]
macro_rules! count { ($n:expr, $one:literal, $many:literal, $zh:literal $(, $($a:tt)*)?) => { if $crate::lang::zh() { ::std::format!($zh $(, $($a)*)?) } else if $n == 1 { ::std::format!($one $(, $($a)*)?) } else { ::std::format!($many $(, $($a)*)?) } }; }

/// What's said about something, such as why a file couldn't be read: `a.txt: not found`.
pub fn about(what: impl fmt::Display, says: impl fmt::Display) -> String { trf!("{what}: {says}", "{what}：{says}") }

/// Chinese in a source file that isn't the last of a pair, each with its line. For the tests of programs. Comments and the tests at the end don't count.
pub fn unpaired(s: &str) -> Vec<(usize, String)> {
    let b: Vec<char> = s.match_indices("#[cfg(test)]\n").find(|(i, t)| s[i + t.len()..].lines().next().is_some_and(|l| l.contains("mod ") && l.ends_with('{'))).map_or(s, |(i, _)| &s[..i]).chars().collect();
    let han = |t: &str| t.chars().any(|c| matches!(c, '\u{3000}'..='\u{303f}' | '\u{4e00}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}'));
    let at = |i: usize, t: &str| t.chars().enumerate().all(|(n, c)| b.get(i + n) == Some(&c));
    let find = |from: usize, t: &str| (from..b.len()).find(|i| at(*i, t)).map_or(b.len(), |i| i + t.chars().count());
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    // Each open bracket: what stands before it, and of each piece so far whether it's nothing but a text without Chinese.
    let (mut open, mut out, mut word, mut i) = (Vec::<(String, Vec<bool>)>::new(), vec![], String::new(), 0);
    while let Some(&c) = b.get(i) {
        let from = i;
        if at(i, "//") { i = find(i, "\n"); continue; }
        if at(i, "/*") { i = find(i, "*/"); continue; }
        if is_word(c) {
            while b.get(i).is_some_and(|c| is_word(*c)) { i += 1; }
            word = b[from..i].iter().collect();
            let raw = (word == "r" || word == "br") && matches!(b.get(i), Some('"' | '#'));
            if !raw { if let Some(p) = open.last_mut().and_then(|o| o.1.last_mut()) { *p = false; } continue; }
            let hashes = b[i..].iter().take_while(|c| **c == '#').count();
            if b.get(i + hashes) != Some(&'"') { continue; }
            i = find(i + hashes + 1, &format!("\"{}", "#".repeat(hashes)));
        } else if c == '"' {
            i += 1;
            while b.get(i).is_some_and(|c| *c != '"') { i += if b[i] == '\\' { 2 } else { 1 }; }
            i += 1;
        } else if c == '\'' {
            // A lifetime has no end.
            let n = if b.get(i + 1) == Some(&'\\') { (i + 3..b.len()).find(|n| b[*n] == '\'') } else { Some(i + 2).filter(|n| b.get(*n) == Some(&'\'')) };
            i = n.map_or(i + 1, |n| n + 1);
        } else {
            match c {
                '(' | '[' | '{' => open.push((std::mem::take(&mut word), vec![true])),
                ')' | ']' | '}' => { open.pop(); if let Some(p) = open.last_mut().and_then(|o| o.1.last_mut()) { *p = false; } }
                ',' => if let Some(o) = open.last_mut() { o.1.push(true); },
                '!' => { i += 1; continue; }
                c if !c.is_whitespace() => if let Some(p) = open.last_mut().and_then(|o| o.1.last_mut()) { *p = false; },
                _ => {}
            }
            if !c.is_whitespace() { word.clear(); }
            i += 1;
            continue;
        }
        let text: String = b[from..i.min(b.len())].iter().collect();
        if !han(&text) { continue; }
        let fine = open.last().is_some_and(|(w, v)| { let n = v.len() - 1; v[n] && match w.as_str() { "tr" | "Tr" | "trf" => n == 1 && v[0], "count" => n == 3 && v[1] && v[2], _ => false } });
        if let Some(p) = open.last_mut().and_then(|o| o.1.last_mut()) { *p = false; }
        if !fine { out.push((b[..from].iter().filter(|c| **c == '\n').count() + 1, text)); }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_reads_chinese() {
        let zh = |l: Option<&str>, list: Option<&str>| wished(l, list).iter().any(|l| is(l, "zh"));
        for l in ["zh_CN.UTF-8", "zh_CN", "zh", "zh_TW.UTF-8", "zh_HK", "zh_SG@x", "zh-Hans"] { assert!(zh(Some(l), None), "{l}"); }
        for l in [None, Some(""), Some("C"), Some("C.UTF-8"), Some("POSIX"), Some("en_US.UTF-8"), Some("de_DE"), Some("zha_CN")] { assert!(!zh(l, None), "{l:?}"); }
        // The list goes first, but not without a language to begin with.
        for (l, list, is) in [("en_US.UTF-8", "zh_CN", true), ("zh_CN.UTF-8", "en", false), ("zh_CN.UTF-8", "en_GB:zh_CN", false), ("de_DE", "de:zh_CN", true), ("de_DE", "de:en:zh_CN", false), ("C", "zh_CN", false), ("C.UTF-8", "zh_CN", false), ("en_US", ":zh_CN", true), ("zh_CN", "fr", false), ("zh_CN", "C", false)] { assert_eq!(zh(Some(l), Some(list)), is, "{l} {list}"); }
        assert_eq!(wished(Some("de_AT.UTF-8"), Some("de_AT.UTF-8:../x:fr:en_GB:zh")), ["de_AT", "fr", "en_GB"]);
        assert_eq!(wished(Some("de_AT@euro"), None), ["de_AT"]);
    }
    #[test]
    fn both_are_spoken() {
        let (n, x) = (1, "b");
        assert_eq!((tr("a", "甲"), Tr("a", "甲").to_string(), trf!("{x} {} of {n}", "{n} 之 {}{x}", 7), count!(n, "1 file", "{n} files", "{n} 个文件")), ("甲", "甲".into(), "1 之 7b".into(), "1 个文件".into()));
    }
    #[test]
    fn english_counts() {
        if !in_english("lang::tests::english_counts") { return; }
        let of = |n: usize| count!(n, "1 file in {}", "{n} files in {}", "{} 里 {n} 个文件", "x");
        assert_eq!([0, 1, 2].map(of), ["0 files in x", "1 file in x", "2 files in x"]);
        assert_eq!((tr("a", "甲"), Tr("a", "甲").get(), trf!("{}", "{}字", 5)), ("a", "a", "5".into()));
    }
    #[test]
    fn what_has_no_english() {
        let of = |s: &str| unpaired(s).into_iter().map(|p| p.1).collect::<Vec<_>>();
        for s in ["tr(\"a\", \"甲\")", "trf!(\"{x}\", \"{x}：\", f(1, \"b\"))", "count!(v.len(), \"1 x\", \"{} x\", \"{} 个\", v.len())", "[Tr(\"a\", \"甲\"), Tr(\n\"b\", // 乙\n\"乙\")]", "\"a\" /* 甲 */ 'a", "tr(':', '：')", "\"a\"\n#[cfg(test)]\npub(crate) mod tests {\n\"甲\" }"] { assert_eq!(of(s), Vec::<String>::new(), "{s}"); }
        for (s, n) in [("item(\"甲\")", 1), ("tr(\"甲\", \"a\")", 1), ("tr(\"甲\", \"乙\")", 2), ("tr(a, \"甲\")", 1), ("tr(\"a\", f(\"甲\"))", 1), ("format!(\"{}：\", 1)", 1), ("r#\"\"甲\"#", 1), ("trf!(\"a\", \"甲\", \"乙\")", 1), ("'甲'", 1), ("'\\'' \"\\\"甲\"", 1), ("&'a str \"甲\"", 1), ("count!(n, \"a\", \"甲\", \"乙\")", 2)] { assert_eq!(of(s).len(), n, "{s}"); }
        assert_eq!(unpaired("a\n\n\"甲\""), [(3, "\"甲\"".into())]);
    }
}
