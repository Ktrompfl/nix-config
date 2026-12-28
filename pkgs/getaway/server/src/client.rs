use crate::{
    Caps, ClientId, Key, State,
    buffer::Buffer,
    caps, constraints, dmabuf, dnd,
    privileged::{
        capture, foreign_toplevel, gamma, idle_notify, output_management, output_power, session_lock, workspaces,
    },
    scale, seat, security, selection,
    shm::Pool,
    surface,
    sys::Timeline,
    xdg, xwayland,
};
use backend::OutputId;
use rustix::{
    event::epoll::{self, EventData, EventFlags},
    net::sockopt::socket_peercred,
};
use std::{
    cell::Cell,
    fs, mem,
    ops::{Deref, DerefMut},
    os::{fd::AsFd, unix::net::UnixStream},
    rc::Rc,
};
use wire::*;

pub struct Client {
    pub conn: Connection<Data>,
    pub caps: Caps,
    pub pools: Rc<Cell<usize>>,
    pub sandbox: Option<Rc<security::Sandbox>>,
    pub exe: String,
}

pub trait Slot: Sized + 'static {
    const CAPS: Caps = caps::NONE;

    fn of(data: &Data) -> Option<&Self>;

    fn of_mut(data: &mut Data) -> Option<&mut Self>;

    fn take(data: &mut Data) -> Option<Self>;
}

macro_rules! data {
    ($($variant:ident($ty:ty) $(: $caps:ident)?,)*) => {
        #[derive(Default)]
        pub enum Data {
            #[default]
            None,
            $($variant($ty),)*
        }

        $(
            impl Slot for $ty {
                $(const CAPS: Caps = caps::$caps;)?

                fn of(data: &Data) -> Option<&Self> {
                    if let Data::$variant(x) = data { Some(x) } else { None }
                }

                fn of_mut(data: &mut Data) -> Option<&mut Self> {
                    if let Data::$variant(x) = data { Some(x) } else { None }
                }

                fn take(data: &mut Data) -> Option<Self> {
                    match mem::take(data) {
                        Data::$variant(x) => Some(x),
                        other => {
                            *data = other;
                            None
                        }
                    }
                }
            }

            impl From<$ty> for Data {
                fn from(x: $ty) -> Self {
                    Data::$variant(x)
                }
            }
        )*
    };
}

data! {
    Region(geom::Region),
    Positioner(xdg::Positioner),
    XdgSurface(xdg::XdgSurface),
    Icon(xdg::Icon),
    Pool(Rc<Pool>),
    Buffer(Rc<Buffer>),
    Params(dmabuf::Params),
    SurfaceFeedback(dmabuf::SurfaceFeedback),
    Timeline(Rc<Timeline>),
    Output(scale::WlOutput),
    XdgOutput(scale::XdgOutput),
    Token(xdg::Token),
    Exported(xdg::Exported),
    Imported(xdg::Imported),
    ShortcutsInhibitor(seat::ShortcutsInhibitor),
    Source(selection::Source),
    Offer(selection::Offer),
    ToplevelDrag(dnd::ToplevelDrag),
    SecurityContext(security::Context),
    Gamma(gamma::Control): GAMMA,
    Power(output_power::Control): OUTPUT_POWER,
    Notification(idle_notify::Notification): IDLE_NOTIFY,
    CaptureSource(capture::Source): SCREENCOPY,
    Session(capture::Session): SCREENCOPY,
    Frame(capture::Frame): SCREENCOPY,
    CursorSession(capture::CursorSession): SCREENCOPY,
    Toplevels(foreign_toplevel::List): FOREIGN_TOPLEVEL,
    Handle(foreign_toplevel::Handle): FOREIGN_TOPLEVEL,
    Head(output_management::Head): OUTPUT_MANAGEMENT,
    Config(output_management::Configuration): OUTPUT_MANAGEMENT,
    ConfigHead(output_management::ConfigHead): OUTPUT_MANAGEMENT,
    Workspaces(workspaces::Manager): WORKSPACES,
    WorkspaceGroup(workspaces::Group): WORKSPACES,
    Workspace(workspaces::Workspace): WORKSPACES,
}

impl Client {
    pub fn state<T: Slot>(&self, id: u32) -> Option<&T> {
        T::of(&self.get(id)?.state)
    }

    pub fn states<T: Slot>(&self) -> impl Iterator<Item = (Obj, &T)> {
        self.objects().filter_map(|o| Some((o.obj, T::of(&o.state)?)))
    }

    pub fn each_state<T: Slot>(&mut self, mut f: impl FnMut(&mut Out, Obj, &mut T)) {
        self.each_mut(|out, o| {
            if let Some(x) = T::of_mut(&mut o.state) {
                f(out, o.obj, x);
            }
        });
    }

    pub fn forget<T: Slot>(&mut self, gone: impl Fn(&T) -> bool, mut f: impl FnMut(&mut Out, Obj)) {
        self.each_mut(|out, o| {
            if T::of(&o.state).is_some_and(&gone) {
                o.state = Data::None;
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
    pub(crate) fn clients_with<T: Slot>(&mut self) -> impl Iterator<Item = &mut Client> {
        self.clients.values_mut().filter(|c| c.caps & T::CAPS == T::CAPS)
    }

    pub(crate) fn get<T: Slot>(&self, key: Key) -> Option<&T> {
        self.clients.get(&key.0)?.state(key.1)
    }

    pub(crate) fn get_mut<T: Slot>(&mut self, key: Key) -> Option<&mut T> {
        T::of_mut(&mut self.clients.get_mut(&key.0)?.get_mut(key.1)?.state)
    }

    pub(crate) fn take<T: Slot>(&mut self, key: Key) -> Option<T> {
        T::take(&mut self.clients.get_mut(&key.0)?.get_mut(key.1)?.state)
    }

    pub(crate) fn set(&mut self, key: Key, data: impl Into<Data>) {
        if let Some(o) = self.clients.get_mut(&key.0).and_then(|c| c.get_mut(key.1)) {
            o.state = data.into();
        }
    }

    pub(crate) fn states<T: Slot>(&self) -> impl Iterator<Item = (ClientId, Obj, &T)> {
        let clients = self.clients.iter().filter(|c| c.1.caps & T::CAPS == T::CAPS);
        clients.flat_map(|(&c, client)| client.states().map(move |(obj, x)| (c, obj, x)))
    }

    pub(crate) fn each<T: Slot>(&mut self, mut f: impl FnMut(&mut Out, Obj, &mut T)) {
        self.clients_with::<T>().for_each(|client| client.each_state(&mut f));
    }

    pub(crate) fn forget<T: Slot>(&mut self, gone: impl Fn(&T) -> bool, mut f: impl FnMut(&mut Out, Obj)) {
        self.clients_with::<T>().for_each(|client| client.forget(&gone, &mut f));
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
    type Target = Connection<Data>;

    fn deref(&self) -> &Connection<Data> {
        &self.conn
    }
}

impl DerefMut for Client {
    fn deref_mut(&mut self) -> &mut Connection<Data> {
        &mut self.conn
    }
}

pub fn accept(st: &mut State) {
    while let Ok((stream, _)) = st.socket.listener.accept() {
        let name = executable(&stream).unwrap_or_default();
        let granted = st.config.borrow().client_caps.clone();
        let caps = granted(&name) | caps::SECURITY_CONTEXT;
        add(st, stream, caps, None);
    }
}

pub fn add(st: &mut State, stream: UnixStream, caps: Caps, sandbox: Option<Rc<security::Sandbox>>) {
    let c = st.next_id();
    if stream.set_nonblocking(true).is_err()
        || epoll::add(&st.epoll, &stream, EventData::new_u64(c), EventFlags::IN).is_err()
    {
        return;
    }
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

pub fn ready(st: &mut State, c: ClientId, flags: EventFlags) {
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

fn destroyed(st: &mut State, c: ClientId, o: Object<Data>) {
    let (key, surface) = ((c, o.obj.id), (c, o.data));
    match (o.interface, o.state) {
        (Interface::WlSurface, _) => surface::destroy(st, key),
        (Interface::WlOutput, _) => st.shell.resync = true,
        (Interface::ZwpLockedPointerV1 | Interface::ZwpConfinedPointerV1, _) => constraints::gone(st, surface, o.obj),
        (Interface::ZwpIdleInhibitorV1 | Interface::WpFractionalScaleV1 | Interface::WpLinuxDrmSyncobjSurfaceV1, _) => {
            surface::extension_gone(st, surface, o.interface)
        }
        (Interface::ExtSessionLockV1, _) => session_lock::lock_gone(st, c, o.obj),
        (Interface::XdgDialogV1, _) => xdg::modal(st, surface, false),
        (_, Data::Source(_)) => selection::source_gone(st, key),
        (_, Data::Offer(offer)) => dnd::offer_gone(st, o.obj, offer),
        (_, Data::Gamma(control)) => gamma::set(st, control.output, None),
        (_, Data::Session(session)) => capture::session_gone(st, c, session),
        (_, Data::Frame(frame)) => capture::frame_gone(st, key, frame),
        (_, Data::Config(_)) => output_management::config_gone(st, key),
        (_, Data::Exported(e)) => xdg::revoke(st, &e.handle),
        (_, Data::Imported(i)) => xdg::unparent(st, i),
        (_, Data::ShortcutsInhibitor(_)) => seat::update_inhibitors(st),
        _ => {}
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
    if exe == xwayland::SATELLITE {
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
    let _ = epoll::delete(&st.epoll, &client.conn);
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
                let _ = epoll::modify(&st.epoll, &client.conn, EventData::new_u64(c), flags);
            }
            Err(_) => dead.push(c),
        }
    }
    for c in dead {
        disconnect(st, c);
    }
}
