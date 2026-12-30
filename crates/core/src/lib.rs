//! What programs need with or without a window: folders, the desktop's theme, icons, programs and types, helpers and D-Bus.

pub mod apps;
pub mod bus;
pub mod config;
pub mod icons;
pub mod lang;
pub mod memory;
pub mod mime;
pub mod pictures;
pub mod process;
pub mod shut;
pub mod theme;
pub mod watch;
pub mod xml;

tests_in_chinese!();

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static NAME: OnceLock<&'static str> = OnceLock::new();
/// What the program is called. Its folder for caches, its folders for unfinished work and what it says on stderr go by that,
/// and with `NAME_CPU` in the environment its windows are drawn without the GPU. To be said first of all, as only the first time counts.
pub fn set_name(n: &'static str) { NAME.set(n).ok(); }
/// The name of its file, if it never said.
pub fn name() -> &'static str {
    NAME.get_or_init(|| std::env::current_exe().ok().and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned().leak() as &str)).unwrap_or("program"))
}
/// Whether the user wants no GPU.
pub fn without_gpu() -> bool { std::env::var_os(format!("{}_CPU", name().to_uppercase().replace('-', "_"))).is_some() }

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
    let (scheme, rest) = uri.split_at_checked(5)?;
    if !scheme.eq_ignore_ascii_case("file:") { return None; }
    let path = match rest.strip_prefix("//") { Some(r) => r.split_at_checked(9).filter(|(h, _)| h.eq_ignore_ascii_case("localhost")).map_or(r, |(_, p)| p), None => rest };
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

/// What still fits on the disk this is on, and all it holds if this is the whole of it. None if there's no telling, as for some network places. May wait for ever on a drive that's gone.
pub fn free_space(p: &Path) -> Option<(u64, Option<u64>)> {
    use std::os::unix::fs::MetadataExt;
    let s = rustix::fs::statvfs(p).ok()?;
    let disk = |p: &Path| p.metadata().ok().map(|m| m.dev());
    let whole = p.parent().is_none_or(|d| disk(d) != disk(p));
    (s.f_blocks > 0).then(|| (s.f_bavail * s.f_frsize, whole.then(|| s.f_blocks * s.f_frsize)))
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
    fn only_a_whole_disk_has_a_size() {
        let d = tempfile::tempdir().unwrap();
        assert!(free_space(Path::new("/")).unwrap().1.is_some() && free_space(d.path()).unwrap().1.is_none());
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KiB");
    }
}
