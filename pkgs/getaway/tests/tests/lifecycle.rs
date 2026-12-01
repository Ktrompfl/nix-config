use getaway_tests::*;
use std::{
    os::fd::AsFd,
    time::{Duration, Instant},
};

const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;
const LEFT: (f64, f64) = (200.0, 300.0);
const RIGHT: (f64, f64) = (600.0, 300.0);
const TEXT: &str = "text/plain";
const KEY_S: u32 = 31;
const FULLSCREEN: u32 = 2;
const SUSPENDED: u32 = 9;
const TOP: u32 = 1;
const ANCHOR_LEFT: u32 = 4;
const ANCHOR_RIGHT: u32 = 8;

#[derive(Clone, Copy, Debug)]
enum Death {
    Drop,
    TornHeader,
    TornBody,
    TornBodyWithFd,
}

const DEATHS: [Death; 4] = [Death::Drop, Death::TornHeader, Death::TornBody, Death::TornBodyWithFd];

fn kill(mut c: Client, how: Death) {
    let mut torn = c.registry.0.to_ne_bytes().to_vec();
    torn.extend((40u32 << 16).to_ne_bytes());
    torn.extend([7u8; 10]);
    match how {
        Death::Drop => {}
        Death::TornHeader => c.raw(&torn[..3], &[]),
        Death::TornBody => c.raw(&torn, &[]),
        Death::TornBodyWithFd => c.raw(&torn, &[memfd(4096, |_| 0)]),
    }
    drop(c);
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn rgb(comp: &Compositor, at: (i32, i32)) -> u32 {
    comp.pixel(1, at) & 0xffffff
}

fn latest_cfg(c: &Client, w: &Window) -> Option<(u32, (i32, i32), Vec<u32>)> {
    let i = c.events.iter().rposition(|e| e.is(w.xdg_surface, "configure"))?;
    let previous = c.events[..i].iter().rev().take_while(|e| !e.is(w.xdg_surface, "configure"));
    let toplevel = previous.into_iter().find(|e| e.is(w.toplevel, "configure"));
    let (size, states) = toplevel.map_or(((0, 0), vec![]), |e| ((e.int(0), e.int(1)), e.words(2)));
    Some((c.events[i].uint(0), size, states))
}

fn since<'a>(c: &'a Client, mark: usize, obj: Id, name: &str) -> Vec<&'a Event> {
    c.since(mark).iter().filter(|e| e.is(obj, name)).collect()
}

struct App {
    c: Client,
    g: Globals,
    seat: Seat,
    w: Window,
    color: u32,
    acked: u32,
    current: ((i32, i32), Vec<u32>),
    dm: Id,
    dev: Id,
}

impl App {
    fn new(comp: &Compositor, color: u32) -> App {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let seat = Seat::new(&mut c);
        let dm = c.bind_latest("wl_data_device_manager");
        let dev = c.send(dm, "get_data_device", args![seat.seat]);
        let w = Window::new(&mut c, &g, color);
        let acked = c.find(w.xdg_surface, "configure")[0].uint(0);
        let states = c.find(w.toplevel, "configure")[0].words(2);
        let current = (w.size, states);
        c.ok();
        App { c, g, seat, w, color, acked, current, dm, dev }
    }

    fn follow(&mut self) {
        let Some((serial, size, states)) = latest_cfg(&self.c, &self.w) else { return };
        if serial == self.acked {
            return;
        }
        self.acked = serial;
        self.current = (size, states);
        self.c.send(self.w.xdg_surface, "ack_configure", args![serial]);
        if size.0 > 0 && size.1 > 0 {
            self.w.size = size;
        }
        let buffer = self.g.shm.buffer(&mut self.c, self.w.size, self.color);
        self.c.send(self.w.surface, "attach", args![buffer, 0, 0]);
        self.c.send(self.w.surface, "damage_buffer", args![0, 0, self.w.size.0, self.w.size.1]);
        self.c.send(self.w.surface, "commit", args![]);
    }

    fn pump(&mut self) {
        self.c.ok();
        self.follow();
    }

    fn states(&self) -> Vec<u32> {
        self.current.1.clone()
    }

    fn size(&self) -> (i32, i32) {
        self.current.0
    }

    fn source(&mut self, mimes: &[&str]) -> Id {
        let s = self.c.send(self.dm, "create_data_source", args![]);
        for m in mimes {
            self.c.send(s, "offer", args![*m]);
        }
        s
    }

    fn press_serial(&self) -> u32 {
        let presses = self.c.find(self.seat.pointer, "button");
        presses.iter().rev().find(|e| e.uint(3) == 1).expect("a button press").uint(0)
    }

    fn key_serial(&self) -> u32 {
        self.c.last(self.seat.keyboard, "key").expect("a key event").uint(0)
    }

    fn focused(&self) -> bool {
        self.seat.keyboard_focus(&self.c) == Some(self.w.surface)
    }

    fn hovered(&self) -> bool {
        self.seat.pointer_focus(&self.c) == Some(self.w.surface)
    }
}

struct Probe {
    c: Client,
    surface: Id,
}

impl Probe {
    fn new(comp: &Compositor) -> Self {
        let mut c = comp.connect();
        let compositor = c.bind_latest("wl_compositor");
        let surface = c.send(compositor, "create_surface", args![]);
        Probe { c, surface }
    }

    fn present(&mut self) {
        let callback = self.c.send(self.surface, "frame", args![]);
        self.c.send(self.surface, "commit", args![]);
        self.c.wait(|e| e.is(callback, "done"));
    }

    fn settle(&mut self) {
        std::thread::sleep(Duration::from_millis(150));
        self.present();
    }
}

struct Locker {
    c: Client,
    g: Globals,
    lock: Id,
    dummy: Id,
    seat: Seat,
}

impl Locker {
    fn new(comp: &Compositor) -> Locker {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let seat = Seat::new(&mut c);
        let manager = c.bind_latest("ext_session_lock_manager_v1");
        let lock = c.send(manager, "lock", args![]);
        let dummy = g.surface(&mut c);
        Locker { c, g, lock, dummy, seat }
    }

    fn wait_locked(&mut self) {
        until("the session is locked", || {
            self.c.send(self.dummy, "frame", args![]);
            self.c.send(self.dummy, "commit", args![]);
            self.c.ok();
            self.c.count(self.lock, "locked") > 0
        });
    }

    fn map(&mut self, color: u32) -> Id {
        let output = self.c.bind("wl_output", 4);
        let surface = self.g.surface(&mut self.c);
        let lock_surface = self.c.send(self.lock, "get_lock_surface", args![surface, output]);
        let i = self.c.try_wait(|e| e.is(lock_surface, "configure")).expect("lock surface configure");
        let e = &self.c.events[i];
        let (serial, size) = (e.uint(0), (e.int(1), e.int(2)));
        self.c.send(lock_surface, "ack_configure", args![serial]);
        let buffer = self.g.shm.buffer(&mut self.c, size, color);
        self.c.send(surface, "attach", args![buffer, 0, 0]);
        self.c.send(surface, "damage_buffer", args![0, 0, size.0, size.1]);
        let frame = self.c.send(surface, "frame", args![]);
        self.c.send(surface, "commit", args![]);
        self.c.wait(|e| e.is(frame, "done"));
        surface
    }
}

fn grab_popup(app: &mut App) -> Id {
    let serial = app.press_serial();
    let c = &mut app.c;
    let surface = app.g.surface(c);
    let xdg_surface = c.send(app.g.wm_base, "get_xdg_surface", args![surface]);
    let positioner = c.send(app.g.wm_base, "create_positioner", args![]);
    c.send(positioner, "set_size", args![100, 50]);
    c.send(positioner, "set_anchor_rect", args![10, 10, 1, 1]);
    let popup = c.send(xdg_surface, "get_popup", args![app.w.xdg_surface, positioner]);
    c.send(popup, "grab", args![app.seat.seat, serial]);
    c.send(surface, "commit", args![]);
    let serial = c.wait(|e| e.is(xdg_surface, "configure")).uint(0);
    c.send(xdg_surface, "ack_configure", args![serial]);
    let buffer = app.g.shm.buffer(c, (100, 50), GREEN);
    c.send(surface, "attach", args![buffer, 0, 0]);
    let frame = c.send(surface, "frame", args![]);
    c.send(surface, "commit", args![]);
    c.wait(|e| e.is(frame, "done"));
    c.ok();
    surface
}

fn start_drag(comp: &Compositor, app: &mut App, from: (f64, f64)) -> Id {
    comp.inputs(vec![motion(1, from.0, from.1), button(BTN_LEFT, true)]);
    app.c.ok();
    let serial = app.press_serial();
    let source = app.source(&[TEXT]);
    app.c.send(source, "set_actions", args![1u32]);
    app.c.send(app.dev, "start_drag", args![source, app.w.surface, None::<Id>, serial]);
    app.c.ok();
    source
}

fn layer_bar(c: &mut Client, g: &Globals, zone: i32) -> (Id, Id) {
    let shell = c.bind_latest("zwlr_layer_shell_v1");
    let surface = g.surface(c);
    let layer = c.send(shell, "get_layer_surface", args![surface, None::<Id>, 2u32, "bar"]);
    c.send(layer, "set_size", args![0u32, zone as u32]);
    c.send(layer, "set_anchor", args![TOP | ANCHOR_LEFT | ANCHOR_RIGHT]);
    c.send(layer, "set_exclusive_zone", args![zone]);
    c.send(surface, "commit", args![]);
    let e = c.wait(|e| e.is(layer, "configure"));
    let (serial, size) = (e.uint(0), (e.int(1), e.int(2)));
    c.send(layer, "ack_configure", args![serial]);
    let buffer = g.shm.buffer(c, size, BLUE);
    c.send(surface, "attach", args![buffer, 0, 0]);
    let frame = c.send(surface, "frame", args![]);
    c.send(surface, "commit", args![]);
    c.wait(|e| e.is(frame, "done"));
    (surface, layer)
}

fn acquire_gamma(c: &mut Client, manager: Id, output: Id) -> Id {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let control = c.send(manager, "get_gamma_control", args![output]);
        let name = c.wait(|e| e.is(control, "gamma_size") || e.is(control, "failed")).name;
        if name == "gamma_size" {
            return control;
        }
        assert!(Instant::now() < deadline, "gamma control stayed taken after its owner went away");
        c.send(control, "destroy", args![]);
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Capture {
    manager: Id,
    sources: Id,
    shm: Shm,
}

impl Capture {
    fn new(c: &mut Client) -> Capture {
        Capture {
            manager: c.bind("ext_image_copy_capture_manager_v1", 1),
            sources: c.bind("ext_output_image_capture_source_manager_v1", 1),
            shm: Shm::new(c),
        }
    }

    fn session(&self, c: &mut Client) -> Id {
        let output = c.bind("wl_output", 4);
        let source = c.send(self.sources, "create_source", args![output]);
        let session = c.send(self.manager, "create_session", args![source, 0u32]);
        c.wait(|e| e.is(session, "done") || e.is(session, "stopped"));
        session
    }

    fn frame(&self, c: &mut Client, session: Id) -> Id {
        let buffer = self.shm.buffer(c, (800, 600), 0);
        let frame = c.send(session, "create_frame", args![]);
        c.send(frame, "attach_buffer", args![buffer]);
        c.send(frame, "damage_buffer", args![0, 0, 800, 600]);
        c.send(frame, "capture", args![]);
        frame
    }

    fn outcome(c: &mut Client, frame: Id) -> &'static str {
        let mut outcome = None;
        until("the capture frame completes", || {
            c.ok();
            outcome = c.events.iter().find(|e| e.is(frame, "ready") || e.is(frame, "failed")).map(|e| e.name);
            outcome.is_some()
        });
        outcome.unwrap()
    }
}

mod drm {
    use rustix::{
        fs::{Mode, OFlags, open},
        ioctl::{Updater, ioctl, opcode},
    };
    use std::os::fd::{FromRawFd, OwnedFd};

    #[repr(C)]
    #[derive(Default)]
    struct CreateDumb {
        height: u32,
        width: u32,
        bpp: u32,
        flags: u32,
        handle: u32,
        pitch: u32,
        size: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct PrimeHandle {
        handle: u32,
        flags: u32,
        fd: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SyncobjCreate {
        handle: u32,
        flags: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SyncobjHandle {
        handle: u32,
        flags: u32,
        fd: i32,
        pad: u32,
    }

    const CLOEXEC_RDWR: u32 = 0o2000000 | 2;

    fn node(prefix: &str) -> Option<OwnedFd> {
        let mut entries: Vec<_> = std::fs::read_dir("/dev/dri").ok()?.flatten().map(|e| e.path()).collect();
        entries.sort();
        let path =
            entries.into_iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(prefix)))?;
        open(&path, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty()).ok()
    }

    pub struct Dumb {
        pub fd: OwnedFd,
        pub stride: u32,
    }

    pub fn dumb((w, h): (u32, u32)) -> Option<Dumb> {
        let card = node("card")?;
        let mut create = CreateDumb { height: h, width: w, bpp: 32, ..Default::default() };
        unsafe {
            ioctl(&card, Updater::<{ opcode::read_write::<CreateDumb>(b'd', 0xB2) }, _>::new(&mut create)).ok()?;
        }
        let mut prime = PrimeHandle { handle: create.handle, flags: CLOEXEC_RDWR, fd: -1 };
        unsafe {
            ioctl(&card, Updater::<{ opcode::read_write::<PrimeHandle>(b'd', 0x2d) }, _>::new(&mut prime)).ok()?;
        }
        Some(Dumb { fd: unsafe { OwnedFd::from_raw_fd(prime.fd) }, stride: create.pitch })
    }

    pub fn syncobj() -> Option<(OwnedFd, OwnedFd)> {
        let dev = node("renderD")?;
        let mut create = SyncobjCreate::default();
        unsafe {
            ioctl(&dev, Updater::<{ opcode::read_write::<SyncobjCreate>(b'd', 0xBF) }, _>::new(&mut create)).ok()?;
        }
        let mut handle = SyncobjHandle { handle: create.handle, fd: -1, ..Default::default() };
        unsafe {
            ioctl(&dev, Updater::<{ opcode::read_write::<SyncobjHandle>(b'd', 0xC1) }, _>::new(&mut handle)).ok()?;
        }
        Some((dev, unsafe { OwnedFd::from_raw_fd(handle.fd) }))
    }
}

fn now_ns() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

fn timestamp(c: &mut Client, timer: Id, ns: u64) {
    let sec = ns / 1_000_000_000;
    c.send(timer, "set_timestamp", args![(sec >> 32) as u32, sec as u32, (ns % 1_000_000_000) as u32]);
}

// client death

#[test]
fn death_with_input_focus_and_held_input_hands_focus_to_the_remaining_window() {
    let comp = Compositor::new();
    let mut b = App::new(&comp, GREEN);
    for how in DEATHS {
        let mut a = App::new(&comp, RED);
        b.pump();
        comp.click(1, RIGHT);
        comp.tap_key(KEY_A);
        a.pump();
        assert!(a.focused() && a.hovered(), "{how:?}: the new window did not get focus");
        comp.inputs(vec![key(KEY_A, true), button(BTN_LEFT, true)]);
        a.c.ok();
        kill(a.c, how);
        until("the remaining window gets keyboard focus", || {
            b.pump();
            b.focused()
        });
        comp.inputs(vec![key(KEY_A, false), button(BTN_LEFT, false), motion(1, RIGHT.0 + 1.0, RIGHT.1)]);
        until("the remaining window gets pointer focus", || {
            b.pump();
            b.hovered() && b.size() == (800, 600)
        });
        let mark = b.c.mark();
        comp.tap_key(KEY_S);
        comp.click(1, RIGHT);
        b.pump();
        let keys = since(&b.c, mark, b.seat.keyboard, "key");
        assert_eq!(keys.iter().filter(|e| e.uint(2) == KEY_S).count(), 2, "{how:?}: keys after the death went astray");
        assert_eq!(
            since(&b.c, mark, b.seat.pointer, "button").len(),
            2,
            "{how:?}: buttons after the death went astray"
        );
        comp.alive_and_serving();
    }
}

#[test]
fn death_with_a_grabbing_popup_releases_the_grab() {
    let comp = Compositor::new();
    let mut b = App::new(&comp, GREEN);
    for how in DEATHS {
        let mut a = App::new(&comp, RED);
        b.pump();
        comp.click(1, RIGHT);
        a.pump();
        let popup = grab_popup(&mut a);
        assert_eq!(a.seat.keyboard_focus(&a.c), Some(popup), "{how:?}: the grabbing popup has no keyboard focus");
        kill(a.c, how);
        until("the remaining window gets keyboard focus", || {
            b.pump();
            b.focused()
        });
        let mark = b.c.mark();
        comp.click(1, LEFT);
        comp.tap_key(KEY_S);
        b.pump();
        assert_eq!(
            since(&b.c, mark, b.seat.pointer, "button").len(),
            2,
            "{how:?}: the dead popup still grabs the pointer"
        );
        assert_eq!(
            since(&b.c, mark, b.seat.keyboard, "key").len(),
            2,
            "{how:?}: the dead popup still grabs the keyboard"
        );
    }
    comp.alive_and_serving();
}

#[test]
fn death_of_the_selection_owner_clears_the_selection_and_another_client_can_take_over() {
    let comp = Compositor::new();
    let mut b = App::new(&comp, GREEN);
    for how in DEATHS {
        let mut a = App::new(&comp, RED);
        b.pump();
        comp.click(1, RIGHT);
        comp.tap_key(KEY_A);
        a.pump();
        let serial = a.key_serial();
        let source = a.source(&[TEXT]);
        a.c.send(a.dev, "set_selection", args![source, serial]);
        a.c.ok();
        comp.click(1, LEFT);
        comp.tap_key(KEY_A);
        b.pump();
        assert!(b.focused());
        let offered = b.c.last(b.dev, "selection").and_then(|e| e.obj(0));
        assert!(offered.is_some(), "{how:?}: the focused client does not see the selection");
        kill(a.c, how);
        until("the selection is cleared", || {
            b.pump();
            b.c.last(b.dev, "selection").map(|e| e.obj(0)) == Some(None)
        });
        comp.tap_key(KEY_A);
        b.pump();
        let serial = b.key_serial();
        let own = b.source(&[TEXT]);
        b.c.send(b.dev, "set_selection", args![own, serial]);
        until("the new selection is offered", || {
            b.pump();
            b.c.last(b.dev, "selection").and_then(|e| e.obj(0)).is_some()
        });
        assert_eq!(b.c.count(own, "cancelled"), 0);
        b.c.send(b.dev, "set_selection", args![None::<Id>, serial]);
        b.pump();
    }
    comp.alive_and_serving();
}

#[test]
fn death_of_the_drag_source_ends_the_drag_and_a_new_drag_works() {
    let comp = Compositor::new();
    let mut b = App::new(&comp, GREEN);
    for how in DEATHS {
        let mut a = App::new(&comp, RED);
        b.pump();
        let mark = b.c.mark();
        start_drag(&comp, &mut a, RIGHT);
        comp.input(motion(1, LEFT.0, LEFT.1));
        b.pump();
        assert_eq!(since(&b.c, mark, b.dev, "enter").len(), 1, "{how:?}: the drag never reached the target");
        let mark = b.c.mark();
        kill(a.c, how);
        until("the target sees the drag leave", || {
            b.pump();
            !since(&b.c, mark, b.dev, "leave").is_empty()
        });
        comp.input(button(BTN_LEFT, false));
        b.pump();
        assert!(since(&b.c, mark, b.dev, "drop").is_empty(), "{how:?}: a dead source's drag was dropped");
        until("the remaining window fills the output", || {
            b.pump();
            b.size() == (800, 600)
        });
        let mark = b.c.mark();
        let source = start_drag(&comp, &mut b, (100.0, 100.0));
        comp.input(motion(1, 150.0, 150.0));
        b.pump();
        assert!(!since(&b.c, mark, b.dev, "enter").is_empty(), "{how:?}: a new drag does not enter");
        comp.input(button(BTN_LEFT, false));
        until("the new drag ends", || {
            b.pump();
            b.c.count(source, "cancelled") + b.c.count(source, "dnd_drop_performed") > 0
        });
        for offer in since(&b.c, mark, b.dev, "enter").iter().filter_map(|e| e.obj(4)).collect::<Vec<_>>() {
            b.c.send(offer, "destroy", args![]);
        }
        b.c.send(source, "destroy", args![]);
        b.pump();
    }
    comp.alive_and_serving();
}

#[test]
fn death_of_the_drop_target_cancels_the_drop_and_the_drag_goes_on() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, RED);
    for how in DEATHS {
        let mut b = App::new(&comp, GREEN);
        a.pump();
        let source = start_drag(&comp, &mut a, LEFT);
        comp.input(motion(1, RIGHT.0, RIGHT.1));
        b.pump();
        let e = b.c.last(b.dev, "enter").expect("the drag entered the target");
        let (serial, offer) = (e.uint(0), e.obj(4).expect("an offer"));
        b.c.send(offer, "accept", args![serial, TEXT]);
        b.c.send(offer, "set_actions", args![1u32, 1u32]);
        b.c.ok();
        let mark = a.c.mark();
        kill(b.c, how);
        until("the source's window fills the output", || {
            a.pump();
            a.size() == (800, 600)
        });
        let mut x = RIGHT.0;
        until("the drag enters the source's own window", || {
            x += 1.0;
            comp.input(motion(1, x, RIGHT.1));
            a.pump();
            !since(&a.c, mark, a.dev, "enter").is_empty()
        });
        comp.input(button(BTN_LEFT, false));
        until("the drag ends", || {
            a.pump();
            a.c.count(source, "cancelled") + a.c.count(source, "dnd_drop_performed") > 0
        });
        assert_eq!(a.c.count(source, "dnd_drop_performed"), 0, "{how:?}: an unaccepted drop was performed");
        for offer in since(&a.c, mark, a.dev, "enter").iter().filter_map(|e| e.obj(4)).collect::<Vec<_>>() {
            a.c.send(offer, "destroy", args![]);
        }
        a.c.send(source, "destroy", args![]);
        let mark = a.c.mark();
        comp.click(1, (300.0, 300.0));
        a.pump();
        assert_eq!(since(&a.c, mark, a.seat.pointer, "button").len(), 2, "{how:?}: input is stuck after the drag");
    }
    comp.alive_and_serving();
}

#[test]
fn death_of_the_locker_keeps_the_session_locked_until_a_new_locker_unlocks() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, RED);
    comp.click(1, LEFT);
    a.pump();
    for how in DEATHS {
        let mut locker = Locker::new(&comp);
        locker.wait_locked();
        let lock_surface = locker.map(BLUE);
        comp.click(1, LEFT);
        locker.c.ok();
        assert_eq!(locker.seat.keyboard_focus(&locker.c), Some(lock_surface), "{how:?}");
        kill(locker.c, how);
        let mut probe = Probe::new(&comp);
        probe.settle();
        a.pump();
        assert!(!a.focused(), "{how:?}: a window got focus after the locker died");
        let mark = a.c.mark();
        comp.click(1, LEFT);
        comp.tap_key(KEY_S);
        a.pump();
        assert!(since(&a.c, mark, a.seat.keyboard, "key").is_empty(), "{how:?}: keys reached a window while locked");
        assert!(
            since(&a.c, mark, a.seat.pointer, "button").is_empty(),
            "{how:?}: buttons reached a window while locked"
        );
        assert_ne!(rgb(&comp, (10, 10)), RED & 0xffffff, "{how:?}: the window is visible while locked");
        let mut next = Locker::new(&comp);
        next.wait_locked();
        assert_eq!(next.c.count(next.lock, "finished"), 0, "{how:?}: the new locker was refused");
        next.c.send(next.lock, "unlock_and_destroy", args![]);
        next.c.ok();
        comp.click(1, LEFT);
        until("the window gets focus back after unlocking", || {
            a.pump();
            a.focused()
        });
    }
    comp.alive_and_serving();
}

#[test]
fn unresponsive_window_delays_other_windows_by_at_most_the_transaction_timeout() {
    let comp = Compositor::new();
    let _a = App::new(&comp, RED);
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    for i in 0..4 {
        let w = Window::unmapped(&mut c, &g);
        let (serial, size, _) = w.configure(&mut c);
        c.send(w.xdg_surface, "ack_configure", args![serial]);
        let buffer = g.shm.buffer(&mut c, size, BLUE);
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        let frame = c.send(w.surface, "frame", args![]);
        let start = Instant::now();
        c.send(w.surface, "commit", args![]);
        c.wait(|e| e.is(frame, "done"));
        let took = start.elapsed();
        assert!(
            took >= Duration::from_millis(50),
            "window {i}: the transaction did not wait for the others ({took:?})"
        );
        assert!(took < Duration::from_millis(1000), "window {i}: an unresponsive client stalled it for {took:?}");
    }
    comp.alive_and_serving();
}

#[test]
fn death_with_pending_configures_releases_the_resize_transaction_at_once() {
    fn attempt(how: Death) -> Duration {
        let comp = Compositor::new();
        let a = App::new(&comp, RED);
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let w = Window::unmapped(&mut c, &g);
        let (serial, size, _) = w.configure(&mut c);
        let start = Instant::now();
        c.send(w.xdg_surface, "ack_configure", args![serial]);
        let buffer = g.shm.buffer(&mut c, size, BLUE);
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        let frame = c.send(w.surface, "frame", args![]);
        c.send(w.surface, "commit", args![]);
        c.ok();
        kill(a.c, how);
        let grown = c.wait(|e| e.is(w.toplevel, "configure")).int(0);
        assert_eq!(grown, 800, "{how:?}: the remaining window was not given the whole output");
        let serial = c.wait(|e| e.is(w.xdg_surface, "configure")).uint(0);
        c.send(w.xdg_surface, "ack_configure", args![serial]);
        let buffer = g.shm.buffer(&mut c, (800, 600), BLUE);
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        c.send(w.surface, "commit", args![]);
        c.wait(|e| e.is(frame, "done"));
        let took = start.elapsed();
        comp.alive_and_serving();
        took
    }
    for how in DEATHS {
        let tries: Vec<Duration> = (0..3).map(|_| attempt(how)).collect();
        let best = *tries.iter().min().unwrap();
        assert!(best < Duration::from_millis(80), "{how:?}: the dead window held the transaction: {tries:?}");
    }
}

#[test]
fn death_with_queued_timed_and_fenced_commits_leaves_commit_queues_working() {
    let comp = Compositor::new();
    for how in DEATHS {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let w = Window::new(&mut c, &g, RED);
        let child = g.surface(&mut c);
        let sub = c.send(g.subcompositor, "get_subsurface", args![child, w.surface]);
        c.send(sub, "set_desync", args![]);
        let manager = c.bind_latest("wp_commit_timing_manager_v1");
        let timer = c.send(manager, "get_timer", args![child]);
        for i in 0..40 {
            let buffer = g.shm.buffer(&mut c, (10, 10), GREEN);
            c.send(child, "attach", args![buffer, 0, 0]);
            c.send(child, "frame", args![]);
            timestamp(&mut c, timer, now_ns() + 30_000_000 * (i + 1));
            c.send(child, "commit", args![]);
        }
        let fenced = g.surface(&mut c);
        let sub = c.send(g.subcompositor, "get_subsurface", args![fenced, w.surface]);
        c.send(sub, "set_desync", args![]);
        let syncobj = c.bind_latest("wp_linux_drm_syncobj_manager_v1");
        let sync = c.send(syncobj, "get_surface", args![fenced]);
        let (_dev, timeline_fd) = drm::syncobj().expect("cannot create a DRM syncobj");
        let timeline = c.send(syncobj, "import_timeline", args![timeline_fd]);
        let dumb = drm::dumb((16, 16)).expect("cannot allocate a dumb buffer");
        let dmabuf = c.bind("zwp_linux_dmabuf_v1", 4);
        let params = c.send(dmabuf, "create_params", args![]);
        c.send(params, "add", args![dumb.fd.as_fd(), 0u32, 0u32, dumb.stride, 0u32, 0u32]);
        let buffer = c.send(params, "create_immed", args![16, 16, 0x34325258u32, 0u32]);
        for i in 0..3u32 {
            c.send(fenced, "attach", args![buffer, 0, 0]);
            c.send(sync, "set_acquire_point", args![timeline, 0u32, 2 * i + 1]);
            c.send(sync, "set_release_point", args![timeline, 0u32, 2 * i + 2]);
            c.send(fenced, "frame", args![]);
            c.send(fenced, "commit", args![]);
        }
        c.ok();
        assert!(c.error.is_none(), "{how:?}: {:?}", c.error);
        kill(c, how);
        let mut other = comp.connect();
        let og = Globals::new(&mut other);
        let ow = Window::new(&mut other, &og, BLUE);
        let otimer = {
            let manager = other.bind_latest("wp_commit_timing_manager_v1");
            other.send(manager, "get_timer", args![ow.surface])
        };
        let buffer = og.shm.buffer(&mut other, ow.size, GREEN);
        other.send(ow.surface, "attach", args![buffer, 0, 0]);
        timestamp(&mut other, otimer, now_ns() + 50_000_000);
        let frame = other.send(ow.surface, "frame", args![]);
        let start = Instant::now();
        other.send(ow.surface, "commit", args![]);
        other.wait(|e| e.is(frame, "done"));
        assert!(start.elapsed() >= Duration::from_millis(30), "{how:?}: the timed commit latched early");
        drop(other);
        comp.alive_and_serving();
    }
}

#[test]
fn death_with_gamma_control_frees_it_for_the_next_client() {
    let comp = Compositor::new();
    for how in DEATHS {
        let mut c = comp.connect();
        let manager = c.bind("zwlr_gamma_control_manager_v1", 1);
        let output = c.bind("wl_output", 4);
        let control = acquire_gamma(&mut c, manager, output);
        let size = c.last(control, "gamma_size").unwrap().uint(0) as usize;
        c.send(control, "set_gamma", args![memfd(size * 6, |i| (i as u32).wrapping_mul(0x01010101))]);
        c.ok();
        assert!(c.error.is_none(), "{how:?}: {:?}", c.error);
        let mut rival = comp.connect();
        let rm = rival.bind("zwlr_gamma_control_manager_v1", 1);
        let ro = rival.bind("wl_output", 4);
        let taken = rival.send(rm, "get_gamma_control", args![ro]);
        assert_eq!(rival.wait(|e| e.is(taken, "gamma_size") || e.is(taken, "failed")).name, "failed");
        kill(c, how);
        let control = acquire_gamma(&mut rival, rm, ro);
        rival.send(control, "destroy", args![]);
        rival.ok();
    }
    comp.alive_and_serving();
}

#[test]
fn death_with_pending_capture_frames_leaves_capture_working() {
    let comp = Compositor::new();
    let mut w = comp.connect();
    let wg = Globals::new(&mut w);
    let window = Window::new(&mut w, &wg, RED);
    for how in DEATHS {
        let mut c = comp.connect();
        let cap = Capture::new(&mut c);
        let session = cap.session(&mut c);
        let first = cap.frame(&mut c, session);
        assert_eq!(Capture::outcome(&mut c, first), "ready", "{how:?}");
        c.send(first, "destroy", args![]);
        let _pending = cap.frame(&mut c, session);
        let second = cap.session(&mut c);
        let _also = cap.frame(&mut c, second);
        c.ok();
        kill(c, how);
        let mut d = comp.connect();
        let cap = Capture::new(&mut d);
        let session = cap.session(&mut d);
        let frame = cap.frame(&mut d, session);
        assert_eq!(Capture::outcome(&mut d, frame), "ready", "{how:?}: capture is stuck after a capturing client died");
        let next = {
            d.send(frame, "destroy", args![]);
            cap.frame(&mut d, session)
        };
        let buffer = wg.shm.buffer(&mut w, window.size, GREEN);
        w.send(window.surface, "attach", args![buffer, 0, 0]);
        w.send(window.surface, "damage_buffer", args![0, 0, 10, 10]);
        w.send(window.surface, "commit", args![]);
        w.ok();
        assert_eq!(Capture::outcome(&mut d, next), "ready", "{how:?}: new damage was not delivered");
    }
    comp.alive_and_serving();
}

#[test]
fn death_with_an_exclusive_zone_releases_the_zone() {
    let comp = Compositor::new();
    let mut b = App::new(&comp, GREEN);
    for how in DEATHS {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        layer_bar(&mut c, &g, 30);
        until("the window shrinks for the bar", || {
            b.pump();
            b.size() == (800, 570)
        });
        kill(c, how);
        until("the window gets the zone back", || {
            b.pump();
            b.size() == (800, 600)
        });
    }
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, (10, 10)), GREEN & 0xffffff);
    comp.alive_and_serving();
}

#[test]
fn death_with_an_active_pointer_constraint_frees_the_pointer() {
    let comp = Compositor::new();
    let mut b = App::new(&comp, GREEN);
    let constraints = b.c.bind("zwp_pointer_constraints_v1", 1);
    for how in DEATHS {
        let mut a = App::new(&comp, RED);
        b.pump();
        comp.click(1, RIGHT);
        a.pump();
        let ac = a.c.bind("zwp_pointer_constraints_v1", 1);
        let lock = a.c.send(ac, "lock_pointer", args![a.w.surface, a.seat.pointer, None::<Id>, 2u32]);
        a.pump();
        assert_eq!(a.c.count(lock, "locked"), 1, "{how:?}: the lock was not activated");
        kill(a.c, how);
        until("the remaining window fills the output", || {
            b.pump();
            b.size() == (800, 600)
        });
        let mark = b.c.mark();
        comp.input(motion(1, 300.0, 300.0));
        comp.input(motion(1, 310.0, 320.0));
        b.pump();
        assert!(
            !since(&b.c, mark, b.seat.pointer, "motion").is_empty() || b.hovered(),
            "{how:?}: the pointer stays locked"
        );
        until("the remaining window is hovered", || {
            comp.input(motion(1, 320.0, 330.0));
            b.pump();
            b.hovered()
        });
        let own = b.c.send(constraints, "lock_pointer", args![b.w.surface, b.seat.pointer, None::<Id>, 2u32]);
        b.pump();
        assert_eq!(b.c.count(own, "locked"), 1, "{how:?}: another client cannot lock the pointer");
        b.c.send(own, "destroy", args![]);
        b.pump();
    }
    comp.alive_and_serving();
}

#[test]
fn death_while_fullscreen_reveals_and_resumes_the_other_windows() {
    let comp = Compositor::new();
    let mut b = App::new(&comp, GREEN);
    let mut probe = Probe::new(&comp);
    for how in DEATHS {
        let mut a = App::new(&comp, RED);
        a.c.send(a.w.toplevel, "set_fullscreen", args![None::<Id>]);
        until("the window is fullscreen", || {
            a.pump();
            b.pump();
            a.states().contains(&FULLSCREEN) && a.size() == (800, 600)
        });
        probe.settle();
        assert_eq!(rgb(&comp, (100, 100)), RED & 0xffffff, "{how:?}");
        kill(a.c, how);
        until("the covered window is resumed at full size", || {
            b.pump();
            !b.states().contains(&SUSPENDED) && b.size() == (800, 600)
        });
        probe.settle();
        assert_eq!(rgb(&comp, (100, 100)), GREEN & 0xffffff, "{how:?}: the dead fullscreen window is still shown");
        assert_eq!(rgb(&comp, (700, 500)), GREEN & 0xffffff, "{how:?}");
    }
    comp.alive_and_serving();
}

#[test]
fn death_while_holding_every_resource_at_once_leaves_no_stale_state() {
    let comp = Compositor::new();
    let mut b = App::new(&comp, GREEN);
    for how in DEATHS {
        let mut a = App::new(&comp, RED);
        b.pump();
        comp.click(1, RIGHT);
        comp.tap_key(KEY_A);
        a.pump();
        let serial = a.key_serial();
        let source = a.source(&[TEXT]);
        a.c.send(a.dev, "set_selection", args![source, serial]);
        let gm = a.c.bind("zwlr_gamma_control_manager_v1", 1);
        let output = a.c.bind("wl_output", 4);
        acquire_gamma(&mut a.c, gm, output);
        let ac = a.c.bind("zwp_pointer_constraints_v1", 1);
        a.c.send(ac, "confine_pointer", args![a.w.surface, a.seat.pointer, None::<Id>, 2u32]);
        let notifier = a.c.bind("ext_idle_notifier_v1", 1);
        a.c.send(notifier, "get_idle_notification", args![1u32, a.seat.seat]);
        let inhibit = a.c.bind("zwp_idle_inhibit_manager_v1", 1);
        a.c.send(inhibit, "create_inhibitor", args![a.w.surface]);
        let cap = Capture::new(&mut a.c);
        let session = cap.session(&mut a.c);
        let first = cap.frame(&mut a.c, session);
        Capture::outcome(&mut a.c, first);
        a.c.send(first, "destroy", args![]);
        cap.frame(&mut a.c, session);
        let (_, _) = layer_bar(&mut a.c, &a.g, 20);
        comp.click(1, RIGHT);
        a.pump();
        grab_popup(&mut a);
        a.c.send(a.w.toplevel, "set_fullscreen", args![None::<Id>]);
        a.c.ok();
        assert!(a.c.error.is_none(), "{how:?}: {:?}", a.c.error);
        kill(a.c, how);
        until("the remaining window takes over the whole output", || {
            b.pump();
            b.focused() && b.size() == (800, 600) && !b.states().contains(&SUSPENDED)
        });
        let mark = b.c.mark();
        comp.input(motion(1, 50.0, 50.0));
        comp.click(1, (60.0, 60.0));
        comp.tap_key(KEY_S);
        b.pump();
        assert_eq!(since(&b.c, mark, b.seat.pointer, "button").len(), 2, "{how:?}");
        assert_eq!(since(&b.c, mark, b.seat.keyboard, "key").len(), 2, "{how:?}");
        assert_eq!(b.c.last(b.dev, "selection").map(|e| e.obj(0)), Some(None), "{how:?}: stale selection");
        let gm = b.c.bind("zwlr_gamma_control_manager_v1", 1);
        let output = b.c.bind("wl_output", 4);
        let control = acquire_gamma(&mut b.c, gm, output);
        b.c.send(control, "destroy", args![]);
        b.pump();
    }
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, (10, 10)), GREEN & 0xffffff);
    comp.alive_and_serving();
}

// session (VT) switches

#[test]
fn vt_switch_drops_input_focus_and_restores_it_without_stuck_keys() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, RED);
    comp.click(1, LEFT);
    comp.tap_key(KEY_A);
    a.pump();
    assert!(a.focused() && a.hovered());
    for round in 0..3 {
        comp.inputs(vec![key(KEY_A, true), button(BTN_LEFT, true)]);
        a.pump();
        let mark = a.c.mark();
        comp.session(false);
        a.pump();
        assert!(!a.focused() && !a.hovered(), "round {round}: focus survived switching away");
        comp.inputs(vec![key(KEY_A, false), button(BTN_LEFT, false), key(KEY_S, true), key(KEY_S, false)]);
        comp.input(motion(1, 210.0, 310.0));
        a.pump();
        let leaked = a.c.since(mark).iter().filter(|e| matches!(e.name, "key" | "button" | "motion")).count();
        assert_eq!(leaked, 0, "round {round}: input reached a client while switched away: {:?}", a.c.since(mark));
        comp.session(true);
        until("focus comes back after switching back", || {
            comp.input(motion(1, 220.0, 320.0));
            a.pump();
            a.focused() && a.hovered()
        });
        let enter = a.c.last(a.seat.keyboard, "enter").unwrap();
        assert!(enter.array(2).is_empty(), "round {round}: keys released while away are still held: {:?}", enter);
        let mark = a.c.mark();
        comp.tap_key(KEY_S);
        comp.click(1, (230.0, 330.0));
        a.pump();
        assert_eq!(since(&a.c, mark, a.seat.keyboard, "key").len(), 2, "round {round}");
        assert_eq!(since(&a.c, mark, a.seat.pointer, "button").len(), 2, "round {round}");
    }
    comp.alive_and_serving();
}

#[test]
fn vt_switch_mid_drag_cancels_the_drag() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, RED);
    let mut b = App::new(&comp, GREEN);
    a.pump();
    for round in 0..3 {
        let source = start_drag(&comp, &mut a, LEFT);
        comp.input(motion(1, RIGHT.0, RIGHT.1));
        b.pump();
        let mark = b.c.mark();
        comp.session(false);
        until("the drag is cancelled", || {
            a.pump();
            a.c.count(source, "cancelled") > 0
        });
        b.pump();
        assert!(since(&b.c, mark, b.dev, "drop").is_empty(), "round {round}");
        comp.session(true);
        b.pump();
        let mark = b.c.mark();
        comp.input(button(BTN_LEFT, false));
        a.c.send(source, "destroy", args![]);
        comp.click(1, RIGHT);
        b.pump();
        a.pump();
        let buttons: Vec<u32> = since(&b.c, mark, b.seat.pointer, "button").iter().map(|e| e.uint(3)).collect();
        assert!(buttons.ends_with(&[1, 0]), "round {round}: input stuck after the switch: {buttons:?}");
    }
    comp.alive_and_serving();
}

#[test]
fn vt_switch_while_locked_stays_locked() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, RED);
    let mut locker = Locker::new(&comp);
    locker.wait_locked();
    let lock_surface = locker.map(BLUE);
    for round in 0..3 {
        comp.session(false);
        locker.c.ok();
        comp.session(true);
        comp.click(1, LEFT);
        until("the lock surface gets focus back", || {
            locker.c.ok();
            locker.seat.keyboard_focus(&locker.c) == Some(lock_surface)
        });
        let mark = a.c.mark();
        comp.tap_key(KEY_S);
        a.pump();
        assert!(!a.focused(), "round {round}: a window got focus while locked");
        assert!(since(&a.c, mark, a.seat.keyboard, "key").is_empty(), "round {round}");
        let mut probe = Probe::new(&comp);
        probe.settle();
        assert_eq!(rgb(&comp, (10, 10)), BLUE & 0xffffff, "round {round}: the lock surface is not shown");
    }
    locker.c.send(locker.lock, "unlock_and_destroy", args![]);
    locker.c.ok();
    comp.click(1, LEFT);
    until("the window gets focus after unlocking", || {
        a.pump();
        a.focused()
    });
    comp.alive_and_serving();
}

#[test]
fn vt_switches_in_every_state_keep_the_server_consistent() {
    let comp = Compositor::new();
    let mut b = App::new(&comp, GREEN);
    let mut a = App::new(&comp, RED);
    b.pump();
    comp.click(1, RIGHT);
    comp.tap_key(KEY_A);
    a.pump();
    let serial = a.key_serial();
    let source = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![source, serial]);
    let gm = a.c.bind("zwlr_gamma_control_manager_v1", 1);
    let output = a.c.bind("wl_output", 4);
    acquire_gamma(&mut a.c, gm, output);
    let ac = a.c.bind("zwp_pointer_constraints_v1", 1);
    a.c.send(ac, "lock_pointer", args![a.w.surface, a.seat.pointer, None::<Id>, 2u32]);
    let cap = Capture::new(&mut a.c);
    let session = cap.session(&mut a.c);
    let first = cap.frame(&mut a.c, session);
    Capture::outcome(&mut a.c, first);
    a.c.send(first, "destroy", args![]);
    let pending = cap.frame(&mut a.c, session);
    layer_bar(&mut a.c, &a.g, 20);
    comp.click(1, RIGHT);
    a.pump();
    grab_popup(&mut a);
    a.c.send(a.w.toplevel, "set_fullscreen", args![None::<Id>]);
    a.c.ok();
    for _ in 0..3 {
        comp.session(false);
        comp.tap_key(KEY_S);
        comp.click(1, LEFT);
        comp.session(true);
        a.c.ok();
        b.c.ok();
    }
    assert!(a.c.error.is_none() && b.c.error.is_none(), "{:?} {:?}", a.c.error, b.c.error);
    until("the fullscreen window is configured", || {
        a.pump();
        a.states().contains(&FULLSCREEN)
    });
    let buffer = a.g.shm.buffer(&mut a.c, a.w.size, BLUE);
    a.c.send(a.w.surface, "attach", args![buffer, 0, 0]);
    a.c.send(a.w.surface, "damage_buffer", args![0, 0, 10, 10]);
    a.c.send(a.w.surface, "commit", args![]);
    assert_eq!(Capture::outcome(&mut a.c, pending), "ready", "a capture pending across switches never completed");
    kill(a.c, Death::TornBody);
    until("the remaining window takes over", || {
        b.pump();
        b.focused() && b.size() == (800, 600)
    });
    comp.alive_and_serving();
}

#[test]
fn button_released_after_a_vt_switch_is_not_sent_to_a_client_that_never_saw_the_press() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, RED);
    let mut b = App::new(&comp, GREEN);
    a.pump();
    comp.inputs(vec![motion(1, LEFT.0, LEFT.1), button(BTN_LEFT, true), key(KEY_S, true)]);
    a.pump();
    comp.session(false);
    comp.session(true);
    comp.input(motion(1, RIGHT.0, RIGHT.1));
    until("the other window is hovered", || {
        b.pump();
        b.hovered()
    });
    let mark = b.c.mark();
    comp.inputs(vec![button(BTN_LEFT, false), key(KEY_S, false)]);
    b.pump();
    let buttons: Vec<u32> = since(&b.c, mark, b.seat.pointer, "button").iter().map(|e| e.uint(3)).collect();
    assert!(buttons.is_empty(), "a release without a press reached a client: {buttons:?}");
    assert!(since(&b.c, mark, b.seat.keyboard, "key").is_empty(), "a key release without a press reached a client");
    comp.alive_and_serving();
}
