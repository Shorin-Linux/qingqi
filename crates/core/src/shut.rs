//! What a helper can't do any more once it has begun. A file made to take one over gets no further than this.
//!
//! Two parts of the kernel help. Seccomp refuses system calls, and works everywhere we run. Landlock refuses files and
//! sockets by where they are. An older kernel knows less of it or nothing, and that part is left out then.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Needs {
    /// Reads files. It can't write any, start programs, or make a socket.
    Nothing,
    /// The same, but it has the sound devices and may reach the sound server. Before Linux with Landlock 9, it could reach
    /// every other server on this machine that listens at a path too.
    Sound,
    /// Its decoders are programs that shut themselves in, which takes mounting. Landlock allows no mounts to whoever is kept
    /// from any files, so this one can still write files, start programs and reach servers at a path. Only the network,
    /// other programs' memory and signals, and servers without a path are out of reach.
    Programs,
}

// From linux/landlock.h, with the version that brought each.
const WRITE: u64 = 1 << 1;
const READ: u64 = 1 << 2;
const LIST: u64 = 1 << 3;
const DEVICE: u64 = 1 << 15;
const SERVER: u64 = 1 << 16;
const FILES: [(i64, u64); 5] = [(1, (1 << 13) - 1), (2, 1 << 13), (3, 1 << 14), (5, DEVICE), (9, SERVER)];
/// Servers without a path, and signals.
const SCOPES: (i64, u64) = (6, 3);
/// Says nothing in the system's log of what's refused.
const QUIET: (i64, u32) = (7, 1);

#[repr(C)]
struct Rules { files: u64, net: u64, scopes: u64 }
#[repr(C, packed)]
struct Rule { may: u64, at: i32 }

/// Shuts in this thread and whatever it starts, for good. To be called before there are other threads.
pub fn shut_in(n: Needs) {
    // A decoder's jail that only works with root's help would lose that.
    if n == Needs::Programs && std::fs::metadata("/usr/bin/bwrap").is_ok_and(|m| m.mode() & 0o4000 != 0) { return; }
    // SAFETY: only tells the kernel. Both of the others need it.
    unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0); }
    landlock(n);
    seccomp(n);
}

/// The version there is, or less than 1.
fn version() -> i64 { unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<Rules>(), 0, 1) } }

fn landlock(n: Needs) -> Option<()> {
    let v = version();
    if v < 1 { return None; }
    let files = if n == Needs::Programs { 0 } else { FILES.iter().filter(|f| f.0 <= v).fold(0, |a, f| a | f.1) };
    let r = Rules { files, net: 0, scopes: if v >= SCOPES.0 { SCOPES.1 } else { 0 } };
    if r.files == 0 && r.scopes == 0 { return None; }
    // SAFETY: the structures are the kernel's, which copies them. It takes a longer one than it knows if the rest is 0.
    unsafe {
        let set = libc::syscall(libc::SYS_landlock_create_ruleset, &r, size_of::<Rules>(), 0) as i32;
        if set < 0 { return None; }
        let set = OwnedFd::from_raw_fd(set);
        let allow = |p: &Path, may: u64| {
            let Ok(f) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_CLOEXEC).open(p) else { return };
            let rule = Rule { may: may & files, at: f.as_raw_fd() };
            if rule.may != 0 { libc::syscall(libc::SYS_landlock_add_rule, set.as_raw_fd(), 1, &rule, 0); }
        };
        if files != 0 { allow(Path::new("/"), READ | LIST); }
        if n == Needs::Sound {
            allow(Path::new("/dev/snd"), READ | LIST | WRITE | DEVICE);
            for p in servers(|k| std::env::var_os(k).map(PathBuf::from)) { allow(&p, SERVER); }
        }
        libc::syscall(libc::SYS_landlock_restrict_self, set.as_raw_fd(), if v >= QUIET.0 { QUIET.1 } else { 0 });
    }
    Some(())
}

/// Where the sound server may be, as its libraries look for it.
fn servers(env: impl Fn(&str) -> Option<PathBuf>) -> Vec<PathBuf> {
    let run = env("XDG_RUNTIME_DIR");
    let name = env("PIPEWIRE_REMOTE").unwrap_or("pipewire-0".into());
    // A whole path stays what it is.
    let mut v: Vec<PathBuf> = [env("PIPEWIRE_RUNTIME_DIR"), run.clone(), Some("/run/pipewire".into())].into_iter().flatten().map(|d| d.join(&name)).collect();
    v.extend(env("PULSE_RUNTIME_PATH").map(|d| d.join("native")));
    v.extend(run.map(|d| d.join("pulse/native")));
    v.extend(env("PULSE_SERVER").and_then(|s| { let s = s.to_str()?; Some(s.strip_prefix("unix:").unwrap_or(s).into()) }));
    v.retain(|p| p.is_absolute());
    v
}

/// No other program's memory, no ways around this filter, no network, and as far as it goes no programs and no sockets.
#[cfg(target_arch = "x86_64")]
fn seccomp(n: Needs) {
    // Where a jump goes: on to the next line, or to one of the last two.
    const ON: u8 = 0;
    const YES: u8 = 254;
    const NO: u8 = 255;
    let f = |code, k, jt, jf| libc::sock_filter { code, jt, jf, k };
    let is = |k: libc::c_long, jt, jf| f(0x15, k as u32, jt, jf);
    let load = |at| f(0x20, at, 0, 0);
    let mut v = vec![load(4), is(0xc000_003e, ON, NO), load(0), f(0x35, 0x4000_0000, NO, ON)];
    v.extend([libc::SYS_ptrace, libc::SYS_process_vm_readv, libc::SYS_process_vm_writev, libc::SYS_io_uring_setup, libc::SYS_bpf].map(|n| is(n, NO, ON)));
    if n != Needs::Programs { v.extend([libc::SYS_execve, libc::SYS_execveat].map(|n| is(n, NO, ON))); }
    match n {
        Needs::Nothing => v.push(is(libc::SYS_socket, NO, YES)),
        Needs::Sound => v.extend([is(libc::SYS_socket, ON, YES), load(16), is(libc::AF_UNIX.into(), YES, NO)]),
        // They set up a network of their own that leads nowhere, and that takes other kinds.
        Needs::Programs => v.extend([is(libc::SYS_socket, ON, YES), load(16), is(libc::AF_INET.into(), NO, ON), is(libc::AF_INET6.into(), NO, YES)]),
    }
    let end = v.len();
    v.extend([f(0x06, 0x7fff_0000, 0, 0), f(0x06, 0x0005_0000 | libc::EPERM as u32, 0, 0)]);
    for (i, s) in v.iter_mut().enumerate().take(end) {
        if s.code & 7 != 5 { continue; }
        for j in [&mut s.jt, &mut s.jf] { *j = match *j { YES => end - i - 1, NO => end - i, on => on as usize } as u8; }
    }
    let p = libc::sock_fprog { len: v.len() as u16, filter: v.as_mut_ptr() };
    // SAFETY: the kernel copies the filter, which is complete.
    unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &p); }
}
#[cfg(not(target_arch = "x86_64"))]
fn seccomp(_: Needs) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::process::Command;

    /// Whether it can write a file, start a program, reach a server of this machine and one of the network. It can always read.
    fn can(n: Needs) -> [bool; 4] {
        // A short path, as those of sockets have to be.
        let d = std::env::temp_dir().join(format!("bowu-shut-{}-{n:?}", std::process::id()));
        std::fs::create_dir(&d).unwrap();
        std::fs::write(d.join("old"), "x").unwrap();
        let (_near, far) = (UnixListener::bind(d.join("server")).unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
        let (at, e) = (far.local_addr().unwrap(), d.clone());
        // Only this thread is shut in.
        let r = std::thread::spawn(move || {
            shut_in(n);
            assert_eq!(std::fs::read(e.join("old")).unwrap(), b"x");
            [std::fs::write(e.join("new"), "x").is_ok() || std::fs::write(e.join("old"), "y").is_ok() || std::fs::remove_file(e.join("old")).is_ok(), Command::new("true").status().is_ok(), UnixStream::connect(e.join("server")).is_ok(), TcpStream::connect(at).is_ok()]
        }).join().unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        r
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn helpers_are_shut_in() {
        let v = version();
        assert_eq!(can(Needs::Nothing), [v < 1, false, false, false]);
        assert_eq!(can(Needs::Sound), [v < 1, false, v < 9, false]);
        let old = std::fs::metadata("/usr/bin/bwrap").is_ok_and(|m| m.mode() & 0o4000 != 0);
        assert_eq!(can(Needs::Programs), [true, true, true, old]);
    }

    #[test]
    fn sound_servers() {
        let at = |v: &[(&str, &str)]| servers(|k| v.iter().find(|e| e.0 == k).map(|e| e.1.into())).iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!(at(&[("XDG_RUNTIME_DIR", "/run/me")]), "/run/me/pipewire-0 /run/pipewire/pipewire-0 /run/me/pulse/native");
        assert_eq!(at(&[("PIPEWIRE_REMOTE", "/a/b"), ("PULSE_SERVER", "unix:/c")]), "/a/b /c");
        assert_eq!(at(&[("PULSE_SERVER", "tcp:host")]), "/run/pipewire/pipewire-0");
    }
}
