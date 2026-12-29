#![deny(unsafe_code)]
#![allow(refining_impl_trait)]

mod actions;
pub mod cli;
mod client;
pub mod config;
mod control;
mod events;
mod gpu;
mod input;
pub mod logging;
mod output;
mod protocols;
mod session;
mod shell;
mod surface;
mod sys;

use config::Config;
use events::Events;
use input::{Seat, constraints, cursor, keyboard, pointer};
use kms::{Backend, Event};
use output::{profile, render, scale, scene};
use protocols::{
    base, capture, dnd, foreign_toplevel, gamma, idle_notify, layer_shell, output_management, output_power, security,
    selection, session_lock, workspaces, xdg,
};
use session::Socket;
use std::{
    collections::HashMap,
    error::Error,
    os::{fd::OwnedFd, unix::net::UnixListener},
    path::PathBuf,
    process::Child,
    time::Instant,
};
use surface::{buffer, commit, configure, dmabuf, shm, upload};
use wire::Out;
use wm::{Rect, TileWm};

pub use base::{Capability, Caps};
pub use control::request;
pub use input::{cursor::CursorConfig, keyboard::Repeat, keymap::check_keymap};
pub use output::OutputConfig;

pub type ClientId = u64;
pub type Key = (ClientId, u32);

#[derive(Default)]
struct Changed {
    layout: bool,
    clients: bool,
    scene: bool,
    cursor: bool,
}

pub struct State {
    events: Events,
    backend: Box<dyn Backend>,
    backend_readable: bool,
    socket: Socket,
    control: Option<control::Control>,
    listeners: Vec<security::Listener>,
    signals: Option<OwnedFd>,
    children: Vec<Child>,
    config: Config,
    config_path: Option<PathBuf>,
    clients: HashMap<ClientId, client::Client>,
    transfer: selection::Transfer,
    surfaces: HashMap<Key, surface::Surface>,
    fences: HashMap<u64, Key>,
    seat: Seat,
    wm: TileWm,
    shell: shell::Shell,
    outputs: Vec<output::Output>,
    display: output::Display,
    frames: render::Frames,
    gpu: gpu::Gpu,
    profile: profile::Profile,
    changed: Changed,
    next_id: u64,
    serial: u32,
    start: Instant,
    quit: bool,
}

pub fn probe_kms(config: &Config) -> Result<(), Box<dyn Error>> {
    let mut renderer = gfx::Renderer::new()?;
    let mut kms = kms::Kms::open(config.input_rules(), renderer.render_node(), renderer.target_formats(), false)?;
    let infos = kms.outputs();
    for info in &infos {
        let wanted = config.output(info);
        log::info!("{} ({}) {:?}, configured as {wanted:?}", info.name, info.model, info.mode);
        kms.configure(info.id, wanted.mode, wanted.has_vrr(), wanted.is_enabled())?;
        let chosen = kms.outputs().into_iter().find(|o| o.id == info.id).map(|o| o.mode);
        log::info!("{}: using {chosen:?}", info.name);
        let size = kms.size(info.id);
        let (slot, scanout) = kms.next_buffer(info.id).ok_or("no free scanout buffer")?;
        let target = renderer.import(&scanout.dmabuf, true)?;
        let ops = [gfx::Op::fill(Rect::new(0, 0, size.0, size.1), 0xff336699)];
        let frame = gfx::Frame { size, transform: 0 };
        let fence = renderer.render(ops.into_iter(), frame, gfx::Destination::Texture(target), None)?;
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

pub fn run(config: Config, path: Option<PathBuf>, autostart: &[String]) -> Result<(), Box<dyn Error>> {
    client::raise_fd_limit();
    let renderer = gfx::Renderer::new()?;
    let backend =
        Box::new(kms::Kms::open(config.input_rules(), renderer.render_node(), renderer.target_formats(), true)?);
    let mut st = State::new(config, path, backend, renderer, Socket::bind()?, Some(sys::termination()?))?;
    st.apply_diagnostics();
    sys::realtime();
    let session = st.backend.session();
    let variables = if session { st.export_session_environment() } else { Vec::new() };
    if session {
        st.uphold_graphical_session();
        let (variables, previous) = (variables.clone(), std::panic::take_hook());
        std::panic::set_hook(Box::new(move |info| {
            previous(info);
            session::end(&variables);
        }));
    }
    sys::notify("READY=1");
    st.spawn(autostart);
    let result = serve(&mut st);
    if session {
        session::end(&variables);
    }
    result
}

pub fn embed(
    config: Config,
    path: Option<PathBuf>,
    backend: Box<dyn Backend>,
    listener: UnixListener,
) -> Result<(), Box<dyn Error>> {
    let socket = Socket { listener, name: String::new(), path: None, _lock: None };
    socket.listener.set_nonblocking(true)?;
    let mut st = State::new(config, path, backend, gfx::Renderer::new()?, socket, None)?;
    serve(&mut st)
}

impl State {
    fn new(
        config: Config,
        config_path: Option<PathBuf>,
        backend: Box<dyn Backend>,
        renderer: gfx::Renderer,
        socket: Socket,
        signals: Option<OwnedFd>,
    ) -> Result<Self, Box<dyn Error>> {
        let mut events = Events::new()?;
        events.add(&socket.listener, |st, _, _| client::accept(st))?;
        if let Some(signals) = &signals {
            events.add(signals, |st, _, _| st.signaled())?;
        }
        for fd in backend.fds() {
            events.add(&fd, |st, _, _| st.backend_readable = true)?;
        }
        log::info!("WAYLAND_DISPLAY={}", socket.name);
        let wayland = socket.listener.local_addr()?.as_pathname().map(PathBuf::from);
        let control = wayland.map(|path| control::Control::bind(&mut events, &path)).transpose();
        let control = control.inspect_err(|e| log::warn!("no control socket: {e}")).ok().flatten();
        Ok(State {
            seat: Seat::new(&config)?,
            wm: TileWm::new(config.theme.clone(), config.window_management_key.mods),
            gpu: gpu::Gpu::new(renderer)?,
            changed: Changed { scene: true, ..Default::default() },
            profile: profile::Profile::from_env(),
            start: Instant::now(),
            events,
            backend,
            backend_readable: false,
            socket,
            control,
            listeners: vec![],
            signals,
            children: vec![],
            config,
            config_path,
            clients: HashMap::new(),
            transfer: Default::default(),
            surfaces: HashMap::new(),
            fences: HashMap::new(),
            shell: Default::default(),
            outputs: vec![],
            display: Default::default(),
            frames: Default::default(),
            next_id: 0,
            serial: 0,
            quit: false,
        })
    }
}

fn settle(st: &mut State) {
    commit::check(st);
    shell::update(st);
    idle_notify::check(st);
    keyboard::check_repeat(st);
    if st.changed.scene || st.changed.clients {
        scale::sync(st);
    }
    render::render(st);
    client::flush_all(st);
}

fn serve(st: &mut State) -> Result<(), Box<dyn Error>> {
    let mut events = vec![];
    while !st.quit {
        st.backend.dispatch(std::mem::take(&mut st.backend_readable), &mut events);
        events.drain(..).for_each(|event| st.backend_event(event));
        if st.quit {
            break;
        }
        if st.gpu.renderer.lost() {
            gpu::recover(st)?;
        }
        settle(st);
        st.profile.tick(profile::Counts {
            clients: st.clients.len(),
            surfaces: st.surfaces.len(),
            textures: st.gpu.renderer.texture_count(),
            queued: commit::queued(st),
        });
        let events = st.events.wait(st.deadline())?;
        st.profile.wakeup();
        for (token, flags) in events {
            if let Some(handler) = st.events.fired(token) {
                handler(st, token, flags);
            }
        }
    }
    Ok(())
}

impl State {
    fn deadline(&self) -> Option<Instant> {
        let deadlines = [
            self.shell.deadline(),
            idle_notify::deadline(self),
            self.seat.keyboard.deadline(),
            commit::deadline(self),
            self.profile.deadline(),
            render::deadline(self),
        ];
        deadlines.into_iter().flatten().min()
    }

    fn signaled(&mut self) {
        let (terminate, child) = self.signals.as_ref().map_or((false, false), sys::signals);
        if child {
            self.children.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        }
        if terminate {
            log::info!("terminating on signal");
            self.quit = true;
        }
    }

    fn backend_event(&mut self, event: Event) {
        log::trace!("backend: {event:?}");
        match event {
            Event::Output(event) => output::event(self, event),
            Event::Input(event) => input::event(self, event),
            Event::Frame { output, flip } => render::frame_done(self, output, flip),
            Event::Vblank { output, vblank } => render::vblank(self, output, vblank),
            Event::Session(active) => input::session(self, active),
            Event::GpuLost => self.gpu.renderer.lose(),
            Event::Close => self.quit = true,
        }
    }

    fn reload(&mut self) -> Result<(), String> {
        let config = Config::load(self.config_path.as_deref())?;
        keyboard::configure(self, config.keymap.clone(), config.repeat).map_err(|e| format!("keymap: {e}"))?;
        self.config = config;
        self.wm.configure(self.config.theme.clone(), self.config.window_management_key.mods);
        self.changed.layout = true;
        self.backend.configure_inputs(self.config.input_rules());
        output::reconfigure(self);
        self.seat.theme.free(&mut self.gpu.renderer);
        self.seat.theme = cursor::Theme::new(self.config.cursor.clone());
        self.apply_diagnostics();
        log::info!("configuration reloaded");
        Ok(())
    }

    // RUST_LOG and GETAWAY_STATS win over the configuration
    fn apply_diagnostics(&mut self) {
        if std::env::var_os("RUST_LOG").is_none() {
            logging::set_filter(self.config.log.clone());
        }
        if std::env::var_os("GETAWAY_STATS").is_none() {
            self.profile.set_interval(self.config.stats);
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
    fn connection(&mut self, c: ClientId) -> &mut wire::Connection {
        self.client(c)
    }
}

impl wire::wp_cursor_shape_manager_v1::Handler for State {}
impl wire::zwp_pointer_gestures_v1::Handler for State {}
impl wire::ext_workspace_group_handle_v1::Handler for State {}

fn monotonic() -> (u64, u32) {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (now.tv_sec as u64, now.tv_nsec as u32)
}
