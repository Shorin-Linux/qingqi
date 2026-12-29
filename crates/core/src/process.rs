//! Running helper programs with progress and a way to stop them.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use crate::ops::Progress;

/// As much of a line is passed on. There are programs that never end theirs.
const LINE: usize = 1 << 16;

/// Reads to the end, with `line` for each line. Returns the end of it all.
fn lines(mut r: impl Read, line: &impl Fn(&str)) -> String {
    // Where the line begins, how far it's been searched for its end, and whether it was too long and has been passed on already.
    let (mut all, mut b, mut from, mut seen, mut long) = (Vec::new(), [0u8; 8192], 0, 0, false);
    while let Ok(n) = r.read(&mut b) && n > 0 {
        all.extend_from_slice(&b[..n]);
        while let Some(i) = all[seen..].iter().position(|b| *b == b'\n' || *b == b'\r') {
            let end = seen + i;
            if !long { line(&String::from_utf8_lossy(&all[from..end.min(from + LINE)])); }
            (from, seen, long) = (end + 1, end + 1, false);
        }
        seen = all.len();
        if !long && seen - from > LINE { line(&String::from_utf8_lossy(&all[from..from + LINE])); long = true; }
        if all.len() > 1 << 18 {
            let cut = if long { all.len() - LINE } else { from.min(all.len() - LINE) };
            all.drain(..cut);
            (from, seen) = (from.saturating_sub(cut), seen - cut);
        }
    }
    String::from_utf8_lossy(&all).into_owned()
}

/// Runs `c` to its end, or until the job is cancelled. `tick` runs now and then with its process id,
/// `line` for each line it prints. Returns whether it succeeded and the end of what it printed.
pub fn run(c: &mut Command, input: &str, p: &Progress, tick: impl Fn(u32), line: impl Fn(&str) + Sync) -> io::Result<(bool, String)> {
    die_with_us(c);
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| io::Error::new(e.kind(), format!("{}：{e}", c.get_program().to_string_lossy())))?;
    if let Some(mut i) = child.stdin.take() { i.write_all(input.as_bytes()).ok(); }
    let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    std::thread::scope(|s| {
        let line = &line;
        let (a, b) = (s.spawn(move || lines(out, line)), s.spawn(move || lines(err, line)));
        let mut wait = 2;
        let status = loop {
            if let Some(st) = child.try_wait()? { break st; }
            if p.cancel.load(Relaxed) { child.kill().ok(); }
            tick(child.id());
            std::thread::sleep(Duration::from_millis(wait));
            wait = (wait * 2).min(50);
        };
        Ok((status.success(), format!("{}\n{}", a.join().unwrap_or_default(), b.join().unwrap_or_default())))
    })
}

/// Has the kernel stop `c` when the thread that starts it ends, which covers bowu being killed or crashing.
/// That thread has to wait for `c`, as `run` does.
pub fn die_with_us(c: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe extern "C" { fn prctl(option: i32, ...) -> i32; }
    const PR_SET_PDEATHSIG: i32 = 1;
    let us = std::process::id();
    // SAFETY: only makes system calls, which is all that's allowed between fork and exec.
    unsafe {
        c.pre_exec(move || {
            if prctl(PR_SET_PDEATHSIG, 9 as std::ffi::c_ulong) != 0 { return Err(io::Error::last_os_error()); }
            // Already gone, before the kernel was told.
            if std::os::unix::process::parent_id() != us { return Err(io::ErrorKind::Interrupted.into()); }
            Ok(())
        });
    }
}

/// How much a process has read so far.
pub fn bytes_read(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/io")).ok().and_then(|s| s.lines().find_map(|l| l.strip_prefix("rchar: ")?.parse().ok())).unwrap_or(0)
}

/// A hidden folder for unfinished work, next to where the result goes. Removed when dropped.
#[derive(Debug)]
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(dir: &Path) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        loop {
            let p = dir.join(format!(".bowu-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
            match std::fs::create_dir(&p) { Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {} r => return r.map(|()| TempDir(p)) }
        }
    }
    pub fn path(&self) -> &Path { &self.0 }
    /// Removes those in `dir` whose programs were killed. The name says whose it was.
    pub fn sweep(dir: &Path) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let whose = e.file_name().to_str().and_then(|n| n.strip_prefix(".bowu-")?.split('-').next()?.parse::<u32>().ok());
            if whose.is_some_and(|p| !Path::new("/proc").join(p.to_string()).exists()) && e.file_type().is_ok_and(|t| t.is_dir()) { drop(TempDir(e.path())); }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Moved into place, usually.
        if !self.0.exists() || std::fs::remove_dir_all(&self.0).is_ok() { return; }
        // An archive can hold folders that don't allow removing what's in them.
        fn open(d: &Path) {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).ok();
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() { if e.file_type().is_ok_and(|t| t.is_dir()) { open(&e.path()); } }
        }
        open(&self.0);
        std::fs::remove_dir_all(&self.0).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Gives as many bytes at a time as it's told.
    struct Bits<'a>(&'a [u8], usize);
    impl Read for Bits<'_> { fn read(&mut self, b: &mut [u8]) -> io::Result<usize> { let n = self.1.min(self.0.len()).min(b.len()); b[..n].copy_from_slice(&self.0[..n]); self.0 = &self.0[n..]; Ok(n) } }
    fn all(b: &[u8], step: usize) -> (Vec<String>, String) { let v = RefCell::new(vec![]); let t = lines(Bits(b, step), &|l: &str| v.borrow_mut().push(l.to_owned())); (v.into_inner(), t) }

    #[test]
    fn what_a_killed_one_left_goes() {
        let d = tempfile::tempdir().unwrap();
        let mine = TempDir::new(d.path()).unwrap();
        // No process has a number as high.
        for n in [".bowu-4194305-0", ".bowu-4194305-1/in", ".bowu-x-1", ".bowu", "bowu-4194305-0"] { std::fs::create_dir_all(d.path().join(n)).unwrap(); }
        std::fs::write(d.path().join(".bowu-4194305-1/in/file"), "x").unwrap();
        std::fs::set_permissions(d.path().join(".bowu-4194305-1/in"), std::os::unix::fs::PermissionsExt::from_mode(0o500)).unwrap();
        std::os::unix::fs::symlink(d.path().join(".bowu-x-1"), d.path().join(".bowu-4194305-2")).unwrap();
        TempDir::sweep(d.path());
        let mut left: Vec<_> = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().path()).collect();
        left.sort();
        let mut want = vec![mine.path().to_owned(), d.path().join(".bowu"), d.path().join(".bowu-4194305-2"), d.path().join(".bowu-x-1"), d.path().join("bowu-4194305-0")];
        want.sort();
        assert_eq!(left, want);
    }
    #[test]
    fn what_programs_usually_print() {
        let t = "first\n 10%\r 20%\r100%\r\n\n中文\nnot ended";
        for step in [1, 2, 3, 7, 8192] { assert_eq!(all(t.as_bytes(), step), (["first", " 10%", " 20%", "100%", "", "", "中文"].map(String::from).to_vec(), t.to_owned()), "{step}"); }
        // Every line of a lot of them, but only the end of the text.
        let t: String = (0..60000).map(|i| format!("line {i}\n")).collect();
        let (v, end) = all(t.as_bytes(), 8192);
        assert!(v.len() == 60000 && v[59999] == "line 59999" && t.ends_with(&end) && end.len() >= LINE && end.len() <= (1 << 18) + 8192);
    }
    #[test]
    fn a_line_that_never_ends() {
        let mut t = b"before\n".to_vec();
        t.resize(20 << 20, b'x');
        let (v, end) = all(&t, 8192);
        assert!(v.len() == 2 && v[1].len() == LINE && end.len() <= (1 << 18) + 8192, "{} {}", v.len(), end.len());
        // What comes after it is as always.
        t.extend_from_slice(b"\nafter\r");
        let (v, end) = all(&t, 8192);
        assert!(v.len() == 3 && v[2] == "after" && end.ends_with("x\nafter\r"));
    }
}
