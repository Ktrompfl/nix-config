#![deny(unsafe_code)]
#![allow(refining_impl_trait)]

pub mod backend;
mod base;
mod buffer;
mod client;
mod commit;
mod constraints;
mod control;
mod cursor;
mod dmabuf;
mod dnd;
mod output;
mod privileged {
    pub mod capture;
    pub mod foreign_toplevel;
    pub mod gamma;
    pub mod idle_notify;
    pub mod layer_shell;
    pub mod output_management;
    pub mod output_power;
    pub mod session_lock;
    pub mod workspaces;
}
mod profile;
mod render;
mod scale;
mod scene;
mod seat;
mod security;
mod selection;
mod shell;
mod shm;
mod surface;
mod sys;
mod touch;
mod upload;
mod xdg;
mod xwayland;

use ::backend::{Event, OutputId};
use backend::Backend;
use rustix::{
    event::{
        Timespec,
        epoll::{self, CreateFlags, EventData, EventFlags},
    },
    fs::{FlockOperation, flock},
    io::Errno,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    env,
    error::Error,
    fs::{self, File},
    io,
    mem::MaybeUninit,
    os::{fd::OwnedFd, unix::net::UnixListener},
    path::PathBuf,
    process::{Child, Command},
    rc::Rc,
    time::Instant,
};
use wire::Out;
use wm::{Policy, Rect, Request, WindowId};

pub use ::backend::KeymapNames;
pub use ::backend::OutputInfo;
pub use control::request;
pub use cursor::CursorConfig;
pub use kms::{AccelProfile, ClickMethod, DeviceKind, InputConfig, InputDevice, ScrollMethod};
pub use output::OutputConfig;
pub use seat::{Repeat, check_keymap};

pub type ClientId = u64;
pub type Key = (ClientId, u32);
pub type Caps = u32;

macro_rules! capabilities {
    ($($constant:ident $name:ident = $bit:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize)]
        #[serde(rename_all = "kebab-case")]
        pub enum Capability {
            $($name = 1 << $bit,)*
        }

        pub mod caps {
            use super::{Capability, Caps};
            pub const NONE: Caps = 0;
            $(pub const $constant: Caps = Capability::$name as Caps;)*
        }
    };
}

capabilities! {
    LAYER_SHELL LayerShell = 0,
    DATA_CONTROL DataControl = 1,
    SCREENCOPY Screencopy = 2,
    SESSION_LOCK SessionLock = 3,
    IDLE_NOTIFY IdleNotify = 4,
    FOREIGN_TOPLEVEL ForeignToplevel = 5,
    WORKSPACES Workspaces = 6,
    OUTPUT_MANAGEMENT OutputManagement = 8,
    GAMMA Gamma = 9,
    OUTPUT_POWER OutputPower = 10,
    SHORTCUTS_INHIBIT ShortcutsInhibit = 11,
    SECURITY_CONTEXT SecurityContext = 12,
}

const LISTENER: u64 = 0;
const BACKEND: u64 = 1;
const SIGNALS: u64 = 2;
const CHILD: u64 = 3;

pub struct State {
    epoll: OwnedFd,
    socket: Socket,
    control: Option<control::Control>,
    signals: Option<OwnedFd>,
    backend: Box<dyn Backend>,
    scanout_targets: HashMap<u64, gfx::TexId>,
    outputs: Vec<output::Output>,
    config: SharedConfig,
    policy: Box<dyn Policy>,
    clients: HashMap<ClientId, client::Client>,
    surfaces: HashMap<Key, surface::Surface>,
    windows: HashMap<WindowId, Key>,
    popups: Vec<Key>,
    layers: Vec<Key>,
    selections: [Option<Key>; 2],
    drag: Option<dnd::Drag>,
    fences: HashMap<u64, (Key, std::os::fd::OwnedFd)>,
    drm: Option<Rc<sys::Drm>>,
    profile: profile::Profile,
    management: privileged::output_management::Management,
    output_overrides: HashMap<[String; 4], OutputConfig>,
    capture_targets: HashMap<u64, gfx::TexId>,
    retired: Vec<surface::Retired>,
    cursor_cache: Option<(u64, Rc<gfx::Pixels>)>,
    lock: Option<privileged::session_lock::Lock>,
    last_input: Instant,
    tokens: HashMap<String, bool>,
    cursor: cursor::Cursor,
    cursor_theme: cursor::Theme,
    presented_feedback: Vec<(Key, OutputId, bool)>,
    xwayland: Option<xwayland::Xwayland>,
    uploader: upload::Uploader,
    renderer: gfx::Renderer,
    garbage: buffer::Garbage,
    format_table: dmabuf::FormatTable,
    seat: seat::Seat,
    touch: touch::Touches,
    lid_closed: bool,
    shell: shell::Shell,
    render_dirty: bool,
    presented: Vec<(Key, OutputId)>,
    hidden_tick: Option<Instant>,
    next_id: u64,
    next_global: u32,
    exports: HashMap<String, Key>,
    removed_globals: Vec<u32>,
    serial: u32,
    start: Instant,
    children: Vec<Child>,
    listeners: Vec<security::Listener>,
    quit: bool,
}

pub type SharedConfig = Rc<RefCell<Config>>;

pub struct Config {
    pub client_caps: Rc<dyn Fn(&str) -> Caps>,
    pub xwayland: bool,
    pub keymap: Option<KeymapNames>,
    pub repeat: seat::Repeat,
    pub cursor: CursorConfig,
    pub input: kms::Config,
    pub outputs: Rc<dyn Fn(&OutputInfo) -> OutputConfig>,
}

pub fn probe_kms(config: Config) -> Result<(), Box<dyn Error>> {
    let mut renderer = gfx::Renderer::new()?;
    let mut kms = kms::Kms::open(config.input.clone(), renderer.render_node(), renderer.target_formats(), false)?;
    let infos = kms.outputs();
    for info in &infos {
        let wanted = (config.outputs)(info);
        log::info!("{} ({}) {:?}, configured as {wanted:?}", info.name, info.model, info.mode);
        kms.configure(info.id, wanted.mode, wanted.has_vrr(), wanted.is_enabled())?;
        let chosen = kms.outputs().into_iter().find(|o| o.id == info.id).map(|o| o.mode);
        log::info!("{}: using {chosen:?}", info.name);
        let size = kms.size(info.id);
        let (slot, scanout) = kms.next_buffer(info.id).ok_or("no free scanout buffer")?;
        let target = renderer.import(&scanout.dmabuf, true)?;
        let ops = [gfx::Op::Fill(Rect::new(0, 0, size.0, size.1), 0xff336699)];
        let frame = gfx::Frame { size, transform: 0 };
        let fence = renderer.render(&ops, frame, gfx::Destination::Texture(target), None)?;
        log::info!("{}: cursor plane {:?}", info.name, kms.cursor_size(info.id));
        let pixels = [0xffffffff_u32; 32 * 32];
        let cursor = kms::CursorImage { key: 1, pixels: &pixels, size: (32, 32), position: (100, 100) };
        match kms.present(info.id, kms::Primary::Slot(slot, fence), Some(cursor), None, false) {
            Ok(()) => log::info!("{}: rendered and committed a {}x{} frame", info.name, size.0, size.1),
            Err(e) => log::info!("{}: rendered a {}x{} frame, commit refused: {e}", info.name, size.0, size.1),
        }
    }
    Ok(())
}

pub fn run(policy: Box<dyn Policy>, config: SharedConfig, autostart: &[String]) -> Result<(), Box<dyn Error>> {
    shm::install_sigbus_handler()?;
    client::raise_fd_limit();
    let renderer = gfx::Renderer::new()?;
    let input = config.borrow().input.clone();
    let backend = Box::new(kms::Kms::open(input, renderer.render_node(), renderer.target_formats(), true)?);
    let mut st = State::new(policy, config, backend, renderer, Socket::bind()?, Some(sys::termination()?))?;
    sys::realtime();
    if st.config.borrow().xwayland {
        xwayland::start(&mut st);
    }
    let session = st.backend.session();
    if session {
        st.export_session_environment();
        st.uphold_graphical_session();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            end_session();
        }));
    }
    sys::notify("READY=1");
    st.spawn(autostart);
    let result = serve(&mut st);
    if session {
        end_session();
    }
    result
}

pub fn embed(
    policy: Box<dyn Policy>,
    config: SharedConfig,
    backend: Box<dyn Backend>,
    listener: UnixListener,
) -> Result<(), Box<dyn Error>> {
    shm::install_sigbus_handler()?;
    let socket = Socket { listener, name: String::new(), path: None, _lock: None };
    socket.listener.set_nonblocking(true)?;
    let mut st = State::new(policy, config, backend, gfx::Renderer::new()?, socket, None)?;
    if st.config.borrow().xwayland {
        xwayland::start(&mut st);
    }
    serve(&mut st)
}

impl State {
    fn new(
        policy: Box<dyn Policy>,
        config: SharedConfig,
        backend: Box<dyn Backend>,
        renderer: gfx::Renderer,
        socket: Socket,
        signals: Option<OwnedFd>,
    ) -> Result<Self, Box<dyn Error>> {
        let epoll = epoll::create(CreateFlags::CLOEXEC)?;
        epoll::add(&epoll, &socket.listener, EventData::new_u64(LISTENER), EventFlags::IN)?;
        if let Some(signals) = &signals {
            epoll::add(&epoll, signals, EventData::new_u64(SIGNALS), EventFlags::IN)?;
        }
        for fd in backend.fds() {
            epoll::add(&epoll, fd, EventData::new_u64(BACKEND), EventFlags::IN)?;
        }
        log::info!("WAYLAND_DISPLAY={}", socket.name);
        let wayland = socket.listener.local_addr()?.as_pathname().map(PathBuf::from);
        let control = wayland.map(|path| control::Control::bind(&epoll, &path)).transpose();
        let control = control.inspect_err(|e| log::warn!("no control socket: {e}")).ok().flatten();
        let cursor_theme = cursor::Theme::new(config.borrow().cursor.clone());
        let mut st = State {
            epoll,
            socket,
            control,
            signals,
            backend,
            scanout_targets: HashMap::new(),
            outputs: vec![],
            config,
            policy,
            clients: HashMap::new(),
            surfaces: HashMap::new(),
            windows: HashMap::new(),
            popups: vec![],
            layers: vec![],
            selections: [None; 2],
            drag: None,
            fences: HashMap::new(),
            drm: None,
            profile: profile::Profile::from_env(),
            management: privileged::output_management::Management::default(),
            output_overrides: HashMap::new(),
            capture_targets: HashMap::new(),
            retired: vec![],
            cursor_cache: None,
            lock: None,
            last_input: Instant::now(),
            tokens: HashMap::new(),
            cursor: cursor::Cursor::Named("default"),
            cursor_theme,
            presented_feedback: vec![],
            xwayland: None,
            format_table: dmabuf::FormatTable::new(&renderer)?,
            renderer,
            garbage: Default::default(),
            uploader: upload::Uploader::new(),
            seat: seat::Seat::default(),
            touch: Default::default(),
            lid_closed: false,
            shell: shell::Shell::default(),
            render_dirty: true,
            presented: vec![],
            hidden_tick: None,
            next_id: control::LISTENER,
            next_global: 0,
            exports: HashMap::new(),
            removed_globals: vec![],
            serial: 0,
            start: Instant::now(),
            children: vec![],
            listeners: vec![],
            quit: false,
        };
        st.configure_seat()?;
        Ok(st)
    }
}

const SESSION_VARIABLES: [&str; 5] =
    ["WAYLAND_DISPLAY", "DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "_JAVA_AWT_WM_NONREPARENTING"];

fn end_session() {
    sys::notify("STOPPING=1");
    let status = Command::new("systemctl")
        .args(["--user", "unset-environment"])
        .args(SESSION_VARIABLES)
        .env_remove("NOTIFY_SOCKET")
        .status();
    if !status.as_ref().is_ok_and(|s| s.success()) {
        log::warn!("cannot unset the session environment: {status:?}");
    }
}

fn serve(st: &mut State) -> Result<(), Box<dyn Error>> {
    let mut events = vec![];
    let mut backend_readable = false;
    while !st.quit {
        let start = Instant::now();
        st.backend.dispatch(backend_readable, &mut events)?;
        events.drain(..).for_each(|event| st.backend_event(event));
        if st.quit {
            break;
        }
        st.profile.span("backend", 0, start);
        if st.renderer.lost() {
            render::recover(st)?;
        }
        let start = Instant::now();
        commit::check(st);
        shell::update(st);
        privileged::idle_notify::check(st);
        seat::check_repeat(st);
        if st.render_dirty || st.shell.resync {
            scale::sync(st);
        }
        st.profile.span("update", 0, start);
        render::render(st);
        let start = Instant::now();
        client::flush_all(st);
        st.profile.span("flush", 0, start);
        st.profile.tick(profile::Counts {
            clients: st.clients.len(),
            surfaces: st.surfaces.len(),
            textures: st.renderer.texture_count(),
            queued: commit::queued(st),
        });
        backend_readable = false;
        let events = st.wait()?;
        st.profile.wakeup();
        let start = Instant::now();
        for (source, flags) in events {
            match source {
                LISTENER => client::accept(st),
                CHILD => xwayland::reap(st),
                BACKEND => backend_readable = true,
                control::LISTENER => control::accept(st),
                SIGNALS => {
                    let (terminate, child) = st.signals.as_ref().map_or((false, false), sys::signals);
                    if child {
                        st.children.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
                    }
                    if terminate {
                        log::info!("terminating on signal");
                        st.quit = true;
                    }
                }
                f if commit::is_fence(st, f) => commit::signaled(st, f),
                f if privileged::capture::is_fence(st, f) => privileged::capture::readbacks(st),
                r if control::owns(st, r) => control::ready(st, r),
                l if security::owns(st, l) => security::ready(st, l, flags),
                c => client::ready(st, c, flags),
            }
        }
        st.profile.span("dispatch", 0, start);
    }
    Ok(())
}

impl State {
    fn wait(&self) -> io::Result<Vec<(u64, EventFlags)>> {
        let deadlines = [
            self.shell.deadline(),
            privileged::idle_notify::deadline(self),
            seat::repeat_deadline(self),
            commit::deadline(self),
            self.profile.deadline(),
            render::deadline(self),
        ];
        let deadline = deadlines.into_iter().flatten().min();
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

    fn backend_event(&mut self, event: Event) {
        log::trace!("backend: {event:?}");
        match event {
            Event::Output(event) => output::event(self, event),
            Event::Input(event) => seat::input(self, event),
            Event::Frame { output, flip } => render::frame_done(self, output, flip),
            Event::Vblank { output, vblank } => render::vblank(self, output, vblank),
            Event::Session(active) => seat::session(self, active),
            Event::GpuLost => self.renderer.lose(),
            Event::Close => self.quit = true,
        }
    }

    fn configure_seat(&mut self) -> io::Result<()> {
        let (keymap, repeat) = (self.config.borrow().keymap.clone(), self.config.borrow().repeat);
        seat::configure(self, keymap, repeat)
    }

    fn reload(&mut self) -> Result<(), String> {
        self.policy.reload()?;
        self.shell.dirty = true;
        let (input, xwayland) = (self.config.borrow().input.clone(), self.config.borrow().xwayland);
        self.backend.configure_inputs(input);
        output::reconfigure(self);
        self.cursor_theme.free(&mut self.renderer);
        self.cursor_theme = cursor::Theme::new(self.config.borrow().cursor.clone());
        match (xwayland, self.xwayland.is_some()) {
            (true, false) => {
                xwayland::start(self);
                if self.backend.session() {
                    self.export_session_environment();
                }
            }
            (false, true) => xwayland::stop(self),
            _ => {}
        }
        self.configure_seat().map_err(|e| format!("cannot apply the keymap: {e}"))?;
        log::info!("configuration reloaded");
        Ok(())
    }

    fn run(&mut self, requests: Vec<Request>) {
        if let Err(e) = self.perform(requests) {
            log::error!("{e}");
        }
    }

    fn perform(&mut self, requests: Vec<Request>) -> Result<String, String> {
        let mut reply = String::new();
        for request in requests {
            match request {
                Request::Spawn(command) => self.spawn(&command),
                Request::Close(w) => xdg::close(self, w),
                Request::Pick(picked) => control::finish(self, picked),
                Request::Identify(picked) => reply += &control::identify(self, picked).ok_or("nothing to identify")?,
                Request::Mirror { output, source } => output::mirror(self, &output, &source)?,
                Request::Outputs => reply += &output::list(self),
                Request::Inputs => {
                    let line = |(kind, name): (DeviceKind, String)| format!("{}\t{name}\n", kind.name());
                    reply.extend(self.backend.inputs().into_iter().map(line));
                }
                Request::Reload => self.reload()?,
                Request::Kill(w) => {
                    if let Some(&(c, _)) = self.windows.get(&w) {
                        client::kill(self, c);
                    }
                }
                Request::Quit => self.quit = true,
                Request::SwitchVt(vt) => self.backend.switch_vt(vt),
                Request::FreezeMirrors(freeze) => render::freeze_mirrors(self, freeze),
            }
        }
        Ok(reply)
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.env("WAYLAND_DISPLAY", &self.socket.name).env_remove("NOTIFY_SOCKET").env_remove("RUST_LOG");
        command.env("XDG_CURRENT_DESKTOP", "getaway").env("XDG_SESSION_TYPE", "wayland");
        command.env("_JAVA_AWT_WM_NONREPARENTING", "1");
        if let Some(x) = &self.xwayland {
            command.env("DISPLAY", &x.display);
        }
        let cursor = &self.config.borrow().cursor;
        command.envs(cursor.theme.iter().map(|theme| ("XCURSOR_THEME", theme)));
        command.envs(cursor.size.iter().map(|size| ("XCURSOR_SIZE", size.to_string())));
        command
    }

    fn spawn(&mut self, command: &[String]) {
        let Some((program, args)) = command.split_first() else { return };
        match self.command(program).args(args).spawn() {
            Ok(child) => self.children.push(child),
            Err(e) => log::warn!("cannot spawn {program}: {e}"),
        }
    }

    fn export_session_environment(&self) {
        let variables = SESSION_VARIABLES.into_iter().filter(|&v| v != "DISPLAY" || self.xwayland.is_some());
        let mut command = self.command("dbus-update-activation-environment");
        let status = command.arg("--systemd").args(variables).status();
        if !status.as_ref().is_ok_and(|s| s.success()) {
            log::warn!("cannot export the session environment: {status:?}");
        }
    }

    fn uphold_graphical_session(&mut self) {
        let mut command = self.command("systemd-run");
        command.args(["--user", "--scope", "--collect", "--quiet"]);
        command.arg(format!("--unit=getaway-session-{}", std::process::id()));
        command.args(["--property=Upholds=graphical-session.target", "--property=Before=graphical-session.target"]);
        command.args(["--property=Upholds=graphics-initialized.target"]);
        command.args(["--property=Wants=graphical-session-pre.target", "--", "sleep", "infinity"]);
        sys::die_with_parent(&mut command);
        match command.spawn() {
            Ok(child) => self.children.push(child),
            Err(e) => log::warn!("cannot start the graphical session scope: {e}"),
        }
    }

    fn send(&mut self, c: ClientId, f: impl FnOnce(&mut Out)) {
        if let Some(client) = self.clients.get_mut(&c) {
            f(&mut client.out);
        }
    }

    fn client(&mut self, c: ClientId) -> &mut client::Client {
        self.clients.get_mut(&c).expect("dispatching client exists")
    }

    fn next_serial(&mut self) -> u32 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }
}

impl wire::Server for State {
    type Data = client::Data;

    fn connection(&mut self, c: ClientId) -> &mut wire::Connection<client::Data> {
        self.client(c)
    }
}

macro_rules! ignore_requests {
    ($($interface:ident),* $(,)?) => {
        $(impl wire::$interface::Handler for State {})*
    };
}

ignore_requests! {
    wl_callback, wl_keyboard, wl_touch, wl_output, zxdg_output_v1, wp_presentation_feedback, wp_fractional_scale_v1,
    wp_linux_drm_syncobj_timeline_v1, wp_cursor_shape_manager_v1, zwp_idle_inhibitor_v1,
    zwp_relative_pointer_v1, zwp_linux_dmabuf_feedback_v1, zwp_pointer_gestures_v1,
    zwp_pointer_gesture_swipe_v1, zwp_pointer_gesture_pinch_v1, zwp_pointer_gesture_hold_v1,
    ext_image_capture_source_v1, ext_foreign_toplevel_handle_v1, ext_idle_notification_v1,
    ext_workspace_group_handle_v1, zwlr_output_head_v1, zwlr_output_mode_v1, zwp_keyboard_shortcuts_inhibitor_v1,
}

struct Socket {
    listener: UnixListener,
    name: String,
    path: Option<PathBuf>,
    _lock: Option<File>,
}

impl Socket {
    fn bind() -> io::Result<Self> {
        let dir = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or(io::Error::other("XDG_RUNTIME_DIR is not set"))?);
        for n in 1..32 {
            let name = format!("wayland-{n}");
            let path = dir.join(&name);
            let lock = File::options().create(true).truncate(false).write(true).open(path.with_extension("lock"))?;
            if flock(&lock, FlockOperation::NonBlockingLockExclusive).is_err() {
                continue;
            }
            let _ = fs::remove_file(&path);
            let listener = UnixListener::bind(&path)?;
            listener.set_nonblocking(true)?;
            return Ok(Self { listener, name, path: Some(path), _lock: Some(lock) });
        }
        Err(io::Error::other("no free wayland socket"))
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
            let _ = fs::remove_file(path.with_extension("lock"));
        }
    }
}

fn monotonic() -> (u64, u32) {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (now.tv_sec as u64, now.tv_nsec as u32)
}
