//! Everything bowu does that isn't drawing: listing, file operations, GTK theme, MIME, menu actions.

pub mod actions;
pub mod apps;
pub mod archive;
pub mod custom;
pub mod icons;
pub mod list;
pub mod memory;
pub mod mime;
pub mod ops;
pub mod places;
pub mod process;
pub mod remote;
pub mod theme;
pub mod thumbs;
pub mod trash;
pub mod watch;

use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home().join(fallback))
}
pub fn config_dir() -> PathBuf { xdg("XDG_CONFIG_HOME", ".config") }
pub fn cache_dir() -> PathBuf { xdg("XDG_CACHE_HOME", ".cache") }
pub fn data_dir() -> PathBuf { xdg("XDG_DATA_HOME", ".local/share") }

/// The user's data folder, then the system's, most important first.
pub fn data_dirs() -> Vec<PathBuf> {
    let system = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::iter::once(data_dir()).chain(system.split(':').map(PathBuf::from)).collect()
}

pub fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| is_executable(p))
}

pub fn is_executable(p: &Path) -> bool {
    p.is_file() && rustix::fs::access(p, rustix::fs::Access::EXEC_OK).is_ok()
}

pub fn to_uri(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    format!("file://{}", escape(p.as_os_str().as_bytes()))
}

pub fn escape(path: &[u8]) -> String {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_encode};
    // What GLib leaves alone, so thumbnail names and clipboard data match GTK apps.
    const SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'/').remove(b'-').remove(b'_').remove(b'.').remove(b'~')
        .remove(b'!').remove(b'$').remove(b'&').remove(b'\'').remove(b'(').remove(b')').remove(b'*').remove(b'+')
        .remove(b',').remove(b';').remove(b'=').remove(b':').remove(b'@');
    percent_encode(path, SET).to_string()
}

/// A time as the user's clock shows it.
pub fn local(t: std::time::SystemTime, between: &str, seconds: bool) -> String {
    let s = t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as libc::time_t;
    // SAFETY: both point to live values, and all zeros is a valid `tm`.
    let m = unsafe { let mut m = std::mem::zeroed(); libc::localtime_r(&s, &mut m); m };
    let end = if seconds { format!(":{:02}", m.tm_sec) } else { String::new() };
    format!("{}-{:02}-{:02}{between}{:02}:{:02}{end}", m.tm_year + 1900, m.tm_mon + 1, m.tm_mday, m.tm_hour, m.tm_min)
}

pub fn from_uri(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') { return None; }
    let bytes: Vec<u8> = percent_encoding::percent_decode_str(path).collect();
    Some(std::ffi::OsString::from_vec(bytes).into())
}

pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let (mut v, mut u) = (n as f64, 0);
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[u]) }
}

pub fn free_space(p: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(p).ok()?;
    Some(s.f_bavail * s.f_frsize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_round_trip() {
        let p = Path::new("/tmp/测试 #1%.txt");
        assert_eq!(to_uri(p), "file:///tmp/%E6%B5%8B%E8%AF%95%20%231%25.txt");
        assert_eq!(from_uri(&to_uri(p)).unwrap(), p);
        assert_eq!(from_uri("file://other/x"), None);
        assert_eq!(from_uri("https://a/b"), None);
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KiB");
    }
}
