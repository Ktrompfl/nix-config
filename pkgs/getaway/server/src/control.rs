use crate::{State, output, xdg};
use rustix::event::epoll::{self, EventData, EventFlags};
use std::{
    collections::HashMap,
    fs, io,
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
};
use wm::{Pick, Picked};

pub const LISTENER: u64 = 4;
const LONGEST: usize = 1 << 16;

pub struct Control {
    listener: UnixListener,
    path: PathBuf,
    requests: HashMap<u64, (UnixStream, Vec<u8>)>,
    picking: Option<u64>,
}

fn path(wayland: &Path) -> PathBuf {
    wayland.with_extension("control")
}

impl Control {
    pub fn bind(epoll: &impl std::os::fd::AsFd, wayland: &Path) -> io::Result<Self> {
        let path = path(wayland);
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        epoll::add(epoll, &listener, EventData::new_u64(LISTENER), EventFlags::IN)?;
        Ok(Self { listener, path, requests: HashMap::new(), picking: None })
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn accept(st: &mut State) {
    while let Some(Ok((stream, _))) = st.control.as_ref().map(|c| c.listener.accept()) {
        let id = st.next_id();
        if stream.set_nonblocking(true).is_ok()
            && epoll::add(&st.epoll, &stream, EventData::new_u64(id), EventFlags::IN).is_ok()
            && let Some(control) = &mut st.control
        {
            control.requests.insert(id, (stream, vec![]));
        }
    }
}

pub fn owns(st: &State, id: u64) -> bool {
    st.control.as_ref().is_some_and(|c| c.requests.contains_key(&id))
}

pub fn ready(st: &mut State, id: u64) {
    let Some(control) = &mut st.control else { return };
    if control.picking == Some(id) {
        return finish(st, None);
    }
    let Some((stream, request)) = control.requests.get_mut(&id) else { return };
    let mut chunk = [0; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) if request.len() + n <= LONGEST => request.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            _ => return answer(st, id, Err("cannot read the request".into())),
        }
    }
    let request = String::from_utf8_lossy(request).into_owned();
    let args: Vec<String> = request.split('\0').map(String::from).collect();
    if let Some(("pick", types)) = args.split_first().map(|(command, types)| (command.as_str(), types)) {
        return pick(st, id, types);
    }
    let mut requests = vec![];
    let reply = st.policy.command(&args, &mut requests);
    let reply = reply.and_then(|text| Ok(text + &st.perform(requests)?));
    st.shell.dirty = true;
    answer(st, id, reply);
}

fn answer(st: &mut State, id: u64, reply: Result<String, String>) {
    let Some((mut stream, _)) = st.control.as_mut().and_then(|c| c.requests.remove(&id)) else { return };
    let _ = epoll::delete(&st.epoll, &stream);
    let (status, text) = match &reply {
        Ok(text) => ("+", text),
        Err(e) => ("-", e),
    };
    let _ = stream.write_all([status, text].concat().as_bytes());
}

fn pick(st: &mut State, id: u64, types: &[String]) {
    finish(st, None);
    let Some(control) = &mut st.control else { return };
    let Some((stream, _)) = control.requests.get(&id) else { return };
    if epoll::modify(&st.epoll, stream, EventData::new_u64(id), EventFlags::empty()).is_err() {
        return answer(st, id, Err("cannot wait for the picker".into()));
    }
    control.picking = Some(id);
    st.policy.wm().pick(Some(match types {
        [only] if only == "point" => Pick::Point,
        types => Pick::Source { region: types.iter().any(|t| t == "region") },
    }));
    st.shell.dirty = true;
}

pub fn identify(st: &State, picked: Picked) -> Option<String> {
    Some(match picked {
        Picked::Window(w) => format!("toplevel:{}\n", xdg::managed_windows(st).find(|m| m.0 == w)?.1),
        Picked::Workspace(name) => format!("workspace:{name}\n"),
        Picked::Output(o) => format!("output:{}\n", output::find(st, o)?.info.name),
        Picked::Point => st.seat.pointer().map(|(x, y)| format!("point:{},{}\n", x.floor(), y.floor()))?,
        Picked::Region(r) => format!("region:{},{},{},{}\n", r.x, r.y, r.w, r.h),
    })
}

pub fn finish(st: &mut State, picked: Option<Picked>) {
    if let Some(id) = st.control.as_mut().and_then(|c| c.picking.take()) {
        let reply = picked.and_then(|p| identify(st, p));
        answer(st, id, reply.ok_or_else(|| "nothing was picked".into()));
    }
    st.policy.wm().pick(None);
    st.shell.dirty = true;
}

pub fn request(wayland: &Path, args: &[String]) -> io::Result<Result<String, String>> {
    let mut stream = UnixStream::connect(path(wayland))?;
    stream.write_all(args.join("\0").as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(match reply.split_at_checked(1) {
        Some(("+", text)) => Ok(text.into()),
        Some((_, error)) => Err(error.into()),
        None => Err("getaway went away".into()),
    })
}
