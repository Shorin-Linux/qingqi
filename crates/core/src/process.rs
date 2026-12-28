//! Running helper programs with progress and a way to stop them.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use crate::ops::Progress;

/// Runs `c` to its end, or until the job is cancelled. `tick` runs now and then with its process id,
/// `line` for each line it prints. Returns whether it succeeded and the end of what it printed.
pub fn run(c: &mut Command, input: &str, p: &Progress, tick: impl Fn(u32), line: impl Fn(&str) + Sync) -> io::Result<(bool, String)> {
    die_with_us(c);
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| io::Error::new(e.kind(), format!("{}：{e}", c.get_program().to_string_lossy())))?;
    if let Some(mut i) = child.stdin.take() { i.write_all(input.as_bytes()).ok(); }
    let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let read = |mut r: Box<dyn Read + Send>| {
        let (mut all, mut b, mut from) = (Vec::new(), [0u8; 8192], 0);
        while let Ok(n) = r.read(&mut b) && n > 0 {
            all.extend_from_slice(&b[..n]);
            while let Some(i) = all[from..].iter().position(|b| *b == b'\n' || *b == b'\r') { line(&String::from_utf8_lossy(&all[from..from + i])); from += i + 1; }
            if all.len() > 1 << 18 { let cut = from.min(all.len() - (1 << 16)); all.drain(..cut); from -= cut; }
        }
        String::from_utf8_lossy(&all).into_owned()
    };
    std::thread::scope(|s| {
        let read = &read;
        let (a, b) = (s.spawn(move || read(Box::new(out))), s.spawn(move || read(Box::new(err))));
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
