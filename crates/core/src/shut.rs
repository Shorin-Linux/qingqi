//! What a helper can't do any more once it has begun. A file made to take one over gets no further than this.
//!
//! Two parts of the kernel help. Seccomp refuses system calls, and works everywhere we run. Landlock refuses files and
//! sockets by where they are. An older kernel knows less of it or nothing, and that part is left out then.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Needs {
    /// Reads files. It can't write or change any, start programs, or make a socket. Without Landlock it could still write.
    Nothing,
    /// The same, but it may start programs. They're shut in with it.
    Reader,
    /// The same as the first, but it has the sound devices and may reach the sound server. Before Linux with Landlock 9, it could reach
    /// every other server on this machine that listens at a path too. Where there's no sound server, ALSA's mixer
    /// needs no more than the devices: its socket in /tmp is for kernels older than any of this.
    Sound,
    /// Its decoders are programs that shut themselves in, which takes mounting. Landlock allows no mounts to whoever is kept
    /// from any files, so this one can still write and change files, start programs and reach servers at a path. Only the
    /// network, other programs' memory and signals, and servers without a path are out of reach.
    Programs,
}

// From linux/landlock.h, with the version that brought each.
const RUN: u64 = 1;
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

/// Has `c` keep away from everything outside that isn't a file: it can't send signals there, nor reach any server that listens
/// without a path, which is where X is. It can still do all else, also begin a jail of its own.
#[allow(dead_code)]
pub fn apart(c: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    if std::fs::metadata("/usr/bin/bwrap").is_ok_and(|m| m.mode() & 0o4000 != 0) { return; }
    // SAFETY: only system calls, as it's for no files.
    unsafe { c.pre_exec(|| { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0); landlock(Needs::Programs); Ok(()) }); }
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
        if files != 0 { allow(Path::new("/"), READ | LIST | if n == Needs::Reader { RUN } else { 0 }); }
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

/// What changes a file without opening it for writing, which Landlock doesn't mind.
#[cfg(target_arch = "x86_64")]
const CHANGES: [libc::c_long; 23] = [libc::SYS_truncate, libc::SYS_utime, libc::SYS_utimes, libc::SYS_futimesat, libc::SYS_utimensat, libc::SYS_setxattr, libc::SYS_lsetxattr, libc::SYS_fsetxattr,
    libc::SYS_removexattr, libc::SYS_lremovexattr, libc::SYS_fremovexattr, /* setxattrat */ 463, /* removexattrat */ 466, /* file_setattr */ 469, libc::SYS_creat,
    libc::SYS_chmod, libc::SYS_fchmod, libc::SYS_fchmodat, /* fchmodat2 */ 452, libc::SYS_chown, libc::SYS_fchown, libc::SYS_lchown, libc::SYS_fchownat];

/// No other program's memory, no ways around this filter, no network, and as far as it goes no programs, no sockets and no changes to files.
#[cfg(target_arch = "x86_64")]
fn seccomp(n: Needs) {
    // Where a jump goes: over so many lines, or to one of the last three.
    const ON: u8 = 0;
    const GONE: u8 = 253;
    const YES: u8 = 254;
    const NO: u8 = 255;
    let f = |code, k, jt, jf| libc::sock_filter { code, jt, jf, k };
    let is = |k: libc::c_long, jt, jf| f(0x15, k as u32, jt, jf);
    let load = |at| f(0x20, at, 0, 0);
    // The lower half of an argument.
    let arg = |n: u32| load(16 + n * 8);
    let mut v = vec![load(4), is(0xc000_003e, ON, NO), load(0), f(0x35, 0x4000_0000, NO, ON)];
    v.extend([libc::SYS_ptrace, libc::SYS_process_vm_readv, libc::SYS_process_vm_writev, libc::SYS_io_uring_setup, libc::SYS_bpf].map(|n| is(n, NO, ON)));
    if n != Needs::Programs {
        let runs: &[_] = if n == Needs::Reader { &[] } else { &[libc::SYS_execve, libc::SYS_execveat] };
        v.extend(runs.iter().chain(&CHANGES).map(|n| is(*n, NO, ON)));
        // Opening may cut a file off too. The newer call keeps its flags where they can't be read, and everyone knows the older one.
        let cuts = |n| f(0x45, n, NO, YES);
        v.extend([is(libc::SYS_open, ON, 2), arg(1), cuts(libc::O_TRUNC as u32), is(libc::SYS_openat, ON, 2), arg(2), cuts(libc::O_TRUNC as u32), is(libc::SYS_openat2, GONE, ON)]);
        // FS_IOC_SETFLAGS and FS_IOC_FSSETXATTR.
        v.extend([is(libc::SYS_ioctl, ON, 3), arg(1), is(0x4008_6602, NO, ON), is(0x401c_5820, NO, YES)]);
    }
    match n {
        Needs::Nothing | Needs::Reader => v.push(is(libc::SYS_socket, NO, YES)),
        Needs::Sound => v.extend([is(libc::SYS_socket, ON, YES), arg(0), is(libc::AF_UNIX.into(), YES, NO)]),
        // They set up a network of their own that leads nowhere, which takes the second kind. Others may lead out in ways of their own.
        Needs::Programs => v.extend([is(libc::SYS_socket, ON, YES), arg(0), is(libc::AF_UNIX.into(), YES, ON), is(libc::AF_NETLINK.into(), YES, NO)]),
    }
    let end = v.len();
    v.extend([0x0005_0000 | libc::ENOSYS as u32, 0x7fff_0000, 0x0005_0000 | libc::EPERM as u32].map(|k| f(0x06, k, 0, 0)));
    for (i, s) in v.iter_mut().enumerate().take(end) {
        if s.code & 7 != 5 { continue; }
        for j in [&mut s.jt, &mut s.jf] { *j = match *j { to @ GONE.. => end - i - 1 + (to - GONE) as usize, over => over as usize } as u8; }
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
        assert_eq!(can(Needs::Reader), [v < 1, true, false, false]);
        assert_eq!(can(Needs::Sound), [v < 1, false, v < 9, false]);
        let old = std::fs::metadata("/usr/bin/bwrap").is_ok_and(|m| m.mode() & 0o4000 != 0);
        assert_eq!(can(Needs::Programs), [true, true, true, old]);
    }

    /// What's left of a file's bytes, mode, time and attributes once a helper has tried to change each, and which sockets it gets.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn files_stay_as_they_are() {
        use std::os::unix::ffi::OsStrExt;
        let d = std::env::temp_dir().join(format!("bowu-keep-{}", std::process::id()));
        std::fs::create_dir(&d).unwrap();
        for n in [Needs::Nothing, Needs::Reader, Needs::Sound, Needs::Programs] {
            let f = d.join(format!("{n:?}"));
            std::fs::write(&f, "words").unwrap();
            let state = |f: &Path| { let m = f.metadata().unwrap(); (std::fs::read(f).unwrap(), m.mode(), m.mtime()) };
            let (before, at) = (state(&f), std::ffi::CString::new(f.as_os_str().as_bytes()).unwrap());
            let kinds = std::thread::spawn(move || {
                shut_in(n);
                let open = |how| unsafe { libc::open(at.as_ptr(), how) };
                if n != Needs::Programs {
                    // SAFETY: plain calls on a path and a file that are there.
                    unsafe {
                        let (o, t) = (open(libc::O_RDONLY), [libc::timespec { tv_sec: 9, tv_nsec: 0 }; 2]);
                        assert!(o >= 0 && open(libc::O_RDONLY | libc::O_TRUNC) < 0 && libc::truncate(at.as_ptr(), 1) < 0);
                        assert!(libc::chmod(at.as_ptr(), 0) < 0 && libc::fchmod(o, 0) < 0 && libc::syscall(452, libc::AT_FDCWD, at.as_ptr(), 0, 0) < 0);
                        assert!(libc::utimensat(libc::AT_FDCWD, at.as_ptr(), t.as_ptr(), 0) < 0 && libc::futimens(o, t.as_ptr()) < 0);
                        assert!(libc::fsetxattr(o, c"user.a".as_ptr(), c"b".as_ptr().cast(), 1, 0) < 0 && *libc::__errno_location() == libc::EPERM);
                        assert!(libc::syscall(libc::SYS_openat2, libc::AT_FDCWD, at.as_ptr(), 0, 0) < 0 && *libc::__errno_location() == libc::ENOSYS);
                        let mut flags = 0;
                        assert!(libc::ioctl(o, 0x4008_6602, &mut flags) < 0 && *libc::__errno_location() == libc::EPERM);
                    }
                }
                // Local ones, netlink, TCP, the kernel's ciphers, other machines on this one, and SMC, which may turn into TCP.
                [libc::AF_UNIX, libc::AF_NETLINK, libc::AF_INET, libc::AF_ALG, libc::AF_VSOCK, 43].map(|k| { let s = unsafe { libc::socket(k, if k == libc::AF_NETLINK { libc::SOCK_RAW } else if k == libc::AF_ALG { libc::SOCK_SEQPACKET } else { libc::SOCK_STREAM }, 0) }; s >= 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM) })
            }).join().unwrap();
            assert_eq!(state(&f), before);
            if n == Needs::Programs && std::fs::metadata("/usr/bin/bwrap").is_ok_and(|m| m.mode() & 0o4000 != 0) { continue; }
            assert_eq!(kinds, [!matches!(n, Needs::Nothing | Needs::Reader), n == Needs::Programs, false, false, false, false]);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn sound_servers() {
        let at = |v: &[(&str, &str)]| servers(|k| v.iter().find(|e| e.0 == k).map(|e| e.1.into())).iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!(at(&[("XDG_RUNTIME_DIR", "/run/me")]), "/run/me/pipewire-0 /run/pipewire/pipewire-0 /run/me/pulse/native");
        assert_eq!(at(&[("PIPEWIRE_REMOTE", "/a/b"), ("PULSE_SERVER", "unix:/c")]), "/a/b /c");
        assert_eq!(at(&[("PULSE_SERVER", "tcp:host")]), "/run/pipewire/pipewire-0");
    }
}
