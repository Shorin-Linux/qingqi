//! Tells when folders change, through inotify.

use std::collections::BTreeSet;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

#[derive(Clone)]
pub struct Watcher(Option<Arc<OwnedFd>>);

impl Watcher {
    /// `changed` gets the watch's number, at most about eight times a second.
    pub fn new(changed: impl Fn(i32) + Send + 'static) -> Self {
        let Ok(fd) = inotify::init(CreateFlags::CLOEXEC) else { return Watcher(None) };
        let fd = Arc::new(fd);
        let own = fd.clone();
        std::thread::spawn(move || {
            let mut buf = [MaybeUninit::uninit(); 16384];
            let mut r = inotify::Reader::new(&*own, &mut buf);
            loop {
                let mut hit = BTreeSet::new();
                loop {
                    match r.next() { Ok(e) => { hit.insert(e.wd()); } Err(rustix::io::Errno::INTR) => continue, Err(_) => return }
                    if r.is_buffer_empty() { break; }
                }
                hit.into_iter().for_each(&changed);
                std::thread::sleep(Duration::from_millis(120));
            }
        });
        Watcher(Some(fd))
    }

    pub fn add(&self, p: &Path) -> Option<i32> {
        let f = WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::MOVED_FROM | WatchFlags::MOVED_TO | WatchFlags::CLOSE_WRITE | WatchFlags::ATTRIB | WatchFlags::DELETE_SELF | WatchFlags::MOVE_SELF;
        inotify::add_watch(self.0.as_ref()?, p, f).ok()
    }

    pub fn remove(&self, wd: i32) {
        if let Some(fd) = &self.0 { inotify::remove_watch(fd, wd).ok(); }
    }
}
