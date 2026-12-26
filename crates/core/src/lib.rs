//! Directory listing shared by both prototypes. Read-only: nothing here changes files.

use std::path::{Path, PathBuf};
use std::{fs, io};

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
}

impl Entry {
    pub fn size_label(&self) -> String {
        if self.is_dir { String::new() } else { human_size(self.size) }
    }
}

/// Lists `dir`, folders first, then by name ignoring case.
pub fn list(dir: &Path, hidden: bool) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if !hidden && name.starts_with('.') {
            continue;
        }
        let path = e.path();
        // Follows symlinks, so a link to a folder opens as one; broken links still show up.
        let meta = fs::metadata(&path).or_else(|_| e.metadata());
        let (is_dir, size) = meta.map_or((false, 0), |m| (m.is_dir(), m.len()));
        out.push(Entry { name, path, is_dir, size });
    }
    out.sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
    Ok(out)
}

pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let (mut v, mut u) = (n as f64, 0);
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

/// The folder given on the command line, or the home folder.
pub fn start_dir() -> PathBuf {
    std::env::args_os().nth(1).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_else(|| "/".into())
}

/// Sidebar places that exist.
pub fn places() -> Vec<(String, PathBuf)> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut v = vec![("主目录".to_owned(), home.clone())];
    for (label, dir) in [("下载", "Downloads"), ("文档", "Documents"), ("图片", "Pictures"), ("视频", "Videos"), ("音乐", "Music"), ("项目", "Projects")] {
        v.push((label.to_owned(), home.join(dir)));
    }
    v.push(("文件系统".to_owned(), "/".into()));
    v.retain(|(_, p)| p.is_dir());
    v
}

pub fn matches(e: &Entry, query: &str) -> bool {
    query.is_empty() || e.name.to_lowercase().contains(&query.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KiB");
    }
}
