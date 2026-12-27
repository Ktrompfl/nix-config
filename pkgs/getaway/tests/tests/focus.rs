use getaway_tests::*;
use std::time::{Duration, Instant};

const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;
const YELLOW: u32 = 0xffffff00;

const ACTIVATED: u32 = 4;

const TOP: u32 = 1;
const LEFT_EDGE: u32 = 4;
const RIGHT_EDGE: u32 = 8;

mod k {
    pub const TAB: u32 = 15;
    pub const Q: u32 = 16;
    pub const CTRL: u32 = 29;
    pub const A: u32 = 30;
    pub const H: u32 = 35;
    pub const J: u32 = 36;
    pub const K: u32 = 37;
    pub const L: u32 = 38;
    pub const SHIFT: u32 = 42;
    pub const C: u32 = 46;
    pub const B: u32 = 48;
    pub const ALT: u32 = 56;
    pub const F2: u32 = 60;
    pub const UP: u32 = 103;
    pub const LEFT: u32 = 105;
    pub const RIGHT: u32 = 106;
    pub const DOWN: u32 = 108;
    pub const CAPS: u32 = 58;
    pub const META: u32 = 125;
    pub const R: u32 = 19;
}

fn digit(n: usize) -> u32 {
    if n == 0 { 11 } else { n as u32 + 1 }
}

fn chord(comp: &Compositor, mods: &[u32], code: u32) {
    let mut events: Vec<InputEvent> = mods.iter().map(|&m| key(m, true)).collect();
    events.extend([key(code, true), key(code, false)]);
    events.extend(mods.iter().rev().map(|&m| key(m, false)));
    comp.inputs(events);
}

fn logo(comp: &Compositor, code: u32) {
    chord(comp, &[k::META], code);
}

fn rgb(comp: &Compositor, output: u32, at: (i32, i32)) -> u32 {
    comp.pixel(output, at) & 0xffffff
}

#[derive(Debug, Clone)]
struct Cfg {
    serial: u32,
    size: (i32, i32),
    states: Vec<u32>,
}

impl Cfg {
    fn has(&self, state: u32) -> bool {
        self.states.contains(&state)
    }
}

fn configures(c: &Client, w: &Window) -> Vec<Cfg> {
    let (mut size, mut states) = ((0, 0), vec![]);
    let mut out = vec![];
    for e in &c.events {
        if e.is(w.toplevel, "configure") {
            size = (e.int(0), e.int(1));
            states = e.words(2);
        } else if e.is(w.xdg_surface, "configure") {
            out.push(Cfg { serial: e.uint(0), size, states: std::mem::take(&mut states) });
            size = (0, 0);
        }
    }
    out
}

fn commit_buffer(c: &mut Client, g: &Globals, surface: Id, size: (i32, i32), color: u32) {
    let buffer = g.shm.buffer(c, size, color);
    c.send(surface, "attach", args![buffer, 0, 0]);
    c.send(surface, "damage_buffer", args![0, 0, size.0, size.1]);
    c.send(surface, "commit", args![]);
}

fn of(c: &Client, obj: Id, from: usize) -> Vec<&Event> {
    c.since(from).iter().filter(|e| e.obj == obj).collect()
}

fn names(events: &[&Event]) -> Vec<&'static str> {
    events.iter().map(|e| e.name).collect()
}

fn keys_since(c: &Client, keyboard: Id, from: usize) -> Vec<(u32, u32)> {
    of(c, keyboard, from).iter().filter(|e| e.name == "key").map(|e| (e.uint(2), e.uint(3))).collect()
}

fn pressed(c: &Client, keyboard: Id) -> Vec<u32> {
    let mut keys = vec![];
    for e in c.events.iter().filter(|e| e.obj == keyboard) {
        match e.name {
            "enter" => keys = e.words(2),
            "leave" => keys.clear(),
            "key" if e.uint(3) == 1 => keys.push(e.uint(2)),
            "key" => keys.retain(|&k| k != e.uint(2)),
            _ => {}
        }
    }
    keys
}

struct Win {
    w: Window,
    color: u32,
    acked: u32,
    live: bool,
}

struct App {
    c: Client,
    g: Globals,
    seat: Seat,
    wins: Vec<Win>,
}

impl App {
    fn new(comp: &Compositor) -> App {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let seat = Seat::new(&mut c);
        App { c, g, seat, wins: vec![] }
    }

    fn open(&mut self, color: u32) -> usize {
        let w = Window::unmapped(&mut self.c, &self.g);
        self.wins.push(Win { w, color, acked: 0, live: true });
        let i = self.wins.len() - 1;
        self.wait_cfg(i, |_| true);
        self.serve();
        self.c.ok();
        i
    }

    fn surface(&self, i: usize) -> Id {
        self.wins[i].w.surface
    }

    fn serve(&mut self) -> bool {
        let mut changed = false;
        for win in self.wins.iter_mut().filter(|w| w.live) {
            let Some(cfg) = configures(&self.c, &win.w).pop() else { continue };
            if cfg.serial == win.acked {
                continue;
            }
            self.c.send(win.w.xdg_surface, "ack_configure", args![cfg.serial]);
            let size = if cfg.size.0 == 0 || cfg.size.1 == 0 { (100, 100) } else { cfg.size };
            commit_buffer(&mut self.c, &self.g, win.w.surface, size, win.color);
            win.acked = cfg.serial;
            changed = true;
        }
        changed
    }

    fn cfg(&mut self, i: usize) -> Cfg {
        configures(&self.c, &self.wins[i].w).pop().expect("a configure was sent")
    }

    fn wait_cfg(&mut self, i: usize, f: impl Fn(&Cfg) -> bool) -> Cfg {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.c.ok();
            if let Some(cfg) = configures(&self.c, &self.wins[i].w).into_iter().rev().find(|c| f(c)) {
                return cfg;
            }
            assert!(Instant::now() < deadline, "no matching configure: {:?}", configures(&self.c, &self.wins[i].w));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn focus(&self) -> Option<Id> {
        self.seat.keyboard_focus(&self.c)
    }

    fn activated(&mut self) -> Vec<usize> {
        let live: Vec<usize> = (0..self.wins.len()).filter(|&i| self.wins[i].live).collect();
        live.into_iter().filter(|&i| self.cfg(i).has(ACTIVATED)).collect()
    }

    fn destroy(&mut self, i: usize) {
        let w = &self.wins[i].w;
        let (toplevel, xdg_surface, surface) = (w.toplevel, w.xdg_surface, w.surface);
        self.c.send(toplevel, "destroy", args![]);
        self.c.send(xdg_surface, "destroy", args![]);
        self.c.send(surface, "destroy", args![]);
        self.wins[i].live = false;
    }

    fn unmap(&mut self, i: usize) {
        let surface = self.surface(i);
        self.c.send(surface, "attach", args![None::<Id>, 0, 0]);
        self.c.send(surface, "commit", args![]);
        self.wins[i].live = false;
    }

    fn remap(&mut self, i: usize) {
        let surface = self.surface(i);
        self.c.send(surface, "commit", args![]);
        self.wins[i].live = true;
        let acked = self.wins[i].acked;
        self.wait_cfg(i, |c| c.serial != acked);
        self.serve();
    }
}

fn settle(comp: &Compositor, apps: &mut [&mut App]) {
    for _ in 0..50 {
        let mut changed = false;
        for a in apps.iter_mut() {
            a.c.ok();
            a.c.ok();
            changed |= a.serve();
        }
        if !changed {
            break;
        }
    }
    std::thread::sleep(Duration::from_millis(120));
    let mut probe = comp.connect();
    let compositor = probe.bind_latest("wl_compositor");
    let surface = probe.send(compositor, "create_surface", args![]);
    for _ in 0..2 {
        let callback = probe.send(surface, "frame", args![]);
        probe.send(surface, "commit", args![]);
        probe.wait(|e| e.is(callback, "done"));
    }
    for a in apps.iter_mut() {
        a.c.ok();
        a.c.ok();
    }
}

fn sync(apps: &mut [&mut App]) {
    for a in apps.iter_mut() {
        a.c.ok();
        a.c.ok();
    }
}

fn until(comp: &Compositor, apps: &mut [&mut App], what: &str, mut f: impl FnMut(&mut [&mut App]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f(apps) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        settle(comp, apps);
    }
}

fn button_serial(a: &App) -> u32 {
    a.c.find(a.seat.pointer, "button").iter().rev().find(|e| e.uint(3) == 1).expect("a button press").uint(0)
}

struct Popup {
    surface: Id,
    xdg_surface: Id,
    popup: Id,
}

fn grabbed_popup(a: &mut App, parent: usize) -> Popup {
    let serial = button_serial(a);
    let surface = a.g.surface(&mut a.c);
    let xdg_surface = a.c.send(a.g.wm_base, "get_xdg_surface", args![surface]);
    let positioner = a.c.send(a.g.wm_base, "create_positioner", args![]);
    a.c.send(positioner, "set_size", args![50, 40]);
    a.c.send(positioner, "set_anchor_rect", args![10, 10, 10, 10]);
    let parent = a.wins[parent].w.xdg_surface;
    let popup = a.c.send(xdg_surface, "get_popup", args![parent, positioner]);
    let seat = a.seat.seat;
    a.c.send(popup, "grab", args![seat, serial]);
    a.c.send(surface, "commit", args![]);
    let serial = a.c.wait(|e| e.is(xdg_surface, "configure")).uint(0);
    a.c.send(xdg_surface, "ack_configure", args![serial]);
    commit_buffer(&mut a.c, &a.g, surface, (50, 40), GREEN);
    a.c.ok();
    Popup { surface, xdg_surface, popup }
}

struct Layer {
    surface: Id,
    layer: Id,
}

fn layer(a: &mut App, anchor: u32, size: (u32, u32), keyboard: u32, color: u32) -> Layer {
    layer_on(a, 2, anchor, size, keyboard, color)
}

fn layer_on(a: &mut App, level: u32, anchor: u32, size: (u32, u32), keyboard: u32, color: u32) -> Layer {
    let shell = a.c.bind_latest("zwlr_layer_shell_v1");
    let surface = a.g.surface(&mut a.c);
    let layer = a.c.send(shell, "get_layer_surface", args![surface, None::<Id>, level, "test"]);
    a.c.send(layer, "set_size", args![size.0, size.1]);
    a.c.send(layer, "set_anchor", args![anchor]);
    a.c.send(layer, "set_keyboard_interactivity", args![keyboard]);
    a.c.send(surface, "commit", args![]);
    let e = a.c.wait(|e| e.is(layer, "configure"));
    let (serial, size) = (e.uint(0), (e.int(1), e.int(2)));
    a.c.send(layer, "ack_configure", args![serial]);
    commit_buffer(&mut a.c, &a.g, surface, size, color);
    a.c.ok();
    Layer { surface, layer }
}

struct Locker {
    c: Client,
    g: Globals,
    seat: Seat,
    lock: Id,
    dummy: Id,
    surface: Option<Id>,
}

impl Locker {
    fn new(comp: &Compositor) -> Locker {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let seat = Seat::new(&mut c);
        let manager = c.bind_latest("ext_session_lock_manager_v1");
        let lock = c.send(manager, "lock", args![]);
        let dummy = g.surface(&mut c);
        Locker { c, g, seat, lock, dummy, surface: None }
    }

    fn wait_locked(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.c.count(self.lock, "locked") == 0 {
            assert!(Instant::now() < deadline, "never locked");
            self.c.send(self.dummy, "frame", args![]);
            self.c.send(self.dummy, "commit", args![]);
            self.c.ok();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn map(&mut self, color: u32) -> Id {
        let output = self.c.bind("wl_output", 4);
        let surface = self.g.surface(&mut self.c);
        let lock_surface = self.c.send(self.lock, "get_lock_surface", args![surface, output]);
        let e = self.c.wait(|e| e.is(lock_surface, "configure"));
        let (serial, size) = (e.uint(0), (e.int(1), e.int(2)));
        self.c.send(lock_surface, "ack_configure", args![serial]);
        commit_buffer(&mut self.c, &self.g, surface, size, color);
        let frame = self.c.send(surface, "frame", args![]);
        self.c.send(surface, "commit", args![]);
        self.c.wait(|e| e.is(frame, "done"));
        self.surface = Some(surface);
        surface
    }

    fn unlock(&mut self) {
        self.c.send(self.lock, "unlock_and_destroy", args![]);
        self.c.ok();
    }
}

fn two_windows(comp: &Compositor) -> (App, usize, usize) {
    let mut a = App::new(comp);
    let left = a.open(RED);
    let right = a.open(BLUE);
    settle(comp, &mut [&mut a]);
    (a, left, right)
}

fn assert_focus(a: &mut App, i: usize) {
    assert_eq!(a.focus(), Some(a.surface(i)), "keyboard focus");
    assert_eq!(a.activated(), [i], "exactly the focused window is activated");
}

#[test]
fn first_window_gets_keyboard_focus_and_the_activated_state() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let m = a.c.mark();
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    let k = of(&a.c, a.seat.keyboard, m);
    assert_eq!(names(&k), ["enter", "modifiers"]);
    assert_eq!(k[0].obj(1), Some(a.surface(w)));
    assert_eq!(k[0].uint(0), k[1].uint(0), "modifiers share the enter serial");
    assert_eq!(k[0].words(2), Vec::<u32>::new());
    assert_focus(&mut a, w);
    assert_eq!(rgb(&comp, 1, (10, 10)), RED & 0xffffff);
}

#[test]
fn new_window_takes_focus_with_leave_before_enter_and_fresh_serials() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let first = a.open(RED);
    settle(&comp, &mut [&mut a]);
    let first_enter = a.c.last(a.seat.keyboard, "enter").unwrap().uint(0);
    let m = a.c.mark();
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    let k = of(&a.c, a.seat.keyboard, m);
    assert_eq!(names(&k), ["leave", "enter", "modifiers"]);
    assert_eq!(k[0].obj(1), Some(a.surface(first)));
    assert_eq!(k[1].obj(1), Some(a.surface(second)));
    assert!(k[0].uint(0) > first_enter && k[1].uint(0) > first_enter, "serials are fresh: {k:?}");
    assert_eq!(k[1].uint(0), k[2].uint(0));
    assert_focus(&mut a, second);
    let deactivated = configures(&a.c, &a.wins[first].w);
    assert!(deactivated.iter().rev().skip(1).any(|c| c.has(ACTIVATED)), "first was activated before");
}

#[test]
fn focus_moves_between_clients_on_new_windows() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let mut b = App::new(&comp);
    let wa = a.open(RED);
    settle(&comp, &mut [&mut a, &mut b]);
    let (ma, mb) = (a.c.mark(), b.c.mark());
    let wb = b.open(BLUE);
    settle(&comp, &mut [&mut a, &mut b]);
    assert_eq!(names(&of(&a.c, a.seat.keyboard, ma)), ["leave"]);
    assert_eq!(names(&of(&b.c, b.seat.keyboard, mb)), ["enter", "modifiers"]);
    assert_eq!(a.focus(), None);
    assert_eq!(b.focus(), Some(b.surface(wb)));
    assert!(!a.cfg(wa).has(ACTIVATED));
    assert!(b.cfg(wb).has(ACTIVATED));
}

#[test]
fn focus_bindings_move_focus_left_and_right() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, right) = two_windows(&comp);
    assert_focus(&mut a, right);
    for (code, expected) in [(k::H, left), (k::L, right), (k::LEFT, left), (k::RIGHT, right)] {
        logo(&comp, code);
        settle(&comp, &mut [&mut a]);
        assert_focus(&mut a, expected);
    }
}

#[test]
fn focus_bindings_move_focus_up_and_down_in_a_vertical_split() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, top, bottom) = two_windows(&comp);
    chord(&comp, &[k::META, k::CTRL], k::H);
    logo(&comp, k::R);
    chord(&comp, &[k::META, k::CTRL], k::J);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(top).size, (800, 300));
    for (code, expected) in [(k::K, top), (k::J, bottom), (k::UP, top), (k::DOWN, bottom)] {
        logo(&comp, code);
        settle(&comp, &mut [&mut a]);
        assert_focus(&mut a, expected);
    }
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, bottom);
}

#[test]
fn focus_binding_at_the_edge_keeps_focus() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, _, right) = two_windows(&comp);
    let m = a.c.mark();
    logo(&comp, k::L);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
    let k = of(&a.c, a.seat.keyboard, m);
    assert!(k.iter().all(|e| e.name != "leave" && e.name != "enter"), "{k:?}");
}

#[test]
fn binding_keys_are_not_delivered_but_the_modifier_is() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, _) = two_windows(&comp);
    let m = a.c.mark();
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    let keys = keys_since(&a.c, a.seat.keyboard, m);
    assert!(keys.iter().all(|&(code, _)| code == k::META), "{keys:?}");
    assert!(keys.contains(&(k::META, 1)), "{keys:?}");
    assert_eq!(pressed(&a.c, a.seat.keyboard), Vec::<u32>::new());
    assert_focus(&mut a, left);
    let modifiers: Vec<u32> =
        of(&a.c, a.seat.keyboard, m).iter().filter(|e| e.name == "modifiers").map(|e| e.uint(1)).collect();
    assert_eq!(modifiers.last(), Some(&0), "no modifier is left depressed: {modifiers:?}");
}

#[test]
fn plain_keys_reach_the_focused_window_only() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let mut b = App::new(&comp);
    a.open(RED);
    b.open(BLUE);
    settle(&comp, &mut [&mut a, &mut b]);
    let (ma, mb) = (a.c.mark(), b.c.mark());
    comp.tap_key(k::H);
    chord(&comp, &[k::SHIFT], k::H);
    settle(&comp, &mut [&mut a, &mut b]);
    assert!(keys_since(&a.c, a.seat.keyboard, ma).is_empty());
    assert_eq!(
        keys_since(&b.c, b.seat.keyboard, mb),
        [(k::H, 1), (k::H, 0), (k::SHIFT, 1), (k::H, 1), (k::H, 0), (k::SHIFT, 0)]
    );
}

#[test]
fn hovering_a_window_focuses_it() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    comp.input(motion(1, 100.0, 100.0));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
    let serial = a.cfg(left).serial;
    comp.input(motion(1, 150.0, 200.0));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(left).serial, serial, "moving within the focused window sends no configure");
    comp.input(motion(1, 700.0, 100.0));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
}

#[test]
fn clicking_a_window_focuses_it_and_delivers_the_click() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let mut b = App::new(&comp);
    let wa = a.open(RED);
    let wb = b.open(BLUE);
    settle(&comp, &mut [&mut a, &mut b]);
    assert_eq!(b.focus(), Some(b.surface(wb)));
    comp.click(1, (100.0, 300.0));
    settle(&comp, &mut [&mut a, &mut b]);
    assert_eq!(a.focus(), Some(a.surface(wa)));
    assert_eq!(b.focus(), None);
    assert!(a.cfg(wa).has(ACTIVATED));
    assert!(!b.cfg(wb).has(ACTIVATED));
    let buttons: Vec<u32> = a.c.find(a.seat.pointer, "button").iter().map(|e| e.uint(3)).collect();
    assert_eq!(buttons, [1, 0]);
}

#[test]
fn tab_cycles_through_the_occupied_workspaces_in_key_order() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let one = a.open(RED);
    logo(&comp, digit(0));
    settle(&comp, &mut [&mut a]);
    let zero = a.open(GREEN);
    logo(&comp, digit(3));
    settle(&comp, &mut [&mut a]);
    let three = a.open(BLUE);
    logo(&comp, digit(5));
    settle(&comp, &mut [&mut a]);
    for expected in [zero, one, three, zero] {
        logo(&comp, k::TAB);
        settle(&comp, &mut [&mut a]);
        assert_focus(&mut a, expected);
    }
    for expected in [three, one, zero] {
        chord(&comp, &[k::META, k::SHIFT], k::TAB);
        settle(&comp, &mut [&mut a]);
        assert_focus(&mut a, expected);
    }
}

#[test]
fn force_close_disconnects_the_focused_windows_client_and_focuses_what_remains() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let mut b = App::new(&comp);
    let kept = a.open(RED);
    b.open(GREEN);
    settle(&comp, &mut [&mut a, &mut b]);
    chord(&comp, &[k::META, k::SHIFT], k::Q);
    assert!(!b.c.try_roundtrip() && b.c.closed, "the focused window's client is gone");
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, kept);
    comp.alive_and_serving();
}

#[test]
fn a_modal_dialog_keeps_the_focus_away_from_its_parent_until_it_closes() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let parent = a.open(RED);
    let dialog = a.open(GREEN);
    settle(&comp, &mut [&mut a]);
    let (parent_toplevel, dialog_toplevel) = (a.wins[parent].w.toplevel, a.wins[dialog].w.toplevel);
    a.c.send(dialog_toplevel, "set_parent", args![parent_toplevel]);
    let manager = a.c.bind("xdg_wm_dialog_v1", 1);
    let modal = a.c.send(manager, "get_xdg_dialog", args![dialog_toplevel]);
    a.c.send(modal, "set_modal", args![]);
    settle(&comp, &mut [&mut a]);
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, dialog);
    a.c.send(modal, "unset_modal", args![]);
    settle(&comp, &mut [&mut a]);
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, parent);
    a.c.send(modal, "set_modal", args![]);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, dialog);
    a.destroy(dialog);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, parent);
}

#[test]
fn the_bell_marks_the_workspace_of_an_unfocused_window_urgent() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let ringing = a.open(RED);
    chord(&comp, &[k::META, k::SHIFT], digit(3));
    settle(&comp, &mut [&mut a]);
    let manager = a.c.bind("ext_workspace_manager_v1", 1);
    a.c.roundtrip();
    let bell = a.c.bind("xdg_system_bell_v1", 1);
    let mark = a.c.mark();
    a.c.send(bell, "ring", args![a.wins[ringing].w.surface]);
    a.c.roundtrip();
    let flag = a.c.value("ext_workspace_handle_v1", "state.urgent");
    let urgent = a.c.since(mark).iter().any(|e| e.name == "state" && e.uint(0) & flag != 0);
    assert!(urgent, "a workspace became urgent");
    let _ = manager;
}

#[test]
fn the_picker_frame_is_drawn_above_a_bar() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    a.open(RED);
    layer(&mut a, TOP | LEFT_EDGE | RIGHT_EDGE, (0, 30), 0, YELLOW);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (400, 1)), YELLOW & 0xffffff);
    let _picker = std::os::unix::net::UnixStream::connect(comp.socket.with_extension("pick")).unwrap();
    _picker.shutdown(std::net::Shutdown::Write).unwrap();
    let frame = headless::theme().border_focused & 0xffffff;
    let deadline = Instant::now() + Duration::from_secs(5);
    while rgb(&comp, 1, (1, 300)) != frame {
        assert!(Instant::now() < deadline, "pick mode frames the window");
        std::thread::sleep(Duration::from_millis(20));
    }
    chord(&comp, &[k::SHIFT], k::TAB);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (400, 1)), frame, "the output frame covers the bar");
}

#[test]
fn closing_the_focused_window_focuses_its_successor() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let first = a.open(RED);
    let second = a.open(GREEN);
    let third = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    logo(&comp, k::K);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, second);
    let m = a.c.mark();
    a.destroy(second);
    settle(&comp, &mut [&mut a]);
    let k = of(&a.c, a.seat.keyboard, m);
    assert_eq!(names(&k), ["leave", "enter", "modifiers"]);
    assert_eq!(k[0].obj(1), Some(a.surface(second)));
    assert_focus(&mut a, third);
    a.destroy(third);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
    a.destroy(first);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), None);
}

#[test]
fn closing_the_last_window_on_the_right_focuses_its_left_neighbour() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let first = a.open(RED);
    let second = a.open(GREEN);
    settle(&comp, &mut [&mut a]);
    a.destroy(second);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
    assert_eq!(a.cfg(first).size, (800, 600));
}

#[test]
fn unmapping_the_focused_window_moves_focus_and_remapping_takes_it_back() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    let m = a.c.mark();
    a.unmap(right);
    settle(&comp, &mut [&mut a]);
    let k = of(&a.c, a.seat.keyboard, m);
    assert_eq!(names(&k), ["leave", "enter", "modifiers"]);
    assert_eq!(k[0].obj(1), Some(a.surface(right)));
    assert_eq!(k[1].obj(1), Some(a.surface(left)));
    assert_focus(&mut a, left);
    a.remap(right);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
}

#[test]
fn focused_client_dying_moves_focus_to_another_client() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let wa = a.open(RED);
    {
        let mut b = App::new(&comp);
        b.open(BLUE);
        settle(&comp, &mut [&mut a, &mut b]);
        assert_eq!(a.focus(), None);
    }
    until(&comp, &mut [&mut a], "focus after the client died", |apps| apps[0].focus().is_some());
    assert_focus(&mut a, wa);
    assert_eq!(a.cfg(wa).size, (800, 600));
}

#[test]
fn close_binding_asks_only_the_focused_window_to_close() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, right) = two_windows(&comp);
    logo(&comp, k::Q);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.c.count(a.wins[right].w.toplevel, "close"), 1);
    assert_eq!(a.c.count(a.wins[left].w.toplevel, "close"), 0);
    assert_focus(&mut a, right);
    a.destroy(right);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
}

#[test]
fn grabbing_popup_takes_keyboard_focus_and_returns_it_to_its_parent() {
    let comp = Compositor::new();
    let (mut a, left, _) = two_windows(&comp);
    comp.click(1, (100.0, 300.0));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
    let popup = grabbed_popup(&mut a, left);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), Some(popup.surface));
    assert_eq!(a.activated(), [left], "the parent stays activated");
    let m = a.c.mark();
    comp.tap_key(k::A);
    settle(&comp, &mut [&mut a]);
    assert_eq!(keys_since(&a.c, a.seat.keyboard, m), [(k::A, 1), (k::A, 0)]);
    a.c.send(popup.popup, "destroy", args![]);
    a.c.send(popup.xdg_surface, "destroy", args![]);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
}

#[test]
fn focus_binding_dismisses_a_grabbing_popup() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, right) = two_windows(&comp);
    comp.click(1, (600.0, 300.0));
    settle(&comp, &mut [&mut a]);
    let popup = grabbed_popup(&mut a, right);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), Some(popup.surface));
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.c.count(popup.popup, "popup_done"), 1);
    assert_focus(&mut a, left);
}

#[test]
fn exclusive_layer_keeps_keyboard_focus_while_windows_come_and_go() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let first = a.open(RED);
    settle(&comp, &mut [&mut a]);
    let l = layer(&mut a, TOP | LEFT_EDGE | RIGHT_EDGE, (0, 50), 1, YELLOW);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), Some(l.surface));
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), Some(l.surface), "a new window does not take focus from an exclusive layer");
    assert!(a.cfg(second).has(ACTIVATED));
    comp.click(1, (100.0, 300.0));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), Some(l.surface));
    a.c.send(l.layer, "destroy", args![]);
    a.c.send(l.surface, "destroy", args![]);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
}

#[test]
fn on_demand_layer_takes_focus_on_click_and_hover_does_not_steal_it() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    let l = layer(&mut a, TOP | LEFT_EDGE, (60, 60), 2, YELLOW);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
    comp.click(1, (20.0, 20.0));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), Some(l.surface));
    comp.input(motion(1, 600.0, 300.0));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), Some(l.surface));
    let m = a.c.mark();
    comp.tap_key(k::A);
    settle(&comp, &mut [&mut a]);
    assert_eq!(keys_since(&a.c, a.seat.keyboard, m), [(k::A, 1), (k::A, 0)]);
    assert_eq!(a.focus(), Some(l.surface));
    comp.click(1, (100.0, 300.0));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
}

#[test]
fn session_lock_takes_focus_and_unlock_restores_the_previous_window() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, right) = two_windows(&comp);
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
    let mut l = Locker::new(&comp);
    l.wait_locked();
    let lock_surface = l.map(GREEN);
    settle(&comp, &mut [&mut a]);
    l.c.ok();
    assert_eq!(a.focus(), None);
    assert_eq!(l.seat.keyboard_focus(&l.c), Some(lock_surface));
    let (ma, ml) = (a.c.mark(), l.c.mark());
    logo(&comp, k::L);
    comp.tap_key(k::A);
    settle(&comp, &mut [&mut a]);
    l.c.ok();
    assert!(keys_since(&a.c, a.seat.keyboard, ma).is_empty());
    let keys = keys_since(&l.c, l.seat.keyboard, ml);
    assert!(keys.contains(&(k::L, 1)) && keys.contains(&(k::A, 1)), "the lock surface gets the keys: {keys:?}");
    l.unlock();
    until(&comp, &mut [&mut a], "focus after unlock", |apps| apps[0].focus().is_some());
    assert_focus(&mut a, left);
    let _ = right;
}

#[test]
fn always_bindings_are_swallowed_even_while_locked() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    a.open(RED);
    settle(&comp, &mut [&mut a]);
    let m = a.c.mark();
    chord(&comp, &[k::CTRL, k::ALT], k::F2);
    settle(&comp, &mut [&mut a]);
    let keys = keys_since(&a.c, a.seat.keyboard, m);
    assert!(!keys.iter().any(|&(code, _)| code == k::F2), "{keys:?}");
    let mut l = Locker::new(&comp);
    l.wait_locked();
    l.map(GREEN);
    let m = l.c.mark();
    chord(&comp, &[k::CTRL, k::ALT], k::F2);
    l.c.ok();
    l.c.ok();
    let keys = keys_since(&l.c, l.seat.keyboard, m);
    assert!(!keys.iter().any(|&(code, _)| code == k::F2), "{keys:?}");
    assert!(keys.contains(&(k::CTRL, 1)), "{keys:?}");
}

#[test]
fn vt_switch_clears_focus_and_restores_it_without_stuck_keys() {
    let comp = Compositor::new();
    let (mut a, _, right) = two_windows(&comp);
    comp.input(motion(1, 600.0, 300.0));
    comp.input(key(k::A, true));
    settle(&comp, &mut [&mut a]);
    assert_eq!(pressed(&a.c, a.seat.keyboard), [k::A]);
    let m = a.c.mark();
    comp.session(false);
    sync(&mut [&mut a]);
    assert_eq!(names(&of(&a.c, a.seat.keyboard, m)), ["leave"]);
    assert_eq!(a.focus(), None);
    assert_eq!(a.seat.pointer_focus(&a.c), None);
    let m = a.c.mark();
    comp.session(true);
    settle(&comp, &mut [&mut a]);
    let k = of(&a.c, a.seat.keyboard, m);
    assert_eq!(names(&k), ["enter", "modifiers"]);
    assert_eq!(k[0].obj(1), Some(a.surface(right)));
    assert_eq!(k[0].words(2), Vec::<u32>::new(), "no key is held after the switch");
    assert_eq!((k[1].uint(1), k[1].uint(2), k[1].uint(3)), (0, 0, 0));
    assert_focus(&mut a, right);
    assert_eq!(a.seat.pointer_focus(&a.c), Some(a.surface(right)), "pointer focus is restored");
    let m = a.c.mark();
    comp.input(key(k::A, false));
    comp.tap_key(k::B);
    settle(&comp, &mut [&mut a]);
    assert_eq!(keys_since(&a.c, a.seat.keyboard, m), [(k::B, 1), (k::B, 0)]);
    assert_eq!(pressed(&a.c, a.seat.keyboard), Vec::<u32>::new());
}

#[test]
fn modifier_held_across_a_vt_switch_does_not_stick() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, _, right) = two_windows(&comp);
    comp.input(key(k::META, true));
    settle(&comp, &mut [&mut a]);
    comp.session(false);
    comp.session(true);
    settle(&comp, &mut [&mut a]);
    let m = a.c.mark();
    comp.tap_key(k::H);
    comp.input(key(k::META, false));
    settle(&comp, &mut [&mut a]);
    assert_eq!(keys_since(&a.c, a.seat.keyboard, m), [(k::H, 1), (k::H, 0)]);
    assert_focus(&mut a, right);
}

#[test]
fn focus_binding_reaches_an_empty_output_and_new_windows_open_there() {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..headless::user_config() });
    let mut a = App::new(&comp);
    let first = a.open(RED);
    settle(&comp, &mut [&mut a]);
    let m = a.c.mark();
    logo(&comp, k::L);
    settle(&comp, &mut [&mut a]);
    let k = of(&a.c, a.seat.keyboard, m);
    assert_eq!(names(&k).into_iter().filter(|n| matches!(*n, "enter" | "leave")).collect::<Vec<_>>(), ["leave"]);
    assert_eq!(a.focus(), None);
    assert!(a.activated().is_empty());
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(second).size, (640, 480));
    assert_focus(&mut a, second);
    assert_eq!(rgb(&comp, 2, (10, 10)), BLUE & 0xffffff);
    assert_eq!(rgb(&comp, 1, (10, 10)), RED & 0xffffff);
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
}

#[test]
fn hovering_an_empty_output_activates_it() {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut a = App::new(&comp);
    a.open(RED);
    settle(&comp, &mut [&mut a]);
    comp.input(motion(2, 300.0, 200.0));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), None);
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(second).size, (640, 480));
    assert_focus(&mut a, second);
}

#[test]
fn hovering_between_outputs_moves_focus_between_their_windows() {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut a = App::new(&comp);
    let first = a.open(RED);
    settle(&comp, &mut [&mut a]);
    comp.input(motion(2, 300.0, 200.0));
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    comp.input(motion(1, 100.0, 100.0));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
    comp.input(motion(2, 100.0, 100.0));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, second);
}

#[test]
fn warp_binding_centres_the_pointer_on_the_focused_window() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, _) = two_windows(&comp);
    comp.input(motion(1, 10.0, 10.0));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
    logo(&comp, k::C);
    settle(&comp, &mut [&mut a]);
    let e = a.c.events.iter().rev().find(|e| e.obj == a.seat.pointer && matches!(e.name, "enter" | "motion" | "warp"));
    let e = e.expect("pointer position");
    let at = match e.name {
        "enter" => (e.fixed(2), e.fixed(3)),
        "motion" => (e.fixed(1), e.fixed(2)),
        _ => (e.fixed(0), e.fixed(1)),
    };
    assert_eq!(at, (200.0, 300.0));
    assert_eq!(a.seat.pointer_focus(&a.c), Some(a.surface(left)));
}

#[test]
fn focus_binding_warps_the_pointer_into_the_newly_focused_window() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, right) = two_windows(&comp);
    comp.input(motion(1, 700.0, 50.0));
    settle(&comp, &mut [&mut a]);
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.seat.pointer_focus(&a.c), Some(a.surface(left)));
    assert_focus(&mut a, left);
    let _ = right;
}

fn activation_token(a: &mut App, serial: Option<u32>) -> String {
    let activation = a.c.bind_latest("xdg_activation_v1");
    let token = a.c.send(activation, "get_activation_token", args![]);
    if let Some(serial) = serial {
        let seat = a.seat.seat;
        a.c.send(token, "set_serial", args![serial, seat]);
    }
    a.c.send(token, "commit", args![]);
    a.c.wait(|e| e.is(token, "done")).str(0).unwrap().to_owned()
}

fn activate(a: &mut App, token: &str, i: usize) {
    let activation = a.c.bind_latest("xdg_activation_v1");
    let surface = a.surface(i);
    a.c.send(activation, "activate", args![token, surface]);
}

#[test]
fn trusted_activation_focuses_a_visible_window() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let mut b = App::new(&comp);
    let wa = a.open(RED);
    b.open(BLUE);
    settle(&comp, &mut [&mut a, &mut b]);
    let token = activation_token(&mut b, None);
    activate(&mut a, &token, wa);
    settle(&comp, &mut [&mut a, &mut b]);
    assert_eq!(a.focus(), Some(a.surface(wa)));
    assert!(a.cfg(wa).has(ACTIVATED));
}

#[test]
fn untrusted_activation_does_not_steal_focus() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let mut b = App::new(&comp);
    let wa = a.open(RED);
    let wb = b.open(BLUE);
    settle(&comp, &mut [&mut a, &mut b]);
    let token = activation_token(&mut a, None);
    activate(&mut a, &token, wa);
    settle(&comp, &mut [&mut a, &mut b]);
    assert_eq!(a.focus(), None);
    assert_eq!(b.focus(), Some(b.surface(wb)));
    assert!(!a.cfg(wa).has(ACTIVATED));
}

#[test]
fn trusted_activation_of_a_hidden_window_does_not_switch_workspaces() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let wa = a.open(RED);
    settle(&comp, &mut [&mut a]);
    chord(&comp, &[k::META, k::SHIFT], digit(2));
    let wb = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, wb);
    let token = activation_token(&mut a, None);
    activate(&mut a, &token, wa);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, wb);
    assert_eq!(rgb(&comp, 1, (10, 10)), BLUE & 0xffffff);
}

#[test]
fn every_focus_change_leaves_exactly_one_window_activated() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let mut b = App::new(&comp);
    let w0 = a.open(RED);
    let w1 = b.open(GREEN);
    let w2 = a.open(BLUE);
    settle(&comp, &mut [&mut a, &mut b]);
    let steps: [(u32, (bool, usize)); 4] =
        [(k::K, (false, w1)), (k::J, (true, w2)), (k::K, (false, w1)), (k::H, (true, w0))];
    for (code, (in_a, i)) in steps {
        logo(&comp, code);
        settle(&comp, &mut [&mut a, &mut b]);
        let (focused, other) = if in_a { (&mut a, &mut b) } else { (&mut b, &mut a) };
        assert_focus(focused, i);
        assert_eq!(other.focus(), None);
        assert!(other.activated().is_empty());
    }
}

#[test]
fn workspace_switch_moves_keyboard_focus_with_the_shown_windows() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let first = a.open(RED);
    settle(&comp, &mut [&mut a]);
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), None);
    assert!(a.activated().is_empty());
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, second);
    logo(&comp, digit(1));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, second);
}

#[test]
fn moving_the_focused_window_away_focuses_what_remains() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, right) = two_windows(&comp);
    chord(&comp, &[k::META, k::SHIFT], digit(3));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
    logo(&comp, digit(3));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
}

#[test]
fn a_selected_edge_takes_the_focus_from_the_windows_until_one_is_chosen() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, _, right) = two_windows(&comp);
    chord(&comp, &[k::META, k::CTRL], k::H);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), None, "keyboard focus");
    assert_eq!(a.activated(), [], "no window is activated");
    chord(&comp, &[k::META, k::CTRL], k::L);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
}

#[test]
fn changes_away_from_the_focused_window_send_no_keyboard_events() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let mut b = App::new(&comp);
    let hidden = a.open(RED);
    chord(&comp, &[k::META, k::SHIFT], digit(2));
    let unmapped = a.open(GREEN);
    b.open(YELLOW);
    let focused = a.open(BLUE);
    settle(&comp, &mut [&mut a, &mut b]);
    assert_focus(&mut a, focused);
    let m = a.c.mark();
    a.destroy(hidden);
    a.unmap(unmapped);
    drop(b);
    settle(&comp, &mut [&mut a]);
    let k = of(&a.c, a.seat.keyboard, m);
    assert!(k.is_empty(), "{k:?}");
    assert_focus(&mut a, focused);
    assert_eq!(a.cfg(focused).size, (800, 600));
}

#[test]
fn every_keyboard_object_of_the_focused_client_gets_enter_and_keys() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let second = a.c.send(a.seat.seat, "get_keyboard", args![]);
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    let m = a.c.mark();
    comp.tap_key(k::A);
    settle(&comp, &mut [&mut a]);
    for keyboard in [a.seat.keyboard, second] {
        assert_eq!(a.c.last(keyboard, "enter").and_then(|e| e.obj(1)), Some(a.surface(w)));
        assert_eq!(keys_since(&a.c, keyboard, m), [(k::A, 1), (k::A, 0)]);
    }
}

#[test]
fn clicking_another_window_dismisses_a_grabbing_popup_and_focuses_that_window() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    comp.click(1, (100.0, 300.0));
    settle(&comp, &mut [&mut a]);
    let popup = grabbed_popup(&mut a, left);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), Some(popup.surface));
    let mut other = App::new(&comp);
    other.c.ok();
    comp.click(1, (600.0, 300.0));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.c.count(popup.popup, "popup_done"), 1);
    a.c.send(popup.popup, "destroy", args![]);
    a.c.send(popup.xdg_surface, "destroy", args![]);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
}

#[test]
fn lock_outranks_an_exclusive_layer_which_gets_focus_back_after_unlock() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    a.open(RED);
    let l = layer(&mut a, TOP | LEFT_EDGE | RIGHT_EDGE, (0, 50), 1, YELLOW);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.focus(), Some(l.surface));
    let mut locker = Locker::new(&comp);
    locker.wait_locked();
    let lock_surface = locker.map(GREEN);
    sync(&mut [&mut a]);
    locker.c.ok();
    assert_eq!(a.focus(), None);
    assert_eq!(locker.seat.keyboard_focus(&locker.c), Some(lock_surface));
    locker.unlock();
    until(&comp, &mut [&mut a], "focus after unlock", |apps| apps[0].focus().is_some());
    assert_eq!(a.focus(), Some(l.surface));
}

#[test]
fn exclusive_keyboard_on_the_background_layer_does_not_take_focus() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let w = a.open(RED);
    layer_on(&mut a, 0, TOP | LEFT_EDGE | RIGHT_EDGE, (0, 50), 1, YELLOW);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, w);
}

#[test]
fn vt_switch_while_locked_returns_focus_to_the_lock_surface() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    a.open(RED);
    settle(&comp, &mut [&mut a]);
    let mut locker = Locker::new(&comp);
    locker.wait_locked();
    let lock_surface = locker.map(GREEN);
    locker.c.ok();
    comp.session(false);
    locker.c.ok();
    locker.c.ok();
    assert_eq!(locker.seat.keyboard_focus(&locker.c), None);
    comp.session(true);
    locker.c.ok();
    locker.c.ok();
    sync(&mut [&mut a]);
    assert_eq!(locker.seat.keyboard_focus(&locker.c), Some(lock_surface));
    assert_eq!(a.focus(), None);
}

#[test]
fn held_binding_repeats_only_when_it_is_a_repeating_binding() {
    let comp = Compositor::with(headless::user_config());
    let mut a = App::new(&comp);
    let first = a.open(RED);
    let second = a.open(GREEN);
    let third = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    let m = a.c.mark();
    comp.input(key(k::META, true));
    comp.input(key(k::H, true));
    std::thread::sleep(Duration::from_millis(800));
    comp.inputs(vec![key(k::H, false), key(k::META, false)]);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
    assert!(keys_since(&a.c, a.seat.keyboard, m).iter().all(|&(code, _)| code == k::META));
    comp.input(key(k::META, true));
    comp.input(key(k::Q, true));
    std::thread::sleep(Duration::from_millis(800));
    comp.inputs(vec![key(k::Q, false), key(k::META, false)]);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.c.count(a.wins[first].w.toplevel, "close"), 1, "close does not repeat");
    let _ = (second, third);
}

#[test]
fn bindings_need_their_exact_modifiers() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, _, right) = two_windows(&comp);
    let m = a.c.mark();
    chord(&comp, &[k::META, k::ALT], k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
    assert!(keys_since(&a.c, a.seat.keyboard, m).contains(&(k::H, 1)), "unbound chords reach the client");
}

#[test]
fn caps_lock_does_not_disable_bindings() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, _) = two_windows(&comp);
    comp.tap_key(k::CAPS);
    settle(&comp, &mut [&mut a]);
    let locked = a.c.last(a.seat.keyboard, "modifiers").unwrap().uint(3);
    assert_ne!(locked, 0, "caps lock is locked");
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
}

#[test]
fn modifier_held_through_a_focus_change_is_listed_in_enter() {
    let comp = Compositor::with(headless::user_config());
    let (mut a, left, right) = two_windows(&comp);
    let m = a.c.mark();
    comp.input(key(k::META, true));
    comp.input(key(k::H, true));
    settle(&comp, &mut [&mut a]);
    comp.input(key(k::H, false));
    comp.input(key(k::META, false));
    settle(&comp, &mut [&mut a]);
    let k = of(&a.c, a.seat.keyboard, m);
    let summary: Vec<(&str, u32)> = k
        .iter()
        .filter(|e| e.name != "modifiers")
        .map(|e| match e.name {
            "key" => ("key", e.uint(2) * 10 + e.uint(3)),
            "enter" => ("enter", e.words(2).first().copied().unwrap_or(0)),
            n => (n, 0),
        })
        .collect();
    assert_eq!(summary, [("key", k::META * 10 + 1), ("leave", 0), ("enter", k::META), ("key", k::META * 10)]);
    let enter = k.iter().find(|e| e.name == "enter").unwrap();
    assert_eq!(enter.obj(1), Some(a.surface(left)));
    let after_enter = k.iter().skip_while(|e| e.name != "enter").nth(1).unwrap();
    assert_eq!((after_enter.name, after_enter.uint(1)), ("modifiers", 64), "Mod4 is depressed on enter");
    assert_focus(&mut a, left);
    let _ = right;
}
