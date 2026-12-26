//! Gives back memory that only mirrors files on disk.
//!
//! Starting up reads in most of the program, the graphics driver and the fonts, and nearly all of it
//! is never looked at again. Those pages can be dropped at any time: the kernel reads them back, mostly
//! from its cache, the next time they're touched.

use std::ffi::{c_int, c_void};
use std::sync::{Arc, atomic::{AtomicU32, Ordering::Relaxed}};
use std::time::Duration;

unsafe extern "C" { fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int; }
const MADV_DONTNEED: c_int = 4;

/// Drops every page that's an untouched copy of a file. Returns how many bytes were mapped there.
pub fn release() -> usize {
    let Ok(maps) = std::fs::read_to_string("/proc/self/smaps") else { return 0 };
    let mut freed = 0;
    for (at, len, rss) in droppable(&maps) {
        // SAFETY: `droppable` only yields private mappings of files that can't be written to and hold
        // no page of their own, so whatever is dropped reads back the same from the file.
        if unsafe { madvise(at as *mut c_void, len, MADV_DONTNEED) } == 0 { freed += rss; }
    }
    freed
}

/// The address, length and resident bytes of the mappings `release` may drop.
///
/// Libraries also have read-only parts the loader has filled in (relocations). Losing those would crash
/// the program, and one may be half done while another thread loads a library. So this takes code, which
/// is never filled in, and read-only data only from the start of a file, where those parts never are.
fn droppable(smaps: &str) -> Vec<(usize, usize, usize)> {
    let (mut out, mut cur) = (vec![], None);
    for l in smaps.lines() {
        let w: Vec<&str> = l.split_ascii_whitespace().collect();
        if let Some((a, b)) = w.first().and_then(|r| r.split_once('-')).and_then(|(a, b)| Some((usize::from_str_radix(a, 16).ok()?, usize::from_str_radix(b, 16).ok()?))) {
            let start = w.get(2).is_some_and(|o| o.bytes().all(|b| b == b'0'));
            let file = w.get(5).is_some_and(|p| p.starts_with('/') && !p.starts_with("/dev/") && !p.starts_with("/memfd:"));
            cur = (file && (w[1] == "r-xp" || w[1] == "r--p" && start)).then_some((a, b - a, 0));
        } else if let (Some(c), Some(n)) = (&mut cur, w.get(1).and_then(|n| n.parse::<usize>().ok())) {
            match w[0] {
                "Rss:" => c.2 = n * 1024,
                "Anonymous:" => { if n == 0 && c.2 > 0 { out.push(*c); } cur = None; }
                _ => {}
            }
        }
    }
    out
}

/// Calls `release` once the program has had nothing to do for a while.
pub struct Idle { beats: Arc<AtomicU32>, thread: std::thread::Thread }

impl Idle {
    pub fn start(wait: Duration) -> Self {
        let beats = Arc::new(AtomicU32::new(0));
        let b = beats.clone();
        let t = std::thread::spawn(move || {
            let mut done = 0;
            loop {
                while b.load(Relaxed) == done { std::thread::park(); }
                loop {
                    done = b.load(Relaxed);
                    std::thread::sleep(wait);
                    if b.load(Relaxed) == done { break; }
                }
                release();
            }
        });
        Idle { beats, thread: t.thread().clone() }
    }

    /// Something happened, so wait again.
    pub fn busy(&self) { self.beats.fetch_add(1, Relaxed); self.thread.unpark(); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_untouched_file_pages() {
        let m = |head: &str, anon: u32| format!("{head}\nSize: 8 kB\nRss: 8 kB\nAnonymous: {anon} kB\nVmFlags: rd mr\n");
        let s = [
            m("1000-3000 r-xp 00001000 00:1b 5 /usr/bin/x", 0), m("3000-5000 r--p 00000000 00:1b 5 /usr/lib/y.so", 0),
            m("5000-7000 r--p 00004000 00:1b 5 /usr/lib/y.so", 0), m("7000-9000 r-xp 00001000 00:1b 5 /usr/bin/x", 4),
            m("9000-b000 rw-p 00000000 00:1b 5 /usr/bin/x", 0), m("b000-d000 r-xp 00000000 00:00 0", 0), m("d000-f000 r--s 00000000 00:1b 5 /usr/z", 0),
        ].concat();
        assert_eq!(droppable(&s), [(0x1000, 0x2000, 8192), (0x3000, 0x2000, 8192)]);
    }

    #[test]
    fn keeps_working_after_release() {
        assert!(release() > 0);
        assert_eq!(format!("{:?}", vec![1.5, 2.0]), "[1.5, 2.0]");
        assert!(std::thread::spawn(release).join().is_ok());
    }
}
