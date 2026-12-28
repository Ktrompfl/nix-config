use getaway_tests::*;
use std::time::{Duration, Instant};

const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;
const YELLOW: u32 = 0xffffff00;

const ACTIVATED: u32 = 4;

mod k {
    pub const TAB: u32 = 15;
    pub const Q: u32 = 16;
    pub const J: u32 = 36;
    pub const C: u32 = 46;
    pub const ESC: u32 = 1;
    pub const ENTER: u32 = 28;
    pub const CTRL: u32 = 29;
    pub const H: u32 = 35;
    pub const K: u32 = 37;
    pub const L: u32 = 38;
    pub const SHIFT: u32 = 42;
    pub const V: u32 = 47;
    pub const B: u32 = 48;
    pub const UP: u32 = 103;
    pub const LEFT: u32 = 105;
    pub const RIGHT: u32 = 106;
    pub const DOWN: u32 = 108;
    pub const F: u32 = 33;
    pub const G: u32 = 34;
    pub const N: u32 = 49;
    pub const M: u32 = 50;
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

const FULLSCREEN: u32 = 2;
const TILED: [u32; 4] = [5, 6, 7, 8];
const SUSPENDED: u32 = 9;
const CONSTRAINED: [u32; 4] = [10, 11, 12, 13];
const CYAN: u32 = 0xff00ffff;
const MAGENTA: u32 = 0xffff00ff;
const BACKGROUND: u32 = 0x000000;
const COLORS: [u32; 5] = [RED, GREEN, BLUE, YELLOW, CYAN];

fn c24(color: u32) -> u32 {
    color & 0xffffff
}

fn two_outputs() -> Options {
    Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() }
}

fn sorted(states: &[u32]) -> Vec<u32> {
    let mut s = states.to_vec();
    s.sort();
    s
}

fn tiled_states(activated: bool) -> Vec<u32> {
    let mut s: Vec<u32> = TILED.into_iter().chain(CONSTRAINED).collect();
    if activated {
        s.push(ACTIVATED);
    }
    sorted(&s)
}

fn recolor(a: &mut App, i: usize, color: u32) {
    a.wins[i].color = color;
    let size = a.cfg(i).size;
    let (g, surface) = (&a.g, a.wins[i].w.surface);
    commit_buffer(&mut a.c, g, surface, size, color);
    a.c.ok();
}

#[test]
fn new_windows_split_the_focused_tile_along_its_longer_side() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let layouts: [&[(i32, i32, i32, i32)]; 4] = [
        &[(0, 0, 800, 600)],
        &[(0, 0, 400, 600), (400, 0, 400, 600)],
        &[(0, 0, 400, 600), (400, 0, 400, 300), (400, 300, 400, 300)],
        &[(0, 0, 400, 600), (400, 0, 400, 300), (400, 300, 200, 300), (600, 300, 200, 300)],
    ];
    for (n, layout) in layouts.iter().enumerate() {
        a.open(COLORS[n]);
        settle(&comp, &mut [&mut a]);
        for (i, &(x, y, w, h)) in layout.iter().enumerate() {
            assert_eq!(a.cfg(i).size, (w, h), "window {i} of {}", n + 1);
            for at in [(x + w / 4, y + h / 4), (x + 3 * w / 4, y + 3 * h / 4)] {
                assert_eq!(rgb(&comp, 1, at), c24(COLORS[i]), "window {i} of {} at {at:?}", n + 1);
            }
        }
        assert_focus(&mut a, n);
    }
}
#[test]
fn among_equal_tiles_the_focused_one_is_split() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    a.open(RED);
    a.open(GREEN);
    settle(&comp, &mut [&mut a]);
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 20)), c24(RED));
    assert_eq!(rgb(&comp, 1, (10, 580)), c24(BLUE));
    assert_eq!(rgb(&comp, 1, (790, 580)), c24(GREEN));
}
#[test]
fn rotating_the_selected_edge_turns_the_windows_clockwise_and_back() {
    let comp = Compositor::new();
    let (mut a, top, bottom) = two_windows(&comp);
    chord(&comp, &[k::META, k::CTRL], k::H);
    logo(&comp, k::R);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(top).size, (800, 300));
    assert_eq!(a.cfg(bottom).size, (800, 300));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(RED));
    assert_eq!(rgb(&comp, 1, (10, 590)), c24(BLUE));
    assert_eq!(a.focus(), None, "the edge keeps the focus");
    logo(&comp, k::R);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(top).size, (400, 600));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(RED), "red went on to the right");
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
    for _ in 0..2 {
        chord(&comp, &[k::META, k::SHIFT], k::R);
    }
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED), "counterclockwise twice: back where it started");
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(BLUE));
    chord(&comp, &[k::META, k::CTRL], k::L);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, bottom);
}

#[test]
fn flipping_the_selected_edge_swaps_the_windows() {
    let comp = Compositor::new();
    let (mut a, left, _) = two_windows(&comp);
    chord(&comp, &[k::META, k::CTRL], k::H);
    logo(&comp, k::M);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(left).size, (400, 600));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(RED));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
}
#[test]
fn the_third_window_splits_the_focused_half_and_focus_moves_between_rows() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    let below = a.open(GREEN);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(left).size, (400, 600));
    assert_eq!(a.cfg(right).size, (400, 300));
    assert_eq!(a.cfg(below).size, (400, 300));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(BLUE));
    assert_eq!(rgb(&comp, 1, (790, 590)), c24(GREEN));
    assert_eq!(rgb(&comp, 1, (10, 590)), c24(RED));
    logo(&comp, k::K);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
}

#[test]
fn move_bindings_swap_windows_and_keep_focus() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    chord(&comp, &[k::META, k::SHIFT], k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
    assert_eq!(rgb(&comp, 1, (10, 20)), c24(BLUE));
    assert_eq!(rgb(&comp, 1, (790, 20)), c24(RED));
    chord(&comp, &[k::META, k::SHIFT], k::LEFT);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 20)), c24(BLUE), "nothing lies left of the left tile");
    chord(&comp, &[k::META, k::SHIFT], k::L);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 20)), c24(RED));
    assert_eq!(rgb(&comp, 1, (790, 20)), c24(BLUE));
    assert_focus(&mut a, right);
    for i in [left, right] {
        assert_eq!(a.cfg(i).size, (400, 600));
    }
}
#[test]
fn move_bindings_swap_vertically() {
    let comp = Compositor::new();
    let (mut a, top, bottom) = two_windows(&comp);
    chord(&comp, &[k::META, k::CTRL], k::H);
    logo(&comp, k::R);
    chord(&comp, &[k::META, k::CTRL], k::J);
    chord(&comp, &[k::META, k::SHIFT], k::K);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
    assert_eq!(rgb(&comp, 1, (10, 590)), c24(RED));
    chord(&comp, &[k::META, k::SHIFT], k::DOWN);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED));
    assert_focus(&mut a, bottom);
    let _ = top;
}
#[test]
fn workspace_switch_hides_suspends_and_restores_windows() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    for i in [left, right] {
        let cfg = a.cfg(i);
        assert!(cfg.has(SUSPENDED) && !cfg.has(ACTIVATED), "{cfg:?}");
        assert_eq!(cfg.size, (400, 600));
    }
    assert_eq!(rgb(&comp, 1, (10, 10)), BACKGROUND);
    assert_eq!(rgb(&comp, 1, (790, 590)), BACKGROUND);
    let other = a.open(GREEN);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(other).size, (800, 600));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(GREEN));
    logo(&comp, digit(1));
    settle(&comp, &mut [&mut a]);
    assert!(a.cfg(other).has(SUSPENDED));
    assert!(!a.cfg(left).has(SUSPENDED) && !a.cfg(right).has(SUSPENDED));
    assert_focus(&mut a, right);
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(BLUE));
}

#[test]
fn switching_to_the_shown_workspace_changes_nothing() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    let serials = (a.cfg(left).serial, a.cfg(right).serial);
    logo(&comp, digit(1));
    settle(&comp, &mut [&mut a]);
    assert_eq!((a.cfg(left).serial, a.cfg(right).serial), serials);
}

#[test]
fn move_to_workspace_retiles_and_the_window_appears_there() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    chord(&comp, &[k::META, k::SHIFT], digit(3));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(left).size, (800, 600));
    assert!(a.cfg(right).has(SUSPENDED));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(RED));
    logo(&comp, digit(3));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(right);
    assert_eq!(cfg.size, (800, 600));
    assert_eq!(sorted(&cfg.states), tiled_states(true));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
}

#[test]
fn workspace_zero_is_reachable_with_the_zero_key() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    chord(&comp, &[k::META, k::SHIFT], digit(0));
    logo(&comp, digit(0));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
    assert_eq!(a.cfg(right).size, (800, 600));
    assert!(a.cfg(left).has(SUSPENDED));
}

#[test]
fn move_to_the_current_workspace_does_nothing() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    chord(&comp, &[k::META, k::SHIFT], digit(1));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(left).size, (400, 600));
    assert_focus(&mut a, right);
}

#[test]
fn moving_past_the_output_edge_moves_the_window_and_focus() {
    let comp = Compositor::with(two_outputs());
    let (mut a, left, right) = two_windows(&comp);
    chord(&comp, &[k::META, k::SHIFT], k::L);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(right).size, (640, 480));
    assert_eq!(a.cfg(left).size, (800, 600));
    assert_focus(&mut a, right);
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(BLUE));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(RED));
    chord(&comp, &[k::META, k::SHIFT], k::LEFT);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(right).size, (400, 600));
    assert_eq!(rgb(&comp, 2, (10, 10)), BACKGROUND);
    assert_focus(&mut a, right);
}

#[test]
fn move_binding_at_the_output_edge_moves_to_the_next_output() {
    let comp = Compositor::with(two_outputs());
    let mut a = App::new(&comp);
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    chord(&comp, &[k::META, k::SHIFT], k::L);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(w).size, (640, 480));
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(RED));
    assert_eq!(rgb(&comp, 1, (10, 10)), BACKGROUND);
    assert_focus(&mut a, w);
}

#[test]
fn bounds_follow_the_output_of_the_window() {
    let comp = Compositor::with(two_outputs());
    let (mut a, _, right) = two_windows(&comp);
    let bounds = |a: &App| a.c.last(a.wins[right].w.toplevel, "configure_bounds").map(|e| (e.int(0), e.int(1)));
    assert_eq!(bounds(&a), Some((800, 600)));
    chord(&comp, &[k::META, k::SHIFT], k::L);
    settle(&comp, &mut [&mut a]);
    assert_eq!(bounds(&a), Some((640, 480)));
}

#[test]
fn move_to_a_workspace_shown_on_another_output_shows_the_window_there() {
    let comp = Compositor::with(two_outputs());
    let (mut a, left, right) = two_windows(&comp);
    chord(&comp, &[k::META, k::SHIFT], digit(2));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(right);
    assert_eq!(cfg.size, (640, 480));
    assert!(!cfg.has(SUSPENDED));
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(BLUE));
    assert_eq!(a.cfg(left).size, (800, 600));
}

#[test]
fn workspace_on_another_output_is_focused_in_place() {
    let comp = Compositor::with(two_outputs());
    let mut a = App::new(&comp);
    let first = a.open(RED);
    logo(&comp, digit(2));
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(second).size, (640, 480));
    logo(&comp, digit(1));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
    assert!(!a.cfg(second).has(SUSPENDED), "workspace 2 stays shown on output 2");
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(BLUE));
}

fn split_workspaces(info: &OutputInfo) -> server::OutputConfig {
    let workspaces = match info.name.as_str() {
        "HEADLESS-1" => vec![1, 3],
        _ => vec![2, 4],
    };
    server::OutputConfig { workspaces: Some(workspaces), ..Default::default() }
}

#[test]
fn configured_workspaces_open_on_their_output() {
    let comp = Compositor::with(Options { config: split_workspaces, ..two_outputs() });
    let mut a = App::new(&comp);
    let first = a.open(RED);
    logo(&comp, digit(4));
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(second).size, (640, 480));
    assert!(!a.cfg(first).has(SUSPENDED), "workspace 1 stays on output 1");
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(BLUE));
    logo(&comp, digit(3));
    let third = a.open(GREEN);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(third).size, (800, 600));
    assert!(a.cfg(first).has(SUSPENDED));
    assert!(!a.cfg(second).has(SUSPENDED));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(GREEN));
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(BLUE));
}

#[test]
fn replugged_output_gets_its_configured_workspace_back() {
    let mut comp = Compositor::with(Options { config: split_workspaces, ..two_outputs() });
    let mut a = App::new(&comp);
    let first = a.open(RED);
    logo(&comp, digit(2));
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(second).size, (640, 480));
    comp.remove_output(2);
    settle(&comp, &mut [&mut a]);
    assert!(a.cfg(second).has(SUSPENDED));
    assert_focus(&mut a, first);
    comp.add_output(2, (640, 480));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(second);
    assert_eq!(cfg.size, (640, 480));
    assert!(!cfg.has(SUSPENDED), "{cfg:?}");
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(BLUE));
    assert_focus(&mut a, first);
}

const DESK: &str = r##"
xwayland = false
theme = { background = "#000000", border-focused = "#8888ff", selection = "#ff8800", border-width = 0 }

[outputs]
"VG270U P" = { workspaces = [1, 3, 5, 7, 9], vrr = true }
"BenQ GL2480" = { workspaces = [2, 4, 6, 8, 0] }
"HDMI-A-1" = { mirror = "eDP-1" }
"##;

fn named(id: u32, size: (i32, i32), name: &str, model: &str) -> OutputInfo {
    let mut info = headless::output_info(id, size);
    info.name = name.into();
    info.model = model.into();
    info
}

#[test]
fn desk_outputs_split_odd_and_even_workspaces() {
    let mut comp = Compositor::with(Options { outputs: vec![], settings: DESK, ..Default::default() });
    comp.add_output_info(named(1, (800, 600), "DP-1", "VG270U P"));
    comp.add_output_info(named(2, (640, 480), "DP-2", "BenQ GL2480"));
    let mut a = App::new(&comp);
    let first = a.open(RED);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(first).size, (800, 600));
    for (n, size) in [(2, (640, 480)), (4, (640, 480)), (5, (800, 600)), (0, (640, 480)), (9, (800, 600))] {
        logo(&comp, digit(n));
        let w = a.open(COLORS[n % 5]);
        settle(&comp, &mut [&mut a]);
        assert_eq!(a.cfg(w).size, size, "workspace {n}");
        a.destroy(w);
        settle(&comp, &mut [&mut a]);
    }
}

#[test]
fn a_configured_mirror_shows_the_laptop_panel() {
    let mut comp = Compositor::with(Options { outputs: vec![], settings: DESK, ..Default::default() });
    comp.add_output_info(named(1, (800, 600), "eDP-1", "panel"));
    comp.add_output_info(named(2, (800, 600), "HDMI-A-1", "projector"));
    let mut a = App::new(&comp);
    let (left, right) = (a.open(RED), a.open(BLUE));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(left).size, (400, 600));
    assert_eq!(a.cfg(right).size, (400, 600));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED));
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(RED));
    assert_eq!(rgb(&comp, 2, (790, 10)), c24(BLUE));
    chord(&comp, &[k::META, k::SHIFT], k::L);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(right).size, (400, 600), "a mirror is not a separate output");
}

#[test]
fn freeze_bindings_hold_and_release_the_mirror_image() {
    let mut comp = Compositor::with(Options { outputs: vec![], settings: DESK, ..Default::default() });
    comp.add_output_info(named(1, (800, 600), "eDP-1", "panel"));
    comp.add_output_info(named(2, (800, 600), "HDMI-A-1", "projector"));
    let mut a = App::new(&comp);
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(RED));
    logo(&comp, 44);
    settle(&comp, &mut [&mut a]);
    recolor(&mut a, w, BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(RED), "the mirror is frozen");
    chord(&comp, &[k::META, k::SHIFT], 44);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(BLUE));
}

#[test]
fn freezing_while_the_modifier_is_held_leaves_the_focus_frame_out_of_the_mirror() {
    let mut comp = Compositor::with(Options { outputs: vec![], settings: DESK, ..Default::default() });
    comp.add_output_info(named(1, (800, 600), "eDP-1", "panel"));
    comp.add_output_info(named(2, (800, 600), "HDMI-A-1", "projector"));
    let mut a = App::new(&comp);
    a.open(RED);
    settle(&comp, &mut [&mut a]);
    comp.inputs(vec![key(k::META, true)]);
    settle(&comp, &mut [&mut a]);
    let frame = headless::theme().border_focused & 0xffffff;
    assert_eq!(rgb(&comp, 1, (400, 1)), frame, "the panel shows the focus frame while the modifier is held");
    comp.inputs(vec![key(44, true), key(44, false)]);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 2, (400, 1)), c24(RED), "the frozen mirror does not");
    comp.inputs(vec![key(k::META, false)]);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 2, (400, 1)), c24(RED));
}

#[test]
fn added_output_leaves_existing_windows_alone_and_takes_new_ones() {
    let mut comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    let serials = (a.cfg(left).serial, a.cfg(right).serial);
    comp.add_output(2, (640, 480));
    settle(&comp, &mut [&mut a]);
    assert_eq!((a.cfg(left).serial, a.cfg(right).serial), serials);
    assert_focus(&mut a, right);
    assert_eq!(rgb(&comp, 2, (10, 10)), BACKGROUND);
    logo(&comp, k::L);
    let third = a.open(GREEN);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(third).size, (640, 480));
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(GREEN));
}

#[test]
fn removing_the_output_of_the_focused_window_focuses_the_remaining_output() {
    let mut comp = Compositor::with(two_outputs());
    let mut a = App::new(&comp);
    let first = a.open(RED);
    logo(&comp, k::L);
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, second);
    comp.remove_output(2);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
    let cfg = a.cfg(second);
    assert!(cfg.has(SUSPENDED) && !cfg.has(ACTIVATED), "{cfg:?}");
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED));
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, second);
    assert_eq!(a.cfg(second).size, (800, 600));
    assert!(!a.cfg(second).has(SUSPENDED));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
}

#[test]
fn removing_the_only_output_and_adding_another_keeps_windows() {
    let mut comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    comp.remove_output(1);
    sync(&mut [&mut a]);
    comp.add_output(3, (1024, 768));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(left);
    assert!(!cfg.has(SUSPENDED), "the new output shows the orphaned workspace, not an empty one: {cfg:?}");
    assert_eq!(a.cfg(left).size, (512, 768));
    assert_eq!(a.cfg(right).size, (512, 768));
    assert_focus(&mut a, right);
    assert_eq!(rgb(&comp, 3, (10, 10)), c24(RED));
    assert_eq!(rgb(&comp, 3, (1014, 10)), c24(BLUE));
}

#[test]
fn output_mode_change_retiles() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    comp.change_output(headless::output_info(1, (1024, 768)));
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(left).size, (512, 768));
    assert_eq!(a.cfg(right).size, (512, 768));
    assert_eq!(rgb(&comp, 1, (1014, 758)), c24(BLUE));
}

#[test]
fn scaled_output_tiles_in_logical_pixels() {
    let config = |_: &OutputInfo| server::OutputConfig { scale: Some(2.0), ..Default::default() };
    let comp = Compositor::with(Options { config, ..Default::default() });
    let (mut a, left, right) = two_windows(&comp);
    assert_eq!(a.cfg(left).size, (200, 300));
    assert_eq!(a.cfg(right).size, (200, 300));
    assert_eq!(rgb(&comp, 1, (395, 590)), c24(RED));
    assert_eq!(rgb(&comp, 1, (405, 590)), c24(BLUE));
}

#[test]
fn rotated_output_tiles_in_its_logical_orientation() {
    let config = |_: &OutputInfo| server::OutputConfig { transform: Some(1), ..Default::default() };
    let comp = Compositor::with(Options { config, ..Default::default() });
    let (mut a, left, right) = two_windows(&comp);
    assert_eq!(a.cfg(left).size, (600, 400), "portrait outputs stack");
    assert_eq!(a.cfg(right).size, (600, 400));
}

#[test]
fn output_positions_decide_binding_directions() {
    let config = |info: &OutputInfo| server::OutputConfig {
        position: Some(if info.id == 1 { (640, 0) } else { (0, 0) }),
        ..Default::default()
    };
    let comp = Compositor::with(Options { config, ..two_outputs() });
    let mut a = App::new(&comp);
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    chord(&comp, &[k::META, k::SHIFT], k::L);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(w).size, (800, 600), "nothing lies to the right");
    chord(&comp, &[k::META, k::SHIFT], k::H);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(w).size, (640, 480));
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(RED));
}

#[test]
fn closing_a_window_retiles_the_rest() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let first = a.open(RED);
    let second = a.open(GREEN);
    let third = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(second).size, (400, 300));
    a.destroy(second);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(first).size, (400, 600));
    assert_eq!(a.cfg(third).size, (400, 600));
    assert_eq!(rgb(&comp, 1, (395, 20)), c24(RED));
    assert_eq!(rgb(&comp, 1, (405, 20)), c24(BLUE));
}

#[test]
fn closing_the_last_window_of_a_nested_split_retiles_its_sibling() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    logo(&comp, k::B);
    let below = a.open(GREEN);
    settle(&comp, &mut [&mut a]);
    a.destroy(below);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(right).size, (400, 600));
    a.destroy(right);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(left).size, (800, 600));
    assert_focus(&mut a, left);
    let next = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(next).size, (400, 600));
}

#[test]
fn fullscreen_binding_covers_the_output_and_toggles_back() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(right);
    assert_eq!(cfg.size, (800, 600));
    assert_eq!(sorted(&cfg.states), sorted(&[ACTIVATED, FULLSCREEN, 10, 11, 12, 13]));
    let hidden = a.cfg(left);
    assert!(hidden.has(SUSPENDED) && !hidden.has(ACTIVATED), "{hidden:?}");
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
    logo(&comp, k::H);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(right);
    assert_eq!(cfg.size, (400, 600));
    assert_eq!(sorted(&cfg.states), tiled_states(true));
    assert_eq!(sorted(&a.cfg(left).states), tiled_states(false));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED));
}

#[test]
fn fullscreen_binding_ends_client_fullscreen() {
    let comp = Compositor::new();
    let (mut a, _, right) = two_windows(&comp);
    let toplevel = a.wins[right].w.toplevel;
    a.c.send(toplevel, "set_fullscreen", args![None::<Id>]);
    a.wait_cfg(right, |c| c.has(FULLSCREEN));
    settle(&comp, &mut [&mut a]);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(right);
    assert!(!cfg.has(FULLSCREEN), "{cfg:?}");
    assert_eq!(cfg.size, (400, 600));
}

#[test]
fn client_unset_fullscreen_ends_binding_fullscreen() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    assert!(a.cfg(right).has(FULLSCREEN));
    let toplevel = a.wins[right].w.toplevel;
    a.c.send(toplevel, "unset_fullscreen", args![]);
    settle(&comp, &mut [&mut a]);
    assert!(!a.cfg(right).has(FULLSCREEN));
    assert_eq!(a.cfg(right).size, (400, 600));
    assert!(!a.cfg(left).has(SUSPENDED));
}

#[test]
fn client_fullscreen_of_an_unfocused_window_does_not_take_focus() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    let toplevel = a.wins[left].w.toplevel;
    a.c.send(toplevel, "set_fullscreen", args![None::<Id>]);
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(left);
    assert!(cfg.has(FULLSCREEN), "{cfg:?}");
    assert_eq!(cfg.size, (800, 600));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(RED));
    assert_eq!(a.focus(), Some(a.surface(left)), "the fullscreen window is the only visible one");
    let _ = right;
}

#[test]
fn fullscreen_survives_a_workspace_round_trip() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(right);
    assert!(cfg.has(SUSPENDED), "{cfg:?}");
    assert_eq!(rgb(&comp, 1, (10, 10)), BACKGROUND);
    logo(&comp, digit(1));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(right);
    assert_eq!(cfg.size, (800, 600));
    assert!(cfg.has(FULLSCREEN) && cfg.has(ACTIVATED) && !cfg.has(SUSPENDED), "{cfg:?}");
    assert!(a.cfg(left).has(SUSPENDED));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
    assert_focus(&mut a, right);
}

#[test]
fn window_opened_behind_fullscreen_waits_until_fullscreen_ends() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    logo(&comp, k::F);
    let behind = a.open(GREEN);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
    assert!(a.cfg(behind).has(SUSPENDED));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(BLUE));
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    for (i, size) in [(left, (400, 600)), (right, (400, 300)), (behind, (400, 300))] {
        assert!(!a.cfg(i).has(SUSPENDED));
        assert_eq!(a.cfg(i).size, size);
    }
    assert_focus(&mut a, behind);
}

#[test]
fn fullscreen_on_one_output_leaves_the_other_tiled() {
    let comp = Compositor::with(two_outputs());
    let mut a = App::new(&comp);
    let first = a.open(RED);
    logo(&comp, k::L);
    let second = a.open(BLUE);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(second);
    assert!(cfg.has(FULLSCREEN));
    assert_eq!(cfg.size, (640, 480));
    let cfg = a.cfg(first);
    assert!(!cfg.has(SUSPENDED) && !cfg.has(FULLSCREEN));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED));
    assert_eq!(rgb(&comp, 2, (10, 10)), c24(BLUE));
}

#[test]
fn toplevel_states_match_each_situation_for_the_latest_version() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    assert_eq!(a.c.version(a.wins[left].w.toplevel), 7);
    assert_eq!(sorted(&a.cfg(right).states), tiled_states(true));
    assert_eq!(sorted(&a.cfg(left).states), tiled_states(false));
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    let mut suspended = tiled_states(false);
    suspended.push(SUSPENDED);
    assert_eq!(sorted(&a.cfg(right).states), sorted(&suspended));
    assert_eq!(sorted(&a.cfg(left).states), sorted(&suspended));
}

fn old_app(comp: &Compositor, version: u32) -> App {
    let mut c = comp.connect();
    let g = Globals {
        compositor: c.bind_latest("wl_compositor"),
        subcompositor: c.bind_latest("wl_subcompositor"),
        wm_base: c.bind("xdg_wm_base", version),
        shm: Shm::new(&mut c),
    };
    let seat = Seat::new(&mut c);
    App { c, g, seat, wins: vec![] }
}

#[test]
fn older_toplevels_only_get_states_of_their_version() {
    let comp = Compositor::new();
    let mut v1 = old_app(&comp, 1);
    let mut v5 = old_app(&comp, 5);
    let a = v1.open(RED);
    let b = v5.open(BLUE);
    settle(&comp, &mut [&mut v1, &mut v5]);
    assert_eq!(v1.cfg(a).states, Vec::<u32>::new());
    assert_eq!(sorted(&v5.cfg(b).states), sorted(&[ACTIVATED, 5, 6, 7, 8]));
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut v1, &mut v5]);
    assert!(!v5.cfg(b).has(SUSPENDED) && !v5.cfg(b).has(ACTIVATED));
    assert!(!v1.cfg(a).has(SUSPENDED));
    logo(&comp, digit(1));
    settle(&comp, &mut [&mut v1, &mut v5]);
    assert_eq!(sorted(&v5.cfg(b).states), sorted(&[ACTIVATED, 5, 6, 7, 8]));
    assert_eq!(v1.cfg(a).states, vec![]);
}

#[test]
fn edge_bindings_move_the_shared_edge() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    chord(&comp, &[k::META, k::CTRL], k::H);
    chord(&comp, &[k::META, k::SHIFT], k::H);
    chord(&comp, &[k::META, k::SHIFT], k::LEFT);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(right).size, (420, 600));
    assert_eq!(a.cfg(left).size, (380, 600));
    assert_eq!(rgb(&comp, 1, (375, 20)), c24(RED));
    assert_eq!(rgb(&comp, 1, (385, 20)), c24(BLUE));
    chord(&comp, &[k::META, k::SHIFT], k::L);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(right).size, (410, 600));
    chord(&comp, &[k::META, k::CTRL], k::L);
    chord(&comp, &[k::META, k::SHIFT], k::L);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(right).size, (410, 600), "back on the window, nothing lies right of it");
    assert_focus(&mut a, right);
}
#[test]
fn edge_bindings_work_vertically() {
    let comp = Compositor::new();
    let (mut a, top, bottom) = two_windows(&comp);
    chord(&comp, &[k::META, k::CTRL], k::H);
    logo(&comp, k::R);
    chord(&comp, &[k::META, k::SHIFT], k::K);
    chord(&comp, &[k::META, k::SHIFT], k::UP);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(bottom).size, (800, 320));
    assert_eq!(a.cfg(top).size, (800, 280));
    chord(&comp, &[k::META, k::CTRL], k::J);
    comp.tap_key(k::K);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(bottom).size, (800, 320));
    assert_focus(&mut a, bottom);
}
#[test]
fn quit_binding_stops_the_compositor_cleanly() {
    let comp = Compositor::new();
    let (mut a, _, _) = two_windows(&comp);
    a.c.ok();
    chord(&comp, &[k::META, k::SHIFT], 18);
    let deadline = Instant::now() + Duration::from_secs(5);
    while comp.running() {
        assert!(Instant::now() < deadline, "the compositor did not quit");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn many_windows_keep_positive_sizes_and_cover_the_output() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    for i in 0..12 {
        a.open(COLORS[i % 5]);
        if i % 3 == 2 {
            logo(&comp, k::B);
        }
    }
    settle(&comp, &mut [&mut a]);
    let area: i32 = (0..12)
        .map(|i| {
            let (w, h) = a.cfg(i).size;
            assert!(w > 0 && h > 0, "window {i} has size {w}x{h}");
            w * h
        })
        .sum();
    assert_eq!(area, 800 * 600, "tiles cover the output exactly");
}

#[test]
fn unmapping_a_window_retiles_without_it() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    a.unmap(left);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(right).size, (800, 600));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
    let _ = MAGENTA;
}

#[test]
fn every_window_binding_is_harmless_without_windows() {
    let comp = Compositor::with(two_outputs());
    let mut a = App::new(&comp);
    a.c.ok();
    let dirs = [k::H, k::J, k::K, k::L, k::LEFT, k::DOWN, k::UP, k::RIGHT];
    for code in dirs {
        logo(&comp, code);
        chord(&comp, &[k::META, k::SHIFT], code);
        chord(&comp, &[k::META, k::SHIFT], code);
    }
    for code in [k::Q, k::F, k::V, k::N, k::B, k::G, k::TAB, k::C] {
        logo(&comp, code);
    }
    logo(&comp, 19);
    for code in dirs {
        comp.tap_key(code);
        chord(&comp, &[k::SHIFT], code);
    }
    comp.tap_key(k::ESC);
    for n in 0..10 {
        chord(&comp, &[k::META, k::SHIFT], digit(n));
        logo(&comp, digit(n));
    }
    logo(&comp, digit(1));
    logo(&comp, k::H);
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    comp.assert_running();
    assert_eq!(a.cfg(w).size, (800, 600));
    assert_focus(&mut a, w);
}

#[test]
fn every_window_binding_keeps_a_single_window_consistent() {
    let comp = Compositor::with(two_outputs());
    let mut a = App::new(&comp);
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    for code in [k::H, k::J, k::K, k::UP, k::DOWN] {
        logo(&comp, code);
        chord(&comp, &[k::META, k::SHIFT], code);
    }
    for code in [k::V, k::N, k::B, k::G, k::TAB, k::C, k::V, k::N] {
        logo(&comp, code);
    }
    settle(&comp, &mut [&mut a]);
    comp.assert_running();
    assert_eq!(a.cfg(w).size, (800, 600));
    assert_focus(&mut a, w);
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED));
}

#[test]
fn moving_a_fullscreen_window_to_another_workspace_tiles_it_there() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    chord(&comp, &[k::META, k::SHIFT], digit(2));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(left);
    assert_eq!(cfg.size, (800, 600));
    assert!(!cfg.has(SUSPENDED), "{cfg:?}");
    assert_focus(&mut a, left);
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(RED));
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(right);
    assert_eq!(cfg.size, (800, 600));
    assert!(!cfg.has(SUSPENDED));
}

#[test]
fn closing_a_fullscreen_window_reveals_the_tiles() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let first = a.open(RED);
    let second = a.open(GREEN);
    let third = a.open(BLUE);
    logo(&comp, k::K);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    assert!(a.cfg(second).has(FULLSCREEN));
    a.destroy(second);
    settle(&comp, &mut [&mut a]);
    for i in [first, third] {
        let cfg = a.cfg(i);
        assert_eq!(cfg.size, (400, 600));
        assert!(!cfg.has(SUSPENDED));
    }
    assert_focus(&mut a, third);
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(BLUE));
}

fn plain_popup(a: &mut App, parent: usize, color: u32) -> Id {
    let surface = a.g.surface(&mut a.c);
    let xdg_surface = a.c.send(a.g.wm_base, "get_xdg_surface", args![surface]);
    let positioner = a.c.send(a.g.wm_base, "create_positioner", args![]);
    a.c.send(positioner, "set_size", args![100, 100]);
    a.c.send(positioner, "set_anchor_rect", args![50, 50, 1, 1]);
    a.c.send(positioner, "set_anchor", args![5u32]);
    a.c.send(positioner, "set_gravity", args![8u32]);
    let parent = a.wins[parent].w.xdg_surface;
    let popup = a.c.send(xdg_surface, "get_popup", args![parent, positioner]);
    a.c.send(surface, "commit", args![]);
    let serial = a.c.wait(|e| e.is(xdg_surface, "configure")).uint(0);
    a.c.send(xdg_surface, "ack_configure", args![serial]);
    commit_buffer(&mut a.c, &a.g, surface, (100, 100), color);
    a.c.ok();
    popup
}

#[test]
fn popup_of_a_window_on_a_hidden_workspace_is_not_drawn() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    plain_popup(&mut a, w, MAGENTA);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (100, 100)), c24(MAGENTA));
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (100, 100)), BACKGROUND);
    assert_eq!(rgb(&comp, 1, (10, 10)), BACKGROUND);
}

#[test]
fn popup_of_a_window_covered_by_fullscreen_is_not_drawn() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    plain_popup(&mut a, left, MAGENTA);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (100, 100)), c24(MAGENTA));
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    assert!(a.cfg(right).has(FULLSCREEN));
    assert_eq!(rgb(&comp, 1, (100, 100)), c24(BLUE));
}

#[test]
fn popup_of_a_window_hidden_by_fullscreen_is_not_drawn() {
    let comp = Compositor::new();
    let (mut a, left, _) = two_windows(&comp);
    plain_popup(&mut a, left, MAGENTA);
    settle(&comp, &mut [&mut a]);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    assert!(a.cfg(left).has(SUSPENDED));
    assert_eq!(rgb(&comp, 1, (100, 100)), c24(BLUE));
}
#[test]
fn hidden_window_commits_do_not_reach_the_screen() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    recolor(&mut a, w, GREEN);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 10)), BACKGROUND);
    logo(&comp, digit(1));
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(GREEN));
}

#[test]
fn layout_is_applied_after_the_timeout_when_a_window_never_acks() {
    let comp = Compositor::new();
    let mut lazy = App::new(&comp);
    let stuck = lazy.open(RED);
    settle(&comp, &mut [&mut lazy]);
    lazy.wins[stuck].live = false;
    let mut a = App::new(&comp);
    let w = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    lazy.c.ok();
    assert_eq!(lazy.cfg(stuck).size, (400, 600));
    assert_eq!(a.cfg(w).size, (400, 600));
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(RED));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(BLUE));
    assert_eq!(rgb(&comp, 1, (405, 10)), c24(BLUE), "the stale buffer is clipped to its tile");
}

#[test]
fn fullscreen_workspace_of_a_removed_output_is_fullscreen_on_the_remaining_one() {
    let mut comp = Compositor::with(two_outputs());
    let mut a = App::new(&comp);
    let first = a.open(RED);
    logo(&comp, k::L);
    let second = a.open(BLUE);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(second).size, (640, 480));
    comp.remove_output(2);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, first);
    logo(&comp, digit(2));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(second);
    assert_eq!(cfg.size, (800, 600));
    assert!(cfg.has(FULLSCREEN) && !cfg.has(SUSPENDED), "{cfg:?}");
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
    assert_eq!(rgb(&comp, 1, (790, 590)), c24(BLUE));
}

#[test]
fn mode_change_resizes_a_fullscreen_window() {
    let comp = Compositor::new();
    let (mut a, _, right) = two_windows(&comp);
    logo(&comp, k::F);
    settle(&comp, &mut [&mut a]);
    comp.change_output(headless::output_info(1, (1024, 768)));
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(right);
    assert_eq!(cfg.size, (1024, 768));
    assert!(cfg.has(FULLSCREEN));
    assert_eq!(rgb(&comp, 1, (1014, 758)), c24(BLUE));
}

#[test]
fn client_fullscreen_on_another_output_moves_the_window_there() {
    let comp = Compositor::with(two_outputs());
    let mut a = App::new(&comp);
    let first = a.open(RED);
    let second = a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    let output = {
        let names: Vec<(u32, String, u32)> = a.c.globals.iter().filter(|g| g.1 == "wl_output").cloned().collect();
        let ids: Vec<Id> = names.iter().map(|g| a.c.bind_global(g.0, 4)).collect();
        a.c.ok();
        *ids.iter()
            .find(|&&id| a.c.last(id, "name").and_then(|e| e.str(0).map(|s| s == "HEADLESS-2")) == Some(true))
            .unwrap()
    };
    let toplevel = a.wins[second].w.toplevel;
    a.c.send(toplevel, "set_fullscreen", args![output]);
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(second);
    assert_eq!(cfg.size, (640, 480));
    assert!(cfg.has(FULLSCREEN) && cfg.has(ACTIVATED));
    assert_eq!(a.cfg(first).size, (800, 600));
    assert_eq!(rgb(&comp, 2, (630, 470)), c24(BLUE));
    assert_eq!(rgb(&comp, 1, (790, 10)), c24(RED));
    a.c.send(toplevel, "unset_fullscreen", args![]);
    settle(&comp, &mut [&mut a]);
    let cfg = a.cfg(second);
    assert!(!cfg.has(FULLSCREEN) && !cfg.has(SUSPENDED), "{cfg:?}");
}

fn start_pick(comp: &Compositor, frame_at: (i32, i32)) -> std::thread::JoinHandle<String> {
    let socket = comp.socket.clone();
    let picker = std::thread::spawn(move || {
        let args = ["pick", "output", "toplevel", "workspace", "region"].map(String::from);
        server::request(&socket, &args).unwrap().unwrap_or_default()
    });
    let frame = headless::theme().border_focused & 0xffffff;
    let deadline = Instant::now() + Duration::from_secs(5);
    while rgb(comp, 1, frame_at) != frame {
        assert!(Instant::now() < deadline, "pick mode shows the focus frame");
        std::thread::sleep(Duration::from_millis(20));
    }
    picker
}

fn press(comp: &Compositor, code: u32) {
    comp.inputs(vec![key(code, true), key(code, false)]);
}

#[test]
fn picking_a_window_answers_with_its_foreign_toplevel_identifier() {
    let comp = Compositor::new();
    let (mut a, _, _) = two_windows(&comp);
    let list = a.c.bind("ext_foreign_toplevel_list_v1", 1);
    a.c.roundtrip();
    let mut ids: Vec<String> =
        a.c.find(list, "toplevel")
            .iter()
            .filter_map(|e| e.obj(0))
            .filter_map(|h| a.c.last(h, "identifier").and_then(|e| e.str(0)).map(String::from))
            .collect();
    ids.retain(|id| id.parse::<u64>().is_ok());
    ids.sort_by_key(|id| id.parse::<u64>().unwrap());
    let picker = start_pick(&comp, (600, 1));
    press(&comp, k::LEFT);
    press(&comp, k::ENTER);
    assert_eq!(picker.join().unwrap(), format!("toplevel:{}\n", ids[0]));
    settle(&comp, &mut [&mut a]);
    assert_ne!(rgb(&comp, 1, (200, 1)), headless::theme().border_focused & 0xffffff, "the frame is gone");
}

#[test]
fn shift_tab_switches_the_picker_backwards_to_outputs() {
    let mut comp = Compositor::with(Options { outputs: vec![], settings: DESK, ..Default::default() });
    comp.add_output_info(named(1, (800, 600), "DP-1", "left"));
    comp.add_output_info(named(2, (800, 600), "DP-2", "right"));
    let mut a = App::new(&comp);
    a.open(RED);
    settle(&comp, &mut [&mut a]);
    let picker = start_pick(&comp, (400, 1));
    chord(&comp, &[k::SHIFT], k::TAB);
    press(&comp, k::RIGHT);
    press(&comp, k::ENTER);
    assert_eq!(picker.join().unwrap(), "output:DP-2\n");
}

#[test]
fn escape_cancels_the_picker_without_an_answer() {
    let comp = Compositor::new();
    let (mut a, _, right) = two_windows(&comp);
    let picker = start_pick(&comp, (600, 1));
    press(&comp, k::ESC);
    assert_eq!(picker.join().unwrap(), "");
    press(&comp, k::LEFT);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
}

#[test]
fn clicking_a_window_picks_it() {
    let comp = Compositor::new();
    let (mut a, left, _) = two_windows(&comp);
    let picker = start_pick(&comp, (600, 1));
    comp.inputs(vec![motion(1, 100.0, 300.0), button(BTN_LEFT, true), button(BTN_LEFT, false)]);
    assert!(picker.join().unwrap().starts_with("toplevel:"));
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, left);
    let buttons = a.c.find(a.seat.pointer, "button").len();
    assert_eq!(buttons, 0, "the click went to the picker, not the window");
}

#[test]
fn a_picker_that_goes_away_ends_pick_mode() {
    let comp = Compositor::new();
    let (mut a, _, right) = two_windows(&comp);
    let mut stream = std::os::unix::net::UnixStream::connect(comp.socket.with_extension("control")).unwrap();
    std::io::Write::write_all(&mut stream, b"pick").unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let frame = headless::theme().border_focused & 0xffffff;
    let deadline = Instant::now() + Duration::from_secs(5);
    while rgb(&comp, 1, (600, 1)) != frame {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(stream);
    settle(&comp, &mut [&mut a]);
    assert_ne!(rgb(&comp, 1, (600, 1)), frame);
    press(&comp, k::LEFT);
    settle(&comp, &mut [&mut a]);
    assert_focus(&mut a, right);
}

fn start_point_pick(comp: &Compositor, a: &mut App) -> std::os::unix::net::UnixStream {
    use std::io::Write;
    let mut stream = std::os::unix::net::UnixStream::connect(comp.socket.with_extension("control")).unwrap();
    stream.write_all(b"pick\0point").unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    settle(comp, &mut [&mut *a]);
    settle(comp, &mut [&mut *a]);
    stream
}

fn reply(mut stream: std::os::unix::net::UnixStream) -> String {
    let mut reply = String::new();
    std::io::Read::read_to_string(&mut stream, &mut reply).unwrap();
    reply.trim_start_matches(['+', '-']).into()
}

#[test]
fn picking_a_point_answers_where_the_pointer_clicked() {
    let comp = Compositor::new();
    let (mut a, _, _) = two_windows(&comp);
    let stream = start_point_pick(&comp, &mut a);
    comp.inputs(vec![motion(1, 100.5, 300.0), button(BTN_LEFT, true), button(BTN_LEFT, false)]);
    assert_eq!(reply(stream), "point:100,300\n");
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.c.find(a.seat.pointer, "button").len(), 0, "the click went to the picker, not the window");
}

#[test]
fn picking_a_point_shows_no_frame_and_enter_takes_the_pointer_position() {
    let comp = Compositor::new();
    let (mut a, _, _) = two_windows(&comp);
    comp.inputs(vec![motion(1, 700.0, 200.0)]);
    let stream = start_point_pick(&comp, &mut a);
    assert_ne!(rgb(&comp, 1, (600, 1)), headless::theme().border_focused & 0xffffff);
    press(&comp, k::TAB);
    press(&comp, k::ENTER);
    assert_eq!(reply(stream), "point:700,200\n");
}

#[test]
fn picking_a_workspace_answers_with_its_window_list_entry() {
    let comp = Compositor::new();
    let (mut a, _, _) = two_windows(&comp);
    let picker = start_pick(&comp, (600, 1));
    press(&comp, k::TAB);
    logo(&comp, 4);
    settle(&comp, &mut [&mut a]);
    logo(&comp, k::ENTER);
    assert_eq!(picker.join().unwrap(), "workspace:3\n");
}

#[test]
fn dragging_in_the_picker_answers_with_the_region() {
    let comp = Compositor::new();
    let (mut a, _, _) = two_windows(&comp);
    let picker = start_pick(&comp, (600, 1));
    comp.inputs(vec![
        motion(1, 100.0, 100.0),
        button(BTN_LEFT, true),
        motion(1, 200.0, 180.0),
        motion(1, 300.0, 250.0),
        button(BTN_LEFT, false),
    ]);
    assert_eq!(picker.join().unwrap(), "region:100,100,200,150\n");
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.c.find(a.seat.pointer, "button").len(), 0, "the drag went to the picker, not the window");
}

#[test]
fn dragging_an_edge_with_the_modifier_held_resizes_both_windows() {
    let comp = Compositor::new();
    let (mut a, left, right) = two_windows(&comp);
    comp.inputs(vec![key(k::META, true), motion(1, 397.0, 300.0), button(BTN_LEFT, true), motion(1, 497.0, 300.0)]);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(left).size, (400, 600), "nothing is resized during the drag");
    comp.inputs(vec![button(BTN_LEFT, false), key(k::META, false)]);
    settle(&comp, &mut [&mut a]);
    assert_eq!((a.cfg(left).size, a.cfg(right).size), ((500, 600), (300, 600)));
    assert_eq!(a.c.find(a.seat.pointer, "button").len(), 0);
}

#[test]
fn closing_the_lid_moves_everything_to_the_other_output() {
    let mut comp = Compositor::with(Options { outputs: vec![], ..Default::default() });
    comp.add_output_info(named(1, (800, 600), "eDP-1", "panel"));
    let state = |comp: &Compositor| comp.command(&["outputs"]).unwrap();
    comp.input(InputEvent::Lid { closed: true });
    assert!(!state(&comp).contains("disabled"), "the only output stays on");
    comp.add_output_info(named(2, (640, 480), "DP-1", "monitor"));
    let lines = state(&comp);
    assert!(lines.lines().next().unwrap().ends_with("disabled"), "{lines}");
    let mut a = App::new(&comp);
    let w = a.open(RED);
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(w).size, (640, 480));
    comp.input(InputEvent::Lid { closed: false });
    assert!(!state(&comp).contains("disabled"));
    comp.input(InputEvent::Lid { closed: true });
    comp.remove_output(2);
    assert!(!state(&comp).contains("disabled"), "unplugging the monitor brings the panel back");
    settle(&comp, &mut [&mut a]);
    assert_eq!(a.cfg(w).size, (800, 600));
}

#[test]
fn closing_the_lid_keeps_a_panel_that_is_mirrored() {
    let mut comp = Compositor::with(Options { outputs: vec![], settings: DESK, ..Default::default() });
    comp.add_output_info(named(1, (800, 600), "eDP-1", "panel"));
    comp.add_output_info(named(2, (800, 600), "HDMI-A-1", "projector"));
    comp.input(InputEvent::Lid { closed: true });
    let state = comp.command(&["outputs"]).unwrap();
    assert!(!state.contains("disabled") && state.contains("mirrors eDP-1"), "{state}");
}

#[test]
fn a_gpu_reset_restores_every_window_without_their_help() {
    let mut comp = Compositor::with(Options { outputs: vec![], settings: DESK, ..Default::default() });
    comp.add_output_info(named(1, (800, 600), "eDP-1", "panel"));
    comp.add_output_info(named(2, (800, 600), "HDMI-A-1", "projector"));
    let mut a = App::new(&comp);
    let first = a.open(RED);
    a.open(BLUE);
    settle(&comp, &mut [&mut a]);
    logo(&comp, 44);
    settle(&comp, &mut [&mut a]);
    let colors = |comp: &Compositor, o| (rgb(comp, o, (10, 10)), rgb(comp, o, (790, 10)));
    let before = colors(&comp, 1);
    assert_eq!(before, (c24(RED), c24(BLUE)));
    for _ in 0..3 {
        let after = comp.presented();
        comp.inject(backend::Event::GpuLost);
        comp.wait_presented(after);
        settle(&comp, &mut [&mut a]);
        assert_eq!((colors(&comp, 1), colors(&comp, 2)), (before, before));
    }
    recolor(&mut a, first, BLUE);
    settle(&comp, &mut [&mut a]);
    assert_eq!(rgb(&comp, 1, (10, 10)), c24(BLUE));
    comp.alive_and_serving();
}
