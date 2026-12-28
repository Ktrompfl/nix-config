use crate::{
    Capability, Caps, ClientId, Key, State, capture, constraints, dnd, events::EventFlags, gamma, input,
    output_management, scale, security, selection, session_lock, surface, xdg,
};
use kms::OutputId;
use rustix::net::sockopt::socket_peercred;
use std::{
    any::Any,
    fs,
    ops::{Deref, DerefMut},
    os::{fd::AsFd, unix::net::UnixStream},
    rc::Rc,
};
use wire::*;

pub struct Client {
    pub conn: Connection,
    pub caps: Caps,
    pub pools: Rc<()>,
    pub sandbox: Option<Rc<security::Sandbox>>,
    pub exe: String,
}

impl Client {
    pub fn state<T: 'static>(&self, id: u32) -> Option<&T> {
        self.get(id)?.state()
    }

    pub fn states<T: 'static>(&self) -> impl Iterator<Item = (Obj, &T)> {
        self.objects().filter_map(|o| Some((o.obj, o.state()?)))
    }

    pub fn each_state<T: 'static>(&mut self, mut f: impl FnMut(&mut Out, Obj, &mut T)) {
        self.each_mut(|out, o| {
            let obj = o.obj;
            if let Some(x) = o.state_mut() {
                f(out, obj, x);
            }
        });
    }

    pub fn forget<T: 'static>(&mut self, gone: impl Fn(&T) -> bool, mut f: impl FnMut(&mut Out, Obj)) {
        self.each_mut(|out, o| {
            if o.state().is_some_and(&gone) {
                o.take::<T>();
                f(out, o.obj);
            }
        });
    }

    pub fn output(&self, id: u32) -> Option<OutputId> {
        self.state::<scale::WlOutput>(id)?.output
    }

    pub fn outputs(&self) -> Vec<(Obj, Option<OutputId>)> {
        self.states::<scale::WlOutput>().map(|(obj, o)| (obj, o.output)).collect()
    }
}

impl State {
    pub(crate) fn get<T: 'static>(&self, key: Key) -> Option<&T> {
        self.clients.get(&key.0)?.state(key.1)
    }

    pub(crate) fn get_mut<T: 'static>(&mut self, key: Key) -> Option<&mut T> {
        self.clients.get_mut(&key.0)?.get_mut(key.1)?.state_mut()
    }

    pub(crate) fn take<T: 'static>(&mut self, key: Key) -> Option<T> {
        self.clients.get_mut(&key.0)?.get_mut(key.1)?.take()
    }

    pub(crate) fn set(&mut self, key: Key, state: impl Any) {
        if let Some(o) = self.clients.get_mut(&key.0).and_then(|c| c.get_mut(key.1)) {
            o.set(state);
        }
    }

    pub(crate) fn states<T: 'static>(&self) -> impl Iterator<Item = (ClientId, Obj, &T)> {
        self.clients.iter().flat_map(|(&c, client)| client.states().map(move |(obj, x)| (c, obj, x)))
    }

    pub(crate) fn each<T: 'static>(&mut self, mut f: impl FnMut(&mut Out, Obj, &mut T)) {
        self.clients.values_mut().for_each(|client| client.each_state(&mut f));
    }

    pub(crate) fn forget<T: 'static>(&mut self, gone: impl Fn(&T) -> bool, mut f: impl FnMut(&mut Out, Obj)) {
        self.clients.values_mut().for_each(|client| client.forget(&gone, &mut f));
    }

    pub(crate) fn each_of(&mut self, c: ClientId, interface: Interface, f: impl FnMut(&mut Out, Obj)) {
        if let Some(client) = self.clients.get_mut(&c) {
            client.each(interface, f);
        }
    }
}

pub fn enter(
    entered: &mut Vec<u32>,
    all: &[(Obj, Option<OutputId>)],
    on: &[OutputId],
    mut f: impl FnMut(u32, bool),
) -> bool {
    let old = std::mem::take(entered);
    let mut changed = false;
    for &(output, id) in all {
        let wanted = id.is_some_and(|id| on.contains(&id));
        if wanted != old.contains(&output.id) {
            f(output.id, wanted);
            changed = true;
        }
        if wanted {
            entered.push(output.id);
        }
    }
    changed
}

impl Deref for Client {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl DerefMut for Client {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

pub fn accept(st: &mut State) {
    while let Ok((stream, _)) = st.socket.listener.accept() {
        let name = executable(&stream).unwrap_or_default();
        let caps = st.config.permissions(&name) | Capability::SecurityContext.bit();
        add(st, stream, caps, None);
    }
}

pub fn add(st: &mut State, stream: UnixStream, caps: Caps, sandbox: Option<Rc<security::Sandbox>>) {
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    let Ok(c) = st.events.add(&stream, ready) else { return };
    let exe = executable(&stream).unwrap_or_default();
    log::debug!("client {c} connected: {exe} caps {caps:#x} sandbox {sandbox:?}");
    st.clients.insert(c, Client { conn: Connection::new(stream), caps, pools: Default::default(), sandbox, exe });
}

fn executable(stream: &impl AsFd) -> Option<String> {
    let pid = socket_peercred(stream).ok()?.pid.as_raw_nonzero();
    let path = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let name = path.file_name()?.to_str()?;
    Some(name.strip_prefix('.').and_then(|n| n.strip_suffix("-wrapped")).unwrap_or(name).to_string())
}

fn ready(st: &mut State, c: ClientId, flags: EventFlags) {
    if !flags.intersects(EventFlags::IN | EventFlags::HUP | EventFlags::ERR) {
        return;
    }
    let Some(client) = st.clients.get_mut(&c) else { return };
    let Ok(mut input) = client.receive() else { return disconnect(st, c) };
    match process(st, c, &mut input) {
        Ok(()) => st.client(c).restore(input),
        Err(e) => fail(st, c, e),
    }
}

fn process(st: &mut State, c: ClientId, input: &mut Input) -> Res {
    let malformed = |e| Error::new(DISPLAY.id, wl_display::error::INVALID_METHOD, format!("{e:?}"));
    while let Some(mut msg) = input.message().map_err(malformed)? {
        if wire::dispatch(st, c, &mut msg)? {
            remove_object(st, c, msg.id);
        }
    }
    Ok(())
}

pub fn send_destructor(st: &mut State, c: ClientId, obj: Obj, event: impl FnOnce(&mut Out, Obj)) {
    st.send(c, |out| event(out, obj));
    remove_object(st, c, obj.id);
}

pub fn raise_fd_limit() {
    use rustix::process::{Resource, getrlimit, setrlimit};
    let mut limit = getrlimit(Resource::Nofile);
    if limit.current < limit.maximum {
        limit.current = limit.maximum;
        if let Err(e) = setrlimit(Resource::Nofile, limit) {
            log::warn!("cannot raise the descriptor limit: {e}");
        }
    }
}

pub fn remove_object(st: &mut State, c: ClientId, id: u32) {
    if let Some(object) = st.clients.get_mut(&c).and_then(|client| client.delete(id)) {
        destroyed(st, c, object);
    }
}

fn destroyed(st: &mut State, c: ClientId, mut o: Object) {
    let (key, surface) = ((c, o.obj.id), (c, o.data));
    match o.interface {
        Interface::WlSurface => surface::destroy(st, key),
        Interface::WlOutput => st.changed.clients = true,
        Interface::ZwpLockedPointerV1 | Interface::ZwpConfinedPointerV1 => constraints::gone(st, surface, o.obj),
        Interface::ZwpIdleInhibitorV1 | Interface::WpFractionalScaleV1 | Interface::WpLinuxDrmSyncobjSurfaceV1 => {
            surface::extension_gone(st, surface, o.interface)
        }
        Interface::ExtSessionLockV1 => session_lock::lock_gone(st, c, o.obj),
        Interface::XdgDialogV1 => xdg::modal(st, surface, false),
        Interface::ZwlrOutputConfigurationV1 => output_management::config_gone(st, key),
        Interface::ZwpKeyboardShortcutsInhibitorV1 => input::update_inhibitors(st),
        _ => {}
    }
    if o.state::<selection::Source>().is_some() {
        selection::source_gone(st, key);
    } else if let Some(offer) = o.take() {
        dnd::offer_gone(st, o.obj, offer);
    } else if let Some(gamma::Control { output, .. }) = o.take() {
        gamma::set(st, output, None);
    } else if let Some(session) = o.take() {
        capture::session_gone(st, c, session);
    } else if let Some(frame) = o.take() {
        capture::frame_gone(st, key, frame);
    } else if let Some(xdg::Exported { handle }) = o.take() {
        xdg::revoke(st, &handle);
    } else if let Some(imported) = o.take() {
        xdg::unparent(st, imported);
    }
}

pub fn fail(st: &mut State, c: ClientId, e: Error) {
    log::warn!("client {c}: protocol error on object {}: {}", e.object, e.message);
    if let Some(client) = st.clients.get_mut(&c) {
        client.post(&e);
    }
    disconnect(st, c);
}

pub fn kill(st: &mut State, c: ClientId) {
    let Some(client) = st.clients.get(&c) else { return };
    let exe = executable(&client.conn).unwrap_or_default();
    if exe == "xwayland-satellite" {
        return log::info!("not killing xwayland-satellite, it serves every X11 window");
    }
    let own = rustix::process::getpid();
    let pid =
        socket_peercred(&client.conn).ok().map(|cred| cred.pid).filter(|&pid| pid != own && client.sandbox.is_none());
    log::info!("force closing client {c} ({exe}, pid {pid:?})");
    if let Some(pid) = pid {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    disconnect(st, c);
}

pub fn disconnect(st: &mut State, c: ClientId) {
    let Some(mut client) = st.clients.remove(&c) else { return };
    st.events.remove(c, &client.conn);
    for object in client.take_all() {
        destroyed(st, c, object);
    }
    dnd::client_gone(st, c);
    log::debug!("client {c} disconnected");
}

pub fn flush_all(st: &mut State) {
    let mut dead = vec![];
    for (&c, client) in &mut st.clients {
        match client.flush() {
            Ok(None) => {}
            Ok(Some(writing)) => {
                let flags = if writing { EventFlags::IN | EventFlags::OUT } else { EventFlags::IN };
                let _ = st.events.wants(c, &client.conn, flags);
            }
            Err(_) => dead.push(c),
        }
    }
    for c in dead {
        disconnect(st, c);
    }
}
