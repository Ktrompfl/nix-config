use crate::State;
pub use rustix::event::epoll::EventFlags;
use rustix::{
    event::{
        Timespec,
        epoll::{self, CreateFlags, EventData},
    },
    io::Errno,
};
use std::{
    collections::HashMap,
    io,
    mem::MaybeUninit,
    os::fd::{AsFd, OwnedFd},
    time::Instant,
};

pub type Handler = fn(&mut State, u64, EventFlags);

pub struct Events {
    epoll: OwnedFd,
    handlers: HashMap<u64, (Handler, Option<OwnedFd>)>,
    last: u64,
}

impl Events {
    pub fn new() -> io::Result<Self> {
        Ok(Self { epoll: epoll::create(CreateFlags::CLOEXEC)?, handlers: HashMap::new(), last: 0 })
    }

    pub fn add(&mut self, fd: &impl AsFd, handler: Handler) -> io::Result<u64> {
        self.last += 1;
        epoll::add(&self.epoll, fd, EventData::new_u64(self.last), EventFlags::IN)?;
        self.handlers.insert(self.last, (handler, None));
        Ok(self.last)
    }

    pub fn once(&mut self, fd: OwnedFd, handler: Handler) -> io::Result<u64> {
        let token = self.add(&fd, handler)?;
        self.handlers.insert(token, (handler, Some(fd)));
        Ok(token)
    }

    pub fn cancel(&mut self, token: u64) {
        if let Some((_, Some(fd))) = self.handlers.remove(&token) {
            let _ = epoll::delete(&self.epoll, &fd);
        }
    }

    pub fn wants(&self, token: u64, fd: &impl AsFd, flags: EventFlags) -> io::Result<()> {
        Ok(epoll::modify(&self.epoll, fd, EventData::new_u64(token), flags)?)
    }

    pub fn remove(&mut self, token: u64, fd: &impl AsFd) {
        if self.handlers.remove(&token).is_some() {
            let _ = epoll::delete(&self.epoll, fd);
        }
    }

    pub fn fired(&mut self, token: u64) -> Option<Handler> {
        let &(handler, ref once) = self.handlers.get(&token)?;
        if once.is_some() {
            self.cancel(token);
        }
        Some(handler)
    }

    pub fn wait(&self, deadline: Option<Instant>) -> io::Result<Vec<(u64, EventFlags)>> {
        let timeout = deadline.map(|d| {
            let t = d.saturating_duration_since(Instant::now());
            Timespec { tv_sec: t.as_secs() as _, tv_nsec: t.subsec_nanos().into() }
        });
        let mut buf = [MaybeUninit::uninit(); 64];
        match epoll::wait(&self.epoll, &mut buf, timeout.as_ref()) {
            Ok((events, _)) => Ok(events.iter().map(|e| (e.data.u64(), e.flags)).collect()),
            Err(Errno::INTR) => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }
}
