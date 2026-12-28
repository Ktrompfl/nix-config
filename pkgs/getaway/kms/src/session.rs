use crate::Result;
use input::LibinputInterface;
use libseat::{Seat, SeatEvent};
use rustix::net::{AddressFamily, SocketFlags, SocketType, netlink};
use std::{
    cell::RefCell,
    collections::HashMap,
    os::fd::{AsFd, AsRawFd, OwnedFd, RawFd},
    path::Path,
    rc::Rc,
};

#[derive(Default)]
pub struct Session {
    seat: Option<Seat>,
    devices: HashMap<RawFd, libseat::Device>,
    changes: Rc<RefCell<Vec<bool>>>,
}

impl Session {
    fn open(&mut self, path: &Path) -> std::result::Result<OwnedFd, i32> {
        let device = self.seat.as_mut().ok_or(-1)?.open_device(&path).map_err(|e| -e.0)?;
        let fd = device.as_fd().try_clone_to_owned().map_err(|_| -1)?;
        self.devices.insert(fd.as_raw_fd(), device);
        Ok(fd)
    }
}

#[derive(Clone, Default)]
pub struct Shared(pub Rc<RefCell<Session>>);

impl Shared {
    pub fn open_seat(&self, path: &Path) -> Result<OwnedFd> {
        let changes = self.0.borrow().changes.clone();
        let seat = Seat::open(move |seat, event| {
            if let SeatEvent::Disable = event {
                let _ = seat.disable();
            }
            changes.borrow_mut().push(matches!(event, SeatEvent::Enable));
        })?;
        let mut session = self.0.borrow_mut();
        session.seat = Some(seat);
        let fd = session.open(path).map_err(|e| std::io::Error::from_raw_os_error(-e))?;
        session.changes.borrow_mut().clear();
        Ok(fd)
    }

    pub fn fd(&self) -> Option<OwnedFd> {
        self.0.borrow_mut().seat.as_mut()?.get_fd().ok()?.try_clone_to_owned().ok()
    }

    pub fn changes(&self) -> Vec<bool> {
        let mut session = self.0.borrow_mut();
        if let Some(seat) = session.seat.as_mut() {
            let _ = seat.dispatch(0);
        }
        std::mem::take(&mut *session.changes.borrow_mut())
    }

    pub fn switch_vt(&self, vt: i32) {
        if let Some(seat) = self.0.borrow_mut().seat.as_mut()
            && let Err(e) = seat.switch_session(vt)
        {
            log::warn!("cannot switch to vt {vt}: {e}");
        }
    }

    pub fn close(&self) {
        let mut session = self.0.borrow_mut();
        let devices: Vec<_> = session.devices.drain().map(|(_, d)| d).collect();
        if let Some(seat) = session.seat.as_mut() {
            for device in devices {
                let _ = seat.close_device(device);
            }
        }
    }
}

impl LibinputInterface for Shared {
    fn open_restricted(&mut self, path: &Path, _: i32) -> std::result::Result<OwnedFd, i32> {
        self.0.borrow_mut().open(path)
    }

    fn close_restricted(&mut self, fd: OwnedFd) {
        let mut session = self.0.borrow_mut();
        if let Some(device) = session.devices.remove(&fd.as_raw_fd())
            && let Some(seat) = session.seat.as_mut()
        {
            let _ = seat.close_device(device);
        }
    }
}

pub fn uevent_socket() -> Result<OwnedFd> {
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    let protocol = Some(netlink::KOBJECT_UEVENT);
    let socket = rustix::net::socket_with(AddressFamily::NETLINK, SocketType::DGRAM, flags, protocol)?;
    rustix::net::bind(&socket, &netlink::SocketAddrNetlink::new(0, 1))?;
    Ok(socket)
}

pub fn hotplugged(socket: &OwnedFd) -> bool {
    let mut buffer = [0; 8192];
    let mut drm = false;
    while let Ok(n) = rustix::io::read(socket, &mut buffer) {
        drm |= buffer[..n].split(|&b| b == 0).any(|field| field == b"SUBSYSTEM=drm");
    }
    drm
}
