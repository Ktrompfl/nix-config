#![allow(unsafe_code)]

use crate::Dmabuf;
use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll},
    fs::{Mode, OFlags, open},
    ioctl::{Updater, ioctl, opcode},
};
use std::{
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    rc::Rc,
};

const SYNC_READ: u32 = 1;
const SYNC_WRITE: u32 = 2;
const FALLBACK_WAIT: Timespec = Timespec { tv_sec: 1, tv_nsec: 0 };

macro_rules! ioctls {
    ($($name:ident = $direction:ident $group:literal $number:literal { $($field:ident: $ty:ty),* })*) => {$(
        #[repr(C)]
        struct $name { $($field: $ty),* }

        impl $name {
            fn call(mut self, fd: BorrowedFd) -> io::Result<Self> {
                let request = unsafe { Updater::<{ opcode::$direction::<$name>($group, $number) }, _>::new(&mut self) };
                unsafe { ioctl(fd, request) }?;
                Ok(self)
            }
        }
    )*};
}

ioctls! {
    ExportSyncFile = read_write b'b' 2 { flags: u32, fd: i32 }
    ImportSyncFile = write b'b' 3 { flags: u32, fd: i32 }
    DestroySyncobj = read_write b'd' 0xc0 { handle: u32, pad: u32 }
    ImportSyncobj = read_write b'd' 0xc2 { handle: u32, flags: u32, fd: i32, pad: u32 }
    SignalTimeline = read_write b'd' 0xcd { handles: u64, points: u64, count: u32, flags: u32 }
    WatchSyncobj = read_write b'd' 0xcf { handle: u32, flags: u32, point: u64, fd: i32, pad: u32 }
}

fn wait(fence: BorrowedFd, timeout: Timespec) -> bool {
    poll(&mut [PollFd::new(&fence, PollFlags::IN)], Some(&timeout)).is_ok_and(|n| n > 0)
}

pub fn signaled(fence: &OwnedFd) -> bool {
    wait(fence.as_fd(), Timespec::default())
}

pub fn attach_fence(dmabuf: &Dmabuf, fence: BorrowedFd) {
    let Some(plane) = dmabuf.planes.first() else { return };
    let import = ImportSyncFile { flags: SYNC_WRITE, fd: fence.as_raw_fd() };
    if import.call(plane.fd.as_fd()).is_err() && !wait(fence, FALLBACK_WAIT) {
        log::warn!("the render fence did not signal within a second");
    }
}

pub fn pending_writes(dmabuf: &Dmabuf) -> Option<OwnedFd> {
    let plane = dmabuf.planes.first()?.fd.as_fd();
    let export = ExportSyncFile { flags: SYNC_READ, fd: -1 }.call(plane).ok()?;
    Some(unsafe { OwnedFd::from_raw_fd(export.fd) }).filter(|fence| !signaled(fence))
}

pub struct Drm(OwnedFd);

impl Drm {
    pub fn open(render_node: u64) -> io::Result<Rc<Self>> {
        let path = format!("/dev/dri/renderD{}", rustix::fs::minor(render_node));
        Ok(Rc::new(Self(open(path, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty())?)))
    }
}

pub struct Timeline {
    drm: Rc<Drm>,
    handle: u32,
}

impl Timeline {
    pub fn import(drm: &Rc<Drm>, fd: &OwnedFd) -> io::Result<Self> {
        let import = ImportSyncobj { handle: 0, flags: 0, fd: fd.as_raw_fd(), pad: 0 };
        Ok(Self { handle: import.call(drm.0.as_fd())?.handle, drm: drm.clone() })
    }

    pub fn wait(&self, point: u64) -> io::Result<OwnedFd> {
        let fd = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        WatchSyncobj { handle: self.handle, flags: 0, point, fd: fd.as_raw_fd(), pad: 0 }.call(self.drm.0.as_fd())?;
        Ok(fd)
    }

    pub fn signal(&self, point: u64) {
        let (handles, points) = (&raw const self.handle as u64, &raw const point as u64);
        if let Err(e) = (SignalTimeline { handles, points, count: 1, flags: 0 }).call(self.drm.0.as_fd()) {
            log::warn!("cannot signal release point: {e}");
        }
    }
}

impl Drop for Timeline {
    fn drop(&mut self) {
        let _ = DestroySyncobj { handle: self.handle, pad: 0 }.call(self.drm.0.as_fd());
    }
}
