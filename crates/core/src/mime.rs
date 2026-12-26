//! MIME types by file name, from shared-mime-info.

use std::collections::HashMap;
use std::sync::OnceLock;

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

/// By name, or by a first look inside when the name says nothing.
pub fn of_file(path: &std::path::Path, name: &str, m: &std::fs::Metadata) -> &'static str {
    use std::io::Read;
    let by_name = of_name(name);
    // Only regular files: opening a pipe would hang. Remote files would each cost a round trip.
    if by_name != UNKNOWN || !m.is_file() || m.len() == 0 || crate::remote::is_remote(path) { return by_name; }
    let mut b = [0u8; 512];
    let Ok(n) = std::fs::File::open(path).and_then(|mut f| f.read(&mut b)) else { return by_name };
    let b = &b[..n];
    let text = !b.contains(&0) && match std::str::from_utf8(b) { Ok(_) => true, Err(e) => e.error_len().is_none() && n == 512 };
    match b {
        [0x7f, b'E', b'L', b'F', ..] => "application/x-executable",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'%', b'P', b'D', b'F', ..] => "application/pdf",
        [b'P', b'K', 3, 4, ..] => "application/zip",
        [b'#', b'!', ..] if text => of_name("a.sh"),
        _ if text => "text/plain",
        _ => by_name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn longest_suffix_wins() {
        let mut db = Db::default();
        parse(&mut db, "# c\n80:application/x-compressed-tar:*.tar.gz\n50:application/gzip:*.gz\n50:text/x-makefile:makefile\n10:x/y:*.gz\n");
        assert_eq!(db.suffix["tar.gz"], "application/x-compressed-tar");
        assert_eq!(db.suffix["gz"], "application/gzip");
        assert_eq!(db.literal["makefile"], "text/x-makefile");
    }
}
