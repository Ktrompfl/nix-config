use crate::{State, output, xdg};
use rustix::event::epoll::{self, EventData, EventFlags};
use std::{
    fs, io,
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
};
use wm::{Pick, Picked};

pub const LISTENER: u64 = 4;
pub const REQUEST: u64 = 5;

pub struct Picker {
    listener: UnixListener,
    path: PathBuf,
    request: Option<UnixStream>,
    types: Option<Vec<u8>>,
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
        Ok(Self { listener, path, request: None, types: None })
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
    if stream.set_nonblocking(true).is_err()
        || epoll::add(&st.epoll, &stream, EventData::new_u64(REQUEST), EventFlags::IN).is_err()
    {
        return;
    }
    if let Some(old) = picker.request.replace(stream) {
        let _ = epoll::delete(&st.epoll, &old);
    }
    picker.types = Some(Vec::new());
    st.policy.pick(None);
    st.shell.dirty = true;
}

pub fn readable(st: &mut State) {
    let Some(picker) = &mut st.picker else { return };
    let (Some(stream), Some(types)) = (&mut picker.request, &mut picker.types) else { return finish(st, None) };
    let mut chunk = [0; 256];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) if types.len() + n <= 4096 => types.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            _ => return finish(st, None),
        }
    }
    let text = String::from_utf8_lossy(types);
    let pick = match text.split_whitespace().eq(["point"]) {
        true => Pick::Point,
        false => Pick::Source { region: text.split_whitespace().any(|t| t == "region") },
    };
    picker.types = None;
    if epoll::modify(&st.epoll, &*stream, EventData::new_u64(REQUEST), EventFlags::empty()).is_err() {
        return finish(st, None);
    }
    st.policy.pick(Some(pick));
    st.shell.dirty = true;
}

pub fn finish(st: &mut State, picked: Option<Picked>) {
    let reply = match picked {
        Some(Picked::Window(w)) => xdg::managed_windows(st).find(|m| m.0 == w).map(|m| format!("toplevel:{}\n", m.1)),
        Some(Picked::Workspace(name)) => Some(format!("workspace:{name}\n")),
        Some(Picked::Output(o)) => output::find(st, o).map(|o| format!("output:{}\n", o.info.name)),
        Some(Picked::Point) => st.seat.pointer().map(|(x, y)| format!("point:{},{}\n", x.floor(), y.floor())),
        Some(Picked::Region(r)) => Some(format!("region:{},{},{},{}\n", r.x, r.y, r.w, r.h)),
        None => None,
    };
    if let Some(picker) = &mut st.picker {
        picker.types = None;
    }
    if let Some(mut stream) = st.picker.as_mut().and_then(|p| p.request.take()) {
        let _ = epoll::delete(&st.epoll, &stream);
        if let Some(reply) = reply {
            let _ = stream.write_all(reply.as_bytes());
        }
    }
    st.policy.pick(None);
    st.shell.dirty = true;
}

pub fn pick(wayland: &Path, types: &str) -> io::Result<String> {
    let mut stream = UnixStream::connect(path(wayland))?;
    stream.write_all(types.as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(reply)
}
