use crate::client::Client;
use backend::{Event, Flip, InputEvent, Leds, Mode, OutputEvent, OutputId, OutputInfo};
use rustix::event::{EventfdFlags, eventfd};
use server::backend::{Backend, Compose, Frame, Result, Shown, Target};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::net::UnixListener,
    },
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use wm::{Bindings, Policy, Shell, Theme};
use wm_tiles::TileWm;

#[derive(Default)]
struct Control {
    infos: HashMap<OutputId, OutputInfo>,
    cursor_plane: bool,
    cursors: HashMap<OutputId, Option<(Vec<u32>, (i32, i32), (i32, i32))>>,
    events: VecDeque<Event>,
    queued: u64,
    dispatched: u64,
    manual_vblank: bool,
    pending: HashSet<OutputId>,
    flipped: HashSet<OutputId>,
    sizes: HashMap<OutputId, (i32, i32)>,
    frames: HashMap<OutputId, (usize, Vec<u32>)>,
    composited: HashMap<OutputId, Vec<u32>>,
    presented: u64,
    sequence: u64,
    leds: Leds,
}

struct Shared {
    control: Mutex<Control>,
    progress: Condvar,
    wake: OwnedFd,
}

impl Shared {
    fn wake(&self) {
        let _ = rustix::io::write(&self.wake, &1u64.to_ne_bytes());
    }
}

struct Headless(Arc<Shared>);

impl Backend for Headless {
    fn fds(&self) -> Vec<BorrowedFd<'_>> {
        vec![self.0.wake.as_fd()]
    }

    fn dispatch(&mut self, _: bool, events: &mut Vec<Event>) -> Result<()> {
        let _ = rustix::io::read(&self.0.wake, &mut [0; 8]);
        let mut c = self.0.control.lock().unwrap_or_else(|e| e.into_inner());
        let flipped: Vec<OutputId> = c.flipped.drain().collect();
        for output in flipped {
            c.pending.remove(&output);
            c.sequence += 1;
            let flip = Flip { time: monotonic(), sequence: c.sequence };
            events.push(Event::Frame { output, flip: Some(flip) });
        }
        events.extend(c.events.drain(..));
        c.dispatched = c.queued;
        self.0.progress.notify_all();
        Ok(())
    }

    fn ready(&self, output: OutputId) -> bool {
        !self.0.control.lock().unwrap_or_else(|e| e.into_inner()).pending.contains(&output)
    }

    fn show(&mut self, output: OutputId, frame: Frame, compose: Compose) -> Result<Shown> {
        let size = self
            .0
            .control
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sizes
            .get(&output)
            .copied()
            .ok_or("unknown output")?;
        let mut pixels = vec![0u32; (size.0 * size.1) as usize];
        compose(Target::Memory(&mut pixels))?;
        let mut c = self.0.control.lock().unwrap_or_else(|e| e.into_inner());
        c.composited.insert(output, pixels.clone());
        let cursor = frame.cursor.map(|k| (k.pixels.to_vec(), k.size, k.position));
        if let Some((data, (w, h), (x, y))) = &cursor {
            for (i, &p) in data.iter().enumerate().filter(|(_, p)| **p >> 24 != 0) {
                let (px, py) = (x + i as i32 % w, y + i as i32 / w);
                if (0..size.0).contains(&px) && (0..size.1).contains(&py) && (i as i32) < w * h {
                    pixels[(py * size.0 + px) as usize] = p;
                }
            }
        }
        c.cursors.insert(output, cursor);
        c.frames.insert(output, (size.0 as usize, pixels));
        c.pending.insert(output);
        c.presented += 1;
        if !c.manual_vblank {
            c.flipped.insert(output);
            self.0.wake();
        }
        self.0.progress.notify_all();
        Ok(Shown::Composited)
    }

    fn set_leds(&mut self, leds: Leds) {
        self.0.control.lock().unwrap_or_else(|e| e.into_inner()).leds = leds;
    }

    fn scanout_formats(&self, _: OutputId) -> Option<(u64, Vec<(u32, u64)>)> {
        Some((SCANOUT_DEVICE, SCANOUT_FORMATS.to_vec()))
    }

    fn configure(&mut self, output: OutputId, mode: Option<Mode>, _: bool, _: bool) -> Result<()> {
        let mut c = self.0.control.lock().unwrap_or_else(|e| e.into_inner());
        let Some(info) = c.infos.get_mut(&output) else { return Ok(()) };
        let chosen = mode.map_or(info.preferred.unwrap_or(info.mode), |m| {
            *info
                .modes
                .iter()
                .find(|x| (x.width, x.height) == (m.width, m.height) && x.refresh.abs_diff(m.refresh) < 500)
                .unwrap_or(&m)
        });
        if chosen != info.mode {
            info.mode = chosen;
            let changed = info.clone();
            c.sizes.insert(output, (chosen.width, chosen.height));
            c.events.push_back(Event::Output(OutputEvent::Changed(changed)));
            self.0.wake();
        }
        Ok(())
    }

    fn cursor_size(&self, _: OutputId) -> Option<(i32, i32)> {
        self.0.control.lock().unwrap_or_else(|e| e.into_inner()).cursor_plane.then_some((64, 64))
    }

    fn computes_modifiers(&self) -> bool {
        true
    }

    fn gamma_size(&self, _: OutputId) -> Option<u32> {
        Some(256)
    }
}

fn monotonic() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

pub struct Options {
    pub outputs: Vec<(i32, i32)>,
    pub caps: fn(&str) -> server::Caps,
    pub manual_vblank: bool,
    pub cursor_plane: bool,
    pub bindings: fn(&mut Bindings<TileWm>),
    pub config: fn(&OutputInfo, &[OutputInfo]) -> server::OutputConfig,
    pub theme: fn() -> Theme,
    pub xwayland: bool,
    pub policy: Option<fn() -> Box<dyn Policy>>,
    pub repeat: server::Repeat,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            outputs: vec![(800, 600)],
            caps: |_| u32::MAX,
            manual_vblank: false,
            cursor_plane: false,
            bindings: |_| {},
            config: |_, _| server::OutputConfig { enabled: true, ..Default::default() },
            theme,
            xwayland: false,
            policy: None,
            repeat: server::Repeat::default(),
        }
    }
}

pub fn user_config() -> Options {
    let policy = || {
        let mut b = Bindings::default();
        getaway::config::bindings(&mut b);
        Box::new(Shell::new(getaway::config::wm(theme()), b)) as Box<dyn Policy>
    };
    Options { policy: Some(policy), ..Default::default() }
}

pub struct Compositor {
    shared: Arc<Shared>,
    pub socket: PathBuf,
    dir: PathBuf,
    thread: Option<JoinHandle<std::result::Result<(), String>>>,
}

pub fn output_info(id: OutputId, (width, height): (i32, i32)) -> OutputInfo {
    let mode = Mode { width, height, refresh: 60_000 };
    OutputInfo {
        id,
        name: format!("HEADLESS-{id}"),
        make: "getaway".into(),
        model: "headless".into(),
        serial: id.to_string(),
        modes: vec![mode],
        preferred: Some(mode),
        mode,
        scale: 1.0,
        physical: (0, 0),
    }
}

/// The device and formats the headless outputs claim to scan out: XRGB8888 and ARGB8888, linear.
pub const SCANOUT_DEVICE: u64 = 0xd1;
pub const SCANOUT_FORMATS: [(u32, u64); 2] = [(0x3432_5258, 0), (0x3432_5241, 0)];

pub fn theme() -> Theme {
    Theme { background: 0xff000000, border_focused: 0xff8888ff, selection: 0xffff8800, border_width: 0 }
}

impl Compositor {
    pub fn new() -> Self {
        Self::with(Options::default())
    }

    pub fn with(options: Options) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let _ = env_logger();
        let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let dir = base.join(format!("getaway-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("wayland");
        let listener = UnixListener::bind(&socket).unwrap();
        let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).unwrap();
        let control =
            Control { manual_vblank: options.manual_vblank, cursor_plane: options.cursor_plane, ..Default::default() };
        let shared = Arc::new(Shared { control: Mutex::new(control), progress: Condvar::new(), wake });
        let backend = Headless(shared.clone());
        let (caps, bindings, outputs, theme, xwayland, policy) =
            (options.caps, options.bindings, options.config, options.theme, options.xwayland, options.policy);
        let repeat = options.repeat;
        let thread = std::thread::Builder::new()
            .name("compositor".into())
            .spawn(move || {
                let config = server::Config {
                    client_caps: caps,
                    xwayland,
                    keymap: Some(server::KeymapNames { layout: "us", variant: "", options: &[] }),
                    repeat,
                    input: |_| server::InputConfig::default(),
                    outputs,
                };
                let policy = policy.map_or_else(
                    || {
                        let mut b = Bindings::default();
                        bindings(&mut b);
                        Box::new(Shell::new(TileWm::new(theme(), vec![], wm::LOGO), b)) as Box<dyn Policy>
                    },
                    |f| f(),
                );
                server::embed(policy, config, Box::new(backend), listener).map_err(|e| e.to_string())
            })
            .unwrap();
        let mut compositor = Compositor { shared, socket, dir, thread: Some(thread) };
        for (i, size) in options.outputs.into_iter().enumerate() {
            compositor.add_output(i as OutputId + 1, size);
        }
        compositor
    }

    pub fn add_output(&mut self, id: OutputId, size: (i32, i32)) {
        self.add_output_info(output_info(id, size));
    }

    pub fn add_output_info(&mut self, info: OutputInfo) {
        let mut c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        c.sizes.insert(info.id, (info.mode.width, info.mode.height));
        c.infos.insert(info.id, info.clone());
        drop(c);
        self.inject(Event::Output(OutputEvent::Added(info)));
    }

    pub fn change_output(&self, info: OutputInfo) {
        let mut c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        c.sizes.insert(info.id, (info.mode.width, info.mode.height));
        c.infos.insert(info.id, info.clone());
        drop(c);
        self.inject(Event::Output(OutputEvent::Changed(info)));
    }

    pub fn session(&self, active: bool) {
        self.inject(Event::Session(active));
    }

    pub fn plane_cursor(&self, output: OutputId) -> Option<((i32, i32), (i32, i32))> {
        let c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        c.cursors.get(&output)?.as_ref().map(|k| (k.1, k.2))
    }

    pub fn leds(&self) -> Leds {
        self.shared.control.lock().unwrap_or_else(|e| e.into_inner()).leds
    }

    pub fn frame(&self, output: OutputId) -> Option<((i32, i32), Vec<u32>)> {
        let c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        c.frames.get(&output).map(|(w, p)| ((*w as i32, (p.len() / (*w).max(1)) as i32), p.clone()))
    }

    pub fn frame_size(&self, output: OutputId) -> Option<(i32, i32)> {
        let c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        c.frames.get(&output).map(|(w, p)| (*w as i32, (p.len() / (*w).max(1)) as i32))
    }

    pub fn remove_output(&mut self, id: OutputId) {
        self.inject(Event::Output(OutputEvent::Removed(id)));
        let mut c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        (c.sizes.remove(&id), c.infos.remove(&id));
    }

    pub fn connect(&self) -> Client {
        Client::connect(&self.socket)
    }

    pub fn inject(&self, event: Event) {
        self.inject_all(vec![event]);
    }

    pub fn inject_all(&self, events: Vec<Event>) {
        let mut c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        c.events.extend(events);
        c.queued += 1;
        let ticket = c.queued;
        self.shared.wake();
        let deadline = Instant::now() + crate::client::TIMEOUT;
        while c.dispatched < ticket {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero() && self.running(), "the compositor did not take the injected events");
            c = self.shared.progress.wait_timeout(c, left.min(Duration::from_millis(50))).unwrap().0;
        }
    }

    pub fn input(&self, event: InputEvent) {
        self.inject(Event::Input(event));
    }

    pub fn inputs(&self, events: Vec<InputEvent>) {
        self.inject_all(events.into_iter().map(Event::Input).collect());
    }

    pub fn vblank(&self, output: OutputId) {
        let mut c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        if c.pending.contains(&output) {
            c.flipped.insert(output);
        }
        drop(c);
        self.inject_all(vec![]);
    }

    pub fn wait_pending(&self, output: OutputId) {
        let mut c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + crate::client::TIMEOUT;
        while !c.pending.contains(&output) || c.flipped.contains(&output) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero() && self.running(), "output {output} has no frame waiting for vblank");
            c = self.shared.progress.wait_timeout(c, left.min(Duration::from_millis(50))).unwrap().0;
        }
    }

    pub fn presented(&self) -> u64 {
        self.shared.control.lock().unwrap_or_else(|e| e.into_inner()).presented
    }

    pub fn wait_presented(&self, after: u64) {
        let mut c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + crate::client::TIMEOUT;
        while c.presented <= after {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero() && self.running(), "no frame was presented");
            c = self.shared.progress.wait_timeout(c, left.min(Duration::from_millis(50))).unwrap().0;
        }
    }

    pub fn pixel(&self, output: OutputId, (x, y): (i32, i32)) -> u32 {
        let c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        let (width, pixels) = c.frames.get(&output).expect("output has presented a frame");
        pixels[y as usize * width + x as usize]
    }

    pub fn composited_pixel(&self, output: OutputId, (x, y): (i32, i32)) -> u32 {
        let c = self.shared.control.lock().unwrap_or_else(|e| e.into_inner());
        let width = c.frames.get(&output).expect("output has presented a frame").0;
        c.composited[&output][y as usize * width + x as usize]
    }

    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    pub fn assert_running(&self) {
        assert!(self.running(), "the compositor exited");
    }

    pub fn stop(&mut self) -> std::result::Result<(), String> {
        let Some(thread) = self.thread.take() else { return Ok(()) };
        self.shared.control.lock().unwrap_or_else(|e| e.into_inner()).events.push_back(Event::Close);
        self.shared.wake();
        match thread.join() {
            Ok(result) => result,
            Err(panic) => Err(panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "compositor panicked".into())),
        }
    }
}

impl Default for Compositor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        let result = self.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
        if !std::thread::panicking() {
            result.expect("the compositor failed");
        }
    }
}

fn env_logger() -> std::result::Result<(), log::SetLoggerError> {
    struct Stderr;
    impl log::Log for Stderr {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::max_level()
        }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata()) {
                eprintln!("{:5} {}: {}", r.level(), r.target(), r.args());
            }
        }
        fn flush(&self) {}
    }
    static LOGGER: Stderr = Stderr;
    let level = match std::env::var("GETAWAY_TEST_LOG").as_deref() {
        Ok("trace") => log::LevelFilter::Trace,
        Ok("debug") => log::LevelFilter::Debug,
        Ok("info") => log::LevelFilter::Info,
        _ => log::LevelFilter::Warn,
    };
    log::set_logger(&LOGGER).map(|()| log::set_max_level(level))
}
