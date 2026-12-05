use crate::{State, output, xdg};
use rustix::event::epoll::{self, EventData, EventFlags};
use std::{
    fs, io,
    io::Write,
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
};
use wm::Picked;

pub const LISTENER: u64 = 4;
pub const REQUEST: u64 = 5;

pub struct Picker {
    listener: UnixListener,
    path: PathBuf,
    request: Option<UnixStream>,
}

pub fn path(wayland: &Path) -> PathBuf {
    wayland.with_extension("pick")
}

impl Picker {
    pub fn bind(epoll: &impl std::os::fd::AsFd, wayland: &Path) -> io::Result<Self> {
        let path = path(wayland);
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        epoll::add(epoll, &listener, EventData::new_u64(LISTENER), EventFlags::IN)?;
        Ok(Self { listener, path, request: None })
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn accept(st: &mut State) {
    let Some(picker) = &mut st.picker else { return };
    let Some(stream) = std::iter::from_fn(|| picker.listener.accept().ok()).map(|s| s.0).last() else { return };
    if epoll::add(&st.epoll, &stream, EventData::new_u64(REQUEST), EventFlags::IN).is_err() {
        return;
    }
    if let Some(old) = picker.request.replace(stream) {
        let _ = epoll::delete(&st.epoll, &old);
    }
    st.policy.pick(true);
    st.shell.dirty = true;
}

pub fn finish(st: &mut State, picked: Option<Picked>) {
    let reply = match picked {
        Some(Picked::Window(w)) => xdg::managed_windows(st).find(|m| m.0 == w).map(|m| format!("Window: {}\n", m.1)),
        Some(Picked::Workspace(name)) => Some(format!("Window: workspace-{name}\n")),
        Some(Picked::Output(o)) => output::find(st, o).map(|o| format!("Monitor: {}\n", o.info.name)),
        None => None,
    };
    if let Some(mut stream) = st.picker.as_mut().and_then(|p| p.request.take()) {
        let _ = epoll::delete(&st.epoll, &stream);
        if let Some(reply) = reply {
            let _ = stream.write_all(reply.as_bytes());
        }
    }
    st.policy.pick(false);
    st.shell.dirty = true;
}

pub fn pick(wayland: &Path) -> io::Result<String> {
    let mut reply = String::new();
    io::Read::read_to_string(&mut UnixStream::connect(path(wayland))?, &mut reply)?;
    Ok(reply)
}
