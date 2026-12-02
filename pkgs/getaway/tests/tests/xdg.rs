use getaway_tests::*;
use std::time::Duration;

const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;

const MAXIMIZED: u32 = 1;
const FULLSCREEN: u32 = 2;
const ACTIVATED: u32 = 4;
const TILED: [u32; 4] = [5, 6, 7, 8];
const SUSPENDED: u32 = 9;
const CONSTRAINED: [u32; 4] = [10, 11, 12, 13];

const NONE: u32 = 0;
const TOP: u32 = 1;
const BOTTOM: u32 = 2;
const LEFT: u32 = 3;
const RIGHT: u32 = 4;
const TOP_LEFT: u32 = 5;
const BOTTOM_RIGHT: u32 = 8;

const SLIDE_X: u32 = 1;
const SLIDE_Y: u32 = 2;
const FLIP_X: u32 = 4;
const FLIP_Y: u32 = 8;
const RESIZE_X: u32 = 16;
const RESIZE_Y: u32 = 32;

fn rgb(comp: &Compositor, output: u32, at: (i32, i32)) -> u32 {
    comp.pixel(output, at) & 0xffffff
}

fn sync(c: &mut Client) {
    c.ok();
    c.ok();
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

#[derive(Debug, Clone)]
struct Cfg {
    serial: u32,
    size: (i32, i32),
    states: Vec<u32>,
    bounds: Option<(i32, i32)>,
}

impl Cfg {
    fn has(&self, state: u32) -> bool {
        self.states.contains(&state)
    }
}

fn configures(c: &Client, w: &Window) -> Vec<Cfg> {
    let (mut size, mut states, mut bounds) = ((0, 0), vec![], None);
    let mut out = vec![];
    for e in &c.events {
        if e.is(w.toplevel, "configure") {
            size = (e.int(0), e.int(1));
            states = e.words(2);
        } else if e.is(w.toplevel, "configure_bounds") {
            bounds = Some((e.int(0), e.int(1)));
        } else if e.is(w.xdg_surface, "configure") {
            out.push(Cfg { serial: e.uint(0), size, states: std::mem::take(&mut states), bounds: bounds.take() });
            size = (0, 0);
        }
    }
    out
}

fn last_cfg(c: &mut Client, w: &Window) -> Cfg {
    sync(c);
    configures(c, w).pop().expect("a configure was sent")
}

fn wait_cfg(c: &mut Client, w: &Window, f: impl Fn(&Cfg) -> bool) -> Cfg {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        c.ok();
        if let Some(cfg) = configures(c, w).into_iter().rev().find(|cfg| f(cfg)) {
            return cfg;
        }
        assert!(std::time::Instant::now() < deadline, "no matching configure: {:?}", configures(c, w));
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn commit_buffer(c: &mut Client, g: &Globals, surface: Id, size: (i32, i32), color: u32) {
    let buffer = g.shm.buffer(c, size, color);
    c.send(surface, "attach", args![buffer, 0, 0]);
    c.send(surface, "damage_buffer", args![0, 0, size.0, size.1]);
    c.send(surface, "commit", args![]);
}

fn respond(c: &mut Client, g: &Globals, w: &Window, color: u32) -> Cfg {
    let cfg = last_cfg(c, w);
    c.send(w.xdg_surface, "ack_configure", args![cfg.serial]);
    let size = if cfg.size.0 == 0 || cfg.size.1 == 0 { (100, 100) } else { cfg.size };
    commit_buffer(c, g, w.surface, size, color);
    cfg
}

fn unmap(c: &mut Client, surface: Id) {
    c.send(surface, "attach", args![None::<Id>, 0, 0]);
    c.send(surface, "commit", args![]);
}

fn destroy_window(c: &mut Client, w: &Window) {
    c.send(w.toplevel, "destroy", args![]);
    c.send(w.xdg_surface, "destroy", args![]);
    c.send(w.surface, "destroy", args![]);
}

fn expect_one_of(c: &mut Client, allowed: &[(Id, &str, &str)]) {
    let _ = c.try_roundtrip();
    let error = c.error.clone().expect("expected a protocol error, got none");
    let ok =
        allowed.iter().any(|&(obj, interface, code)| error.object == obj && error.code == c.value(interface, code));
    assert!(ok, "unexpected error {error:?}, wanted one of {allowed:?}");
}

fn bind_outputs(c: &mut Client) -> Vec<(Id, String)> {
    let all: Vec<(u32, String, u32)> = c.globals.iter().filter(|g| g.1 == "wl_output").cloned().collect();
    let saved = c.globals.clone();
    let mut ids = vec![];
    for global in all {
        c.globals = vec![global.clone()];
        ids.push(c.bind("wl_output", global.2.min(4)));
    }
    c.globals = saved;
    c.ok();
    ids.into_iter().map(|id| (id, c.last(id, "name").expect("wl_output.name").str(0).unwrap().to_owned())).collect()
}

fn output_named(outputs: &[(Id, String)], name: &str) -> Id {
    outputs.iter().find(|o| o.1 == name).unwrap_or_else(|| panic!("no output {name}")).0
}

#[derive(Clone, Copy)]
struct Pos {
    size: (i32, i32),
    rect: (i32, i32, i32, i32),
    anchor: u32,
    gravity: u32,
    adjust: u32,
    offset: (i32, i32),
    reactive: bool,
}

impl Default for Pos {
    fn default() -> Self {
        Pos {
            size: (100, 50),
            rect: (0, 0, 1, 1),
            anchor: NONE,
            gravity: NONE,
            adjust: 0,
            offset: (0, 0),
            reactive: false,
        }
    }
}

fn positioner(c: &mut Client, g: &Globals, p: Pos) -> Id {
    let positioner = c.send(g.wm_base, "create_positioner", args![]);
    c.send(positioner, "set_size", args![p.size.0, p.size.1]);
    c.send(positioner, "set_anchor_rect", args![p.rect.0, p.rect.1, p.rect.2, p.rect.3]);
    c.send(positioner, "set_anchor", args![p.anchor]);
    c.send(positioner, "set_gravity", args![p.gravity]);
    c.send(positioner, "set_constraint_adjustment", args![p.adjust]);
    c.send(positioner, "set_offset", args![p.offset.0, p.offset.1]);
    if p.reactive {
        c.send(positioner, "set_reactive", args![]);
    }
    positioner
}

struct Popup {
    surface: Id,
    xdg_surface: Id,
    popup: Id,
}

impl Popup {
    fn new(c: &mut Client, g: &Globals, parent: Option<Id>, p: Pos) -> Popup {
        let surface = g.surface(c);
        let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
        let positioner = positioner(c, g, p);
        let popup = c.send(xdg_surface, "get_popup", args![parent, positioner]);
        Popup { surface, xdg_surface, popup }
    }

    fn configure(&self, c: &mut Client) -> (u32, (i32, i32, i32, i32)) {
        let xdg_surface = self.xdg_surface;
        let i = c.try_wait(|e| e.is(xdg_surface, "configure")).unwrap_or_else(|| panic!("no configure: {:?}", c.error));
        let serial = c.events[i].uint(0);
        let e = c.events[..i].iter().rev().find(|e| e.is(self.popup, "configure")).expect("xdg_popup.configure");
        (serial, (e.int(0), e.int(1), e.int(2), e.int(3)))
    }

    fn rects(&self, c: &Client) -> Vec<(i32, i32, i32, i32)> {
        c.find(self.popup, "configure").iter().map(|e| (e.int(0), e.int(1), e.int(2), e.int(3))).collect()
    }

    fn map(&self, c: &mut Client, g: &Globals, color: u32) -> (i32, i32, i32, i32) {
        let (serial, rect) = self.configure(c);
        c.send(self.xdg_surface, "ack_configure", args![serial]);
        let buffer = g.shm.buffer(c, (rect.2, rect.3), color);
        c.send(self.surface, "attach", args![buffer, 0, 0]);
        c.send(self.surface, "damage_buffer", args![0, 0, rect.2, rect.3]);
        let frame = c.send(self.surface, "frame", args![]);
        c.send(self.surface, "commit", args![]);
        c.wait(|e| e.is(frame, "done"));
        rect
    }

    fn destroy(&self, c: &mut Client) {
        c.send(self.popup, "destroy", args![]);
        c.send(self.xdg_surface, "destroy", args![]);
        c.send(self.surface, "destroy", args![]);
    }
}

fn place(c: &mut Client, g: &Globals, parent: &Window, p: Pos) -> (i32, i32, i32, i32) {
    let popup = Popup::new(c, g, Some(parent.xdg_surface), p);
    c.send(popup.surface, "commit", args![]);
    let (_, rect) = popup.configure(c);
    popup.destroy(c);
    c.ok();
    rect
}

fn button_serial(c: &Client, seat: &Seat) -> u32 {
    c.find(seat.pointer, "button").iter().rev().find(|e| e.uint(3) == 1).expect("a button press").uint(0)
}

#[test]
fn initial_commit_is_answered_with_a_tiled_activated_configure() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    let cfg = last_cfg(&mut c, &w);
    assert_eq!(cfg.size, (800, 600));
    assert!(cfg.has(ACTIVATED));
    assert!(TILED.iter().chain(&CONSTRAINED).all(|&s| cfg.has(s)), "{cfg:?}");
    assert!(!cfg.has(FULLSCREEN) && !cfg.has(SUSPENDED) && !cfg.has(MAXIMIZED));
    assert_eq!(cfg.bounds, Some((800, 600)));
    let caps = c.last(w.toplevel, "wm_capabilities").expect("wm_capabilities").words(0);
    assert!(caps.contains(&3), "fullscreen is supported: {caps:?}");
    let caps_at = c.events.iter().position(|e| e.is(w.toplevel, "wm_capabilities")).unwrap();
    let configure_at = c.events.iter().position(|e| e.is(w.xdg_surface, "configure")).unwrap();
    assert!(caps_at < configure_at);
}

#[test]
fn no_configure_before_the_initial_commit() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let surface = g.surface(&mut c);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    let toplevel = c.send(xdg_surface, "get_toplevel", args![]);
    c.send(toplevel, "set_title", args!["untitled"]);
    sync(&mut c);
    assert_eq!(c.count(xdg_surface, "configure"), 0);
    c.send(surface, "commit", args![]);
    c.wait(|e| e.is(xdg_surface, "configure"));
}

#[test]
fn toplevel_states_and_events_are_gated_by_version() {
    let comp = Compositor::new();
    for version in [1, 2, 3, 4, 5, 6, 7] {
        let mut c = comp.connect();
        let g = Globals {
            compositor: c.bind_latest("wl_compositor"),
            subcompositor: c.bind_latest("wl_subcompositor"),
            wm_base: c.bind("xdg_wm_base", version),
            shm: Shm::new(&mut c),
        };
        let w = Window::unmapped(&mut c, &g);
        let cfg = last_cfg(&mut c, &w);
        let since = |s: u32| match s {
            5..=8 => 2,
            9 => 6,
            10..=13 => 7,
            _ => 1,
        };
        assert!(cfg.states.iter().all(|&s| since(s) <= version), "v{version}: {cfg:?}");
        assert!(cfg.has(ACTIVATED), "v{version}: {cfg:?}");
        assert_eq!(cfg.has(TILED[0]), version >= 2, "v{version}: {cfg:?}");
        assert_eq!(cfg.has(CONSTRAINED[0]), version >= 7, "v{version}: {cfg:?}");
        assert_eq!(cfg.bounds.is_some(), version >= 4, "v{version}");
        assert_eq!(c.count(w.toplevel, "wm_capabilities") > 0, version >= 5, "v{version}");
    }
}

#[test]
fn buffer_before_the_first_ack_is_unconfigured_buffer() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    c.ok();
    commit_buffer(&mut c, &g, w.surface, (100, 100), RED);
    c.expect_error(w.xdg_surface, "xdg_surface", "error.unconfigured_buffer");
    comp.alive_and_serving();
}

#[test]
fn buffer_on_the_initial_commit_is_unconfigured_buffer() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let surface = g.surface(&mut c);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    c.send(xdg_surface, "get_toplevel", args![]);
    commit_buffer(&mut c, &g, surface, (100, 100), RED);
    c.expect_error(xdg_surface, "xdg_surface", "error.unconfigured_buffer");
    comp.alive_and_serving();
}

#[test]
fn acking_an_unknown_serial_is_invalid_serial() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    let cfg = last_cfg(&mut c, &w);
    c.send(w.xdg_surface, "ack_configure", args![cfg.serial.wrapping_add(1000)]);
    c.expect_error(w.xdg_surface, "xdg_surface", "error.invalid_serial");
    comp.alive_and_serving();
}

#[test]
fn acking_an_older_serial_after_a_newer_one_is_invalid_serial() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    let first = last_cfg(&mut c, &w);
    c.send(w.toplevel, "set_fullscreen", args![None::<Id>]);
    let second = wait_cfg(&mut c, &w, |cfg| cfg.serial != first.serial);
    c.send(w.xdg_surface, "ack_configure", args![second.serial]);
    c.ok();
    c.send(w.xdg_surface, "ack_configure", args![first.serial]);
    c.expect_error(w.xdg_surface, "xdg_surface", "error.invalid_serial");
    comp.alive_and_serving();
}

#[test]
fn acking_the_newest_configure_skips_older_ones() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    let first = last_cfg(&mut c, &w);
    c.send(w.toplevel, "set_fullscreen", args![None::<Id>]);
    let second = wait_cfg(&mut c, &w, |cfg| cfg.serial != first.serial);
    assert!(second.has(FULLSCREEN));
    c.send(w.xdg_surface, "ack_configure", args![second.serial]);
    commit_buffer(&mut c, &g, w.surface, second.size, RED);
    c.ok();
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 10)), RED & 0xffffff);
}

#[test]
fn ack_configure_without_role_is_not_constructed() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let surface = g.surface(&mut c);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    c.send(xdg_surface, "ack_configure", args![1u32]);
    c.expect_error(xdg_surface, "xdg_surface", "error.not_constructed");
    comp.alive_and_serving();
}

#[test]
fn serial_from_before_unmap_is_invalid_after_unmap() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let old = last_cfg(&mut c, &w);
    unmap(&mut c, w.surface);
    c.send(w.surface, "commit", args![]);
    wait_cfg(&mut c, &w, |cfg| cfg.serial != old.serial);
    c.send(w.xdg_surface, "ack_configure", args![old.serial]);
    c.expect_error(w.xdg_surface, "xdg_surface", "error.invalid_serial");
}

#[test]
fn second_xdg_surface_for_a_surface_is_an_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let surface = g.surface(&mut c);
    let first = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    let second = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    c.send(first, "get_toplevel", args![]);
    expect_one_of(
        &mut c,
        &[
            (g.wm_base, "xdg_wm_base", "error.role"),
            (second, "xdg_surface", "error.already_constructed"),
            (g.wm_base, "xdg_wm_base", "error.invalid_surface_state"),
        ],
    );
    comp.alive_and_serving();
}

#[test]
fn second_window_splits_the_output_and_takes_activation() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    assert_eq!(a.size, (800, 600));
    let b = Window::new(&mut c, &g, BLUE);
    assert_eq!(b.size, (400, 600));
    let cfg = last_cfg(&mut c, &b);
    assert!(cfg.has(ACTIVATED));
    let cfg = last_cfg(&mut c, &a);
    assert_eq!(cfg.size, (400, 600));
    assert!(!cfg.has(ACTIVATED), "{cfg:?}");
    assert!(TILED.iter().all(|&s| cfg.has(s)));
}

#[test]
fn tiled_windows_are_shown_side_by_side() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    let _ = b;
    respond(&mut c, &g, &a, RED);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (100, 100)), 0xff0000);
    assert_eq!(rgb(&comp, 1, (700, 100)), 0x0000ff);
    assert_eq!(rgb(&comp, 1, (399, 500)), 0xff0000);
    assert_eq!(rgb(&comp, 1, (400, 500)), 0x0000ff);
}

#[test]
fn oversized_buffer_is_clipped_to_its_tile() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::unmapped(&mut c, &g);
    let cfg = last_cfg(&mut c, &b);
    c.send(b.xdg_surface, "ack_configure", args![cfg.serial]);
    commit_buffer(&mut c, &g, b.surface, (800, 600), BLUE);
    respond(&mut c, &g, &a, RED);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (100, 100)), 0xff0000);
    assert_eq!(rgb(&comp, 1, (700, 100)), 0x0000ff);
}

#[test]
fn unmapping_returns_the_space_and_remapping_starts_over() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    let before = last_cfg(&mut c, &b);
    unmap(&mut c, b.surface);
    wait_cfg(&mut c, &a, |cfg| cfg.size == (800, 600) && cfg.has(ACTIVATED));
    sync(&mut c);
    assert_eq!(configures(&c, &b).last().unwrap().serial, before.serial, "no configure for an unmapped toplevel");
    c.send(b.surface, "commit", args![]);
    let fresh = wait_cfg(&mut c, &b, |cfg| cfg.serial != before.serial);
    assert_eq!(fresh.size, (400, 600));
    c.send(b.xdg_surface, "ack_configure", args![fresh.serial]);
    commit_buffer(&mut c, &g, b.surface, fresh.size, BLUE);
    c.ok();
}

#[test]
fn buffer_after_unmap_without_new_initial_commit_is_unconfigured_buffer() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    unmap(&mut c, w.surface);
    c.ok();
    commit_buffer(&mut c, &g, w.surface, (800, 600), RED);
    c.expect_error(w.xdg_surface, "xdg_surface", "error.unconfigured_buffer");
    comp.alive_and_serving();
}

#[test]
fn destroying_a_toplevel_returns_its_space() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    destroy_window(&mut c, &b);
    let cfg = wait_cfg(&mut c, &a, |cfg| cfg.size == (800, 600));
    assert!(cfg.has(ACTIVATED));
    respond(&mut c, &g, &a, RED);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (700, 100)), 0xff0000);
}

#[test]
fn client_disconnect_returns_its_space() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    {
        let mut d = comp.connect();
        let gd = Globals::new(&mut d);
        Window::new(&mut d, &gd, BLUE);
    }
    let cfg = wait_cfg(&mut c, &a, |cfg| cfg.size == (800, 600) && cfg.has(ACTIVATED));
    assert!(cfg.has(ACTIVATED));
}

#[test]
fn hovering_or_clicking_a_window_activates_it_and_gives_keyboard_focus() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(b.surface));
    comp.click(1, (100.0, 100.0));
    wait_cfg(&mut c, &a, |cfg| cfg.has(ACTIVATED));
    let cfg = wait_cfg(&mut c, &b, |cfg| !cfg.has(ACTIVATED));
    assert!(!cfg.has(ACTIVATED));
    assert_eq!(last_cfg(&mut c, &b).has(ACTIVATED), false);
    assert_eq!(seat.keyboard_focus(&c), Some(a.surface));
    assert_eq!(seat.pointer_focus(&c), Some(a.surface));
}

#[test]
fn fullscreen_covers_the_output_and_reverts_to_tiling() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    respond(&mut c, &g, &a, RED);
    c.send(b.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &b, |cfg| cfg.has(FULLSCREEN));
    assert_eq!(cfg.size, (800, 600));
    assert!(!cfg.has(TILED[0]), "{cfg:?}");
    assert!(cfg.has(ACTIVATED));
    respond(&mut c, &g, &b, BLUE);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (100, 100)), 0x0000ff);
    c.send(b.toplevel, "unset_fullscreen", args![]);
    let cfg = wait_cfg(&mut c, &b, |cfg| !cfg.has(FULLSCREEN));
    assert_eq!(cfg.size, (400, 600));
    assert!(cfg.has(TILED[0]));
    respond(&mut c, &g, &b, BLUE);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (100, 100)), 0xff0000);
}

#[test]
fn fullscreen_requested_before_mapping_is_in_the_first_configure() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    Window::new(&mut c, &g, RED);
    let surface = g.surface(&mut c);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    let toplevel = c.send(xdg_surface, "get_toplevel", args![]);
    c.send(toplevel, "set_fullscreen", args![None::<Id>]);
    c.send(surface, "commit", args![]);
    let w = Window { surface, xdg_surface, toplevel, size: (0, 0) };
    let cfgs = {
        wait_cfg(&mut c, &w, |_| true);
        configures(&c, &w)
    };
    assert!(cfgs[0].has(FULLSCREEN), "{cfgs:?}");
    assert_eq!(cfgs[0].size, (800, 600));
}

#[test]
fn fullscreen_on_a_requested_output_uses_that_output() {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let outputs = bind_outputs(&mut c);
    let second = output_named(&outputs, "HEADLESS-2");
    let w = Window::new(&mut c, &g, GREEN);
    assert_eq!(w.size, (800, 600));
    c.send(w.toplevel, "set_fullscreen", args![second]);
    let cfg = wait_cfg(&mut c, &w, |cfg| cfg.has(FULLSCREEN));
    assert_eq!(cfg.size, (640, 480));
    respond(&mut c, &g, &w, GREEN);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 2, (10, 10)), 0x00ff00);
    assert_eq!(rgb(&comp, 2, (630, 470)), 0x00ff00);
}

#[test]
fn windows_covered_by_fullscreen_are_suspended_and_resumed() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    c.send(b.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &a, |cfg| cfg.has(SUSPENDED));
    assert!(!cfg.has(ACTIVATED));
    c.send(b.toplevel, "unset_fullscreen", args![]);
    wait_cfg(&mut c, &a, |cfg| !cfg.has(SUSPENDED));
}

#[test]
fn ignored_window_management_requests_are_harmless() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    comp.inputs(vec![motion(1, 100.0, 100.0), button(BTN_LEFT, true)]);
    sync(&mut c);
    let serial = button_serial(&c, &seat);
    c.send(w.toplevel, "move", args![seat.seat, serial]);
    c.send(w.toplevel, "resize", args![seat.seat, serial, 10u32]);
    c.send(w.toplevel, "show_window_menu", args![seat.seat, serial, 5, 5]);
    c.send(w.toplevel, "set_min_size", args![10, 10]);
    c.send(w.toplevel, "set_max_size", args![0, 0]);
    c.send(w.toplevel, "set_minimized", args![]);
    c.send(w.toplevel, "set_title", args!["title"]);
    c.send(w.toplevel, "set_app_id", args!["org.example.test"]);
    c.send(w.surface, "commit", args![]);
    comp.input(button(BTN_LEFT, false));
    c.ok();
    comp.alive_and_serving();
}

#[test]
fn set_maximized_is_answered_with_a_configure() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let before = configures(&c, &w).len();
    c.send(w.toplevel, "set_maximized", args![]);
    sync(&mut c);
    assert!(configures(&c, &w).len() > before, "set_maximized must be answered by a configure");
}

#[test]
fn unset_maximized_is_answered_with_a_configure() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let before = configures(&c, &w).len();
    c.send(w.toplevel, "unset_maximized", args![]);
    sync(&mut c);
    assert!(configures(&c, &w).len() > before, "unset_maximized must be answered by a configure");
}

#[test]
fn min_size_larger_than_max_size_is_invalid_size() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    c.send(w.toplevel, "set_min_size", args![300, 300]);
    c.send(w.toplevel, "set_max_size", args![200, 200]);
    c.send(w.surface, "commit", args![]);
    c.expect_error(w.toplevel, "xdg_toplevel", "error.invalid_size");
    comp.alive_and_serving();
}

#[test]
fn negative_min_size_is_invalid_size() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    c.send(w.toplevel, "set_min_size", args![-1, 10]);
    c.send(w.surface, "commit", args![]);
    c.expect_error(w.toplevel, "xdg_toplevel", "error.invalid_size");
    comp.alive_and_serving();
}

#[test]
fn resize_with_an_invalid_edge_is_invalid_resize_edge() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    comp.inputs(vec![motion(1, 100.0, 100.0), button(BTN_LEFT, true)]);
    sync(&mut c);
    let serial = button_serial(&c, &seat);
    c.send(w.toplevel, "resize", args![seat.seat, serial, 11u32]);
    c.expect_error(w.toplevel, "xdg_toplevel", "error.invalid_resize_edge");
    comp.input(button(BTN_LEFT, false));
    comp.alive_and_serving();
}

#[test]
fn set_parent_to_itself_is_invalid_parent() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    c.send(w.toplevel, "set_parent", args![w.toplevel]);
    c.expect_error(w.toplevel, "xdg_toplevel", "error.invalid_parent");
    comp.alive_and_serving();
}

#[test]
fn set_parent_cycle_is_invalid_parent() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    c.send(a.toplevel, "set_parent", args![b.toplevel]);
    c.send(a.toplevel, "set_parent", args![None::<Id>]);
    c.send(a.toplevel, "set_parent", args![b.toplevel]);
    c.ok();
    c.send(b.toplevel, "set_parent", args![a.toplevel]);
    c.expect_error(b.toplevel, "xdg_toplevel", "error.invalid_parent");
    comp.alive_and_serving();
}

#[test]
fn parent_destroyed_before_child_is_fine() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    c.send(b.toplevel, "set_parent", args![a.toplevel]);
    c.ok();
    destroy_window(&mut c, &a);
    c.ok();
    c.send(b.toplevel, "set_title", args!["orphan"]);
    wait_cfg(&mut c, &b, |cfg| cfg.size == (800, 600));
}

#[test]
fn zero_window_geometry_is_invalid_size() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    c.send(w.xdg_surface, "set_window_geometry", args![0, 0, 0, 10]);
    c.expect_error(w.xdg_surface, "xdg_surface", "error.invalid_size");
    comp.alive_and_serving();
}

#[test]
fn window_geometry_offsets_the_surface_in_its_tile() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    let cfg = last_cfg(&mut c, &w);
    c.send(w.xdg_surface, "ack_configure", args![cfg.serial]);
    c.send(w.xdg_surface, "set_window_geometry", args![50, 50, 700, 500]);
    commit_buffer(&mut c, &g, w.surface, (800, 600), RED);
    let shm = g.shm.buffer(&mut c, (50, 600), BLUE);
    let sub = g.surface(&mut c);
    let subsurface = c.send(g.subcompositor, "get_subsurface", args![sub, w.surface]);
    c.send(subsurface, "set_position", args![0, 0]);
    c.send(sub, "attach", args![shm, 0, 0]);
    c.send(sub, "commit", args![]);
    c.send(w.surface, "commit", args![]);
    c.ok();
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 10)), 0xff0000, "surface pixel (60, 60) is at the tile origin + (10, 10)");
}

#[test]
fn window_geometry_is_clamped_to_the_surface_extent() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    let cfg = last_cfg(&mut c, &w);
    c.send(w.xdg_surface, "ack_configure", args![cfg.serial]);
    c.send(w.xdg_surface, "set_window_geometry", args![-50, -50, 800, 600]);
    commit_buffer(&mut c, &g, w.surface, (800, 600), RED);
    c.ok();
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (20, 20)), 0xff0000, "effective geometry starts at the surface origin");
}

#[test]
fn unset_window_geometry_includes_subsurfaces() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    let cfg = last_cfg(&mut c, &w);
    c.send(w.xdg_surface, "ack_configure", args![cfg.serial]);
    let sub = g.surface(&mut c);
    let subsurface = c.send(g.subcompositor, "get_subsurface", args![sub, w.surface]);
    c.send(subsurface, "set_position", args![-50, -50]);
    commit_buffer(&mut c, &g, sub, (100, 100), BLUE);
    commit_buffer(&mut c, &g, w.surface, (700, 500), RED);
    c.ok();
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 10)), 0x0000ff, "the subsurface starts the window geometry");
    assert_eq!(rgb(&comp, 1, (20, 300)), 0x000000, "the main surface starts 50 px in");
    assert_eq!(rgb(&comp, 1, (60, 300)), 0xff0000);
}

#[test]
fn xdg_surface_destroyed_before_its_role_is_defunct_role_object() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    c.send(w.xdg_surface, "destroy", args![]);
    c.expect_error(w.xdg_surface, "xdg_surface", "error.defunct_role_object");
    comp.alive_and_serving();
}

#[test]
fn wm_base_destroyed_with_live_surfaces_is_defunct_surfaces() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    Window::new(&mut c, &g, RED);
    c.send(g.wm_base, "destroy", args![]);
    c.expect_error(g.wm_base, "xdg_wm_base", "error.defunct_surfaces");
    comp.alive_and_serving();
}

#[test]
fn toplevel_for_a_surface_with_another_role_is_a_role_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = Window::new(&mut c, &g, RED);
    let surface = g.surface(&mut c);
    c.send(g.subcompositor, "get_subsurface", args![surface, parent.surface]);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    c.send(xdg_surface, "get_toplevel", args![]);
    c.expect_error(g.wm_base, "xdg_wm_base", "error.role");
    comp.alive_and_serving();
}

#[test]
fn second_role_object_on_an_xdg_surface_is_already_constructed() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    c.ok();
    c.send(w.xdg_surface, "get_toplevel", args![]);
    c.expect_error(w.xdg_surface, "xdg_surface", "error.already_constructed");
    comp.alive_and_serving();
}

#[test]
fn other_clients_keep_working_after_a_shell_error() {
    let comp = Compositor::new();
    let mut good = comp.connect();
    let gg = Globals::new(&mut good);
    let a = Window::new(&mut good, &gg, RED);
    let mut bad = comp.connect();
    let gb = Globals::new(&mut bad);
    let w = Window::new(&mut bad, &gb, BLUE);
    bad.send(w.xdg_surface, "ack_configure", args![0xdead_beefu32]);
    bad.expect_error(w.xdg_surface, "xdg_surface", "error.invalid_serial");
    let cfg = wait_cfg(&mut good, &a, |cfg| cfg.size == (800, 600) && cfg.has(ACTIVATED));
    assert!(cfg.has(ACTIVATED));
    let b = Window::new(&mut good, &gg, GREEN);
    assert_eq!(b.size, (400, 600));
}

fn parent_window(c: &mut Client, g: &Globals) -> Window {
    Window::new(c, g, RED)
}

#[test]
fn popup_is_placed_by_anchor_and_gravity() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let rect = (200, 200, 20, 10);
    let cases = [
        (NONE, NONE, (160, 180)),
        (BOTTOM_RIGHT, BOTTOM_RIGHT, (220, 210)),
        (TOP_LEFT, TOP_LEFT, (100, 150)),
        (TOP, BOTTOM, (160, 200)),
        (BOTTOM, TOP, (160, 160)),
        (LEFT, RIGHT, (200, 180)),
        (RIGHT, LEFT, (120, 180)),
        (BOTTOM_RIGHT, TOP_LEFT, (120, 160)),
    ];
    for (anchor, gravity, at) in cases {
        let got = place(&mut c, &g, &parent, Pos { rect, anchor, gravity, ..Default::default() });
        assert_eq!(got, (at.0, at.1, 100, 50), "anchor {anchor} gravity {gravity}");
    }
}

#[test]
fn popup_offset_is_added() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p = Pos {
        rect: (200, 200, 20, 10),
        anchor: BOTTOM_RIGHT,
        gravity: BOTTOM_RIGHT,
        offset: (5, -7),
        ..Default::default()
    };
    assert_eq!(place(&mut c, &g, &parent, p), (225, 203, 100, 50));
}

#[test]
fn unconstrained_popup_may_extend_off_screen() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p = Pos { rect: (780, 580, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    assert_eq!(place(&mut c, &g, &parent, p), (790, 590, 100, 50));
}

#[test]
fn popup_flips_to_fit() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let base = Pos { rect: (750, 570, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: FLIP_X, ..base }), (650, 580, 100, 50));
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: FLIP_Y, ..base }), (760, 520, 100, 50));
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: FLIP_X | FLIP_Y, ..base }), (650, 520, 100, 50));
    let left = Pos { rect: (20, 20, 10, 10), anchor: TOP_LEFT, gravity: TOP_LEFT, ..Default::default() };
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: FLIP_X | FLIP_Y, ..left }), (30, 30, 100, 50));
}

#[test]
fn popup_keeps_its_side_when_flipping_does_not_help() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p = Pos {
        size: (500, 50),
        rect: (400, 100, 10, 10),
        anchor: RIGHT,
        gravity: RIGHT,
        adjust: FLIP_X,
        ..Default::default()
    };
    assert_eq!(place(&mut c, &g, &parent, p), (410, 80, 500, 50));
}

#[test]
fn popup_slides_to_fit() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let right = Pos { rect: (750, 570, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: SLIDE_X, ..right }), (700, 580, 100, 50));
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: SLIDE_Y, ..right }), (760, 550, 100, 50));
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: SLIDE_X | SLIDE_Y, ..right }), (700, 550, 100, 50));
    let left = Pos { rect: (20, 20, 10, 10), anchor: TOP_LEFT, gravity: TOP_LEFT, ..Default::default() };
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: SLIDE_X | SLIDE_Y, ..left }), (0, 0, 100, 50));
}

#[test]
fn flip_is_preferred_over_slide() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p =
        Pos { rect: (750, 100, 10, 10), anchor: RIGHT, gravity: RIGHT, adjust: FLIP_X | SLIDE_X, ..Default::default() };
    assert_eq!(place(&mut c, &g, &parent, p), (650, 80, 100, 50));
}

#[test]
fn popup_resizes_to_fit() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let right = Pos { rect: (750, 570, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: RESIZE_X, ..right }), (760, 580, 40, 50));
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: RESIZE_Y, ..right }), (760, 580, 100, 20));
    let left = Pos { rect: (20, 20, 10, 10), anchor: TOP_LEFT, gravity: TOP_LEFT, ..Default::default() };
    assert_eq!(place(&mut c, &g, &parent, Pos { adjust: RESIZE_X | RESIZE_Y, ..left }), (0, 0, 20, 20));
}

#[test]
fn popup_is_constrained_relative_to_its_parent_position() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    Window::new(&mut c, &g, RED);
    let right = Window::new(&mut c, &g, BLUE);
    let p = Pos { rect: (350, 100, 10, 10), anchor: RIGHT, gravity: RIGHT, adjust: SLIDE_X, ..Default::default() };
    assert_eq!(place(&mut c, &g, &right, p), (300, 80, 100, 50));
}

#[test]
fn zero_size_anchor_rect_is_accepted() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p = Pos { rect: (100, 100, 0, 0), anchor: NONE, gravity: BOTTOM_RIGHT, ..Default::default() };
    let popup = Popup::new(&mut c, &g, Some(parent.xdg_surface), p);
    c.send(popup.surface, "commit", args![]);
    let (_, rect) = popup.configure(&mut c);
    assert_eq!(rect, (100, 100, 100, 50));
}

#[test]
fn positioner_rejects_invalid_input() {
    let comp = Compositor::new();
    for (request, args) in [
        ("set_size", args![0, 10]),
        ("set_size", args![10, -1]),
        ("set_anchor_rect", args![0, 0, -1, 10]),
        ("set_anchor_rect", args![0, 0, 10, -1]),
    ] {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let positioner = c.send(g.wm_base, "create_positioner", args![]);
        c.send(positioner, request, args);
        c.expect_error(positioner, "xdg_positioner", "error.invalid_input");
    }
    comp.alive_and_serving();
}

#[test]
fn incomplete_positioner_is_invalid_positioner() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let surface = g.surface(&mut c);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    let positioner = c.send(g.wm_base, "create_positioner", args![]);
    c.send(positioner, "set_anchor_rect", args![0, 0, 10, 10]);
    c.send(xdg_surface, "get_popup", args![parent.xdg_surface, positioner]);
    c.expect_error(g.wm_base, "xdg_wm_base", "error.invalid_positioner");
    comp.alive_and_serving();
}

#[test]
fn popup_is_shown_above_its_parent() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let popup = Popup::new(
        &mut c,
        &g,
        Some(parent.xdg_surface),
        Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() },
    );
    c.send(popup.surface, "commit", args![]);
    assert_eq!(popup.map(&mut c, &g, GREEN), (110, 110, 100, 50));
    assert_eq!(rgb(&comp, 1, (115, 115)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (205, 155)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (105, 105)), 0xff0000);
    assert_eq!(rgb(&comp, 1, (215, 115)), 0xff0000);
}

#[test]
fn nested_popup_is_placed_relative_to_its_parent_popup() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p = Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    let first = Popup::new(&mut c, &g, Some(parent.xdg_surface), p);
    c.send(first.surface, "commit", args![]);
    first.map(&mut c, &g, GREEN);
    let second = Popup::new(
        &mut c,
        &g,
        Some(first.xdg_surface),
        Pos { rect: (90, 0, 10, 10), anchor: RIGHT, gravity: RIGHT, ..p },
    );
    c.send(second.surface, "commit", args![]);
    assert_eq!(second.map(&mut c, &g, BLUE), (100, -20, 100, 50));
    assert_eq!(rgb(&comp, 1, (215, 95)), 0x0000ff);
}

#[test]
fn popup_buffer_before_ack_is_unconfigured_buffer() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let popup = Popup::new(&mut c, &g, Some(parent.xdg_surface), Pos::default());
    commit_buffer(&mut c, &g, popup.surface, (100, 50), GREEN);
    c.expect_error(popup.xdg_surface, "xdg_surface", "error.unconfigured_buffer");
    comp.alive_and_serving();
}

#[test]
fn reposition_sends_repositioned_then_a_new_configure() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p = Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    let popup = Popup::new(&mut c, &g, Some(parent.xdg_surface), p);
    c.send(popup.surface, "commit", args![]);
    popup.map(&mut c, &g, GREEN);
    let moved = positioner(&mut c, &g, Pos { rect: (300, 200, 10, 10), size: (60, 40), ..p });
    c.send(popup.popup, "reposition", args![moved, 77u32]);
    let (serial, rect) = popup.configure(&mut c);
    assert_eq!(rect, (310, 210, 60, 40));
    let token = c.last(popup.popup, "repositioned").expect("repositioned").uint(0);
    assert_eq!(token, 77);
    let at = |name: &str| c.events.iter().rposition(|e| e.is(popup.popup, name)).unwrap();
    assert!(at("repositioned") < at("configure"));
    c.send(popup.xdg_surface, "ack_configure", args![serial]);
    commit_buffer(&mut c, &g, popup.surface, (60, 40), BLUE);
    let mut probe = Probe::new(&comp);
    probe.present();
    assert_eq!(rgb(&comp, 1, (320, 220)), 0x0000ff);
    assert_eq!(rgb(&comp, 1, (115, 115)), 0xff0000);
}

#[test]
fn reactive_popup_is_repositioned_when_its_parent_moves() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let left = Window::new(&mut c, &g, RED);
    let right = Window::new(&mut c, &g, BLUE);
    let p = Pos {
        rect: (350, 100, 10, 10),
        anchor: RIGHT,
        gravity: RIGHT,
        adjust: FLIP_X,
        reactive: true,
        ..Default::default()
    };
    let popup = Popup::new(&mut c, &g, Some(right.xdg_surface), p);
    c.send(popup.surface, "commit", args![]);
    assert_eq!(popup.map(&mut c, &g, GREEN), (250, 80, 100, 50));
    destroy_window(&mut c, &left);
    wait_cfg(&mut c, &right, |cfg| cfg.size == (800, 600));
    respond(&mut c, &g, &right, BLUE);
    let mut probe = Probe::new(&comp);
    probe.settle();
    sync(&mut c);
    assert_eq!(
        popup.rects(&c).last(),
        Some(&(360, 80, 100, 50)),
        "the parent moved to x=0, so the flip is no longer needed"
    );
}

#[test]
fn destroying_a_popup_that_is_not_topmost_is_an_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p = Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    let first = Popup::new(&mut c, &g, Some(parent.xdg_surface), p);
    c.send(first.surface, "commit", args![]);
    first.map(&mut c, &g, GREEN);
    let second = Popup::new(&mut c, &g, Some(first.xdg_surface), p);
    c.send(second.surface, "commit", args![]);
    second.map(&mut c, &g, BLUE);
    c.send(first.popup, "destroy", args![]);
    c.expect_error(g.wm_base, "xdg_wm_base", "error.not_the_topmost_popup");
    comp.alive_and_serving();
}

#[test]
fn destroying_popups_topmost_first_is_fine() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p = Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    let first = Popup::new(&mut c, &g, Some(parent.xdg_surface), p);
    c.send(first.surface, "commit", args![]);
    first.map(&mut c, &g, GREEN);
    let second = Popup::new(&mut c, &g, Some(first.xdg_surface), p);
    c.send(second.surface, "commit", args![]);
    second.map(&mut c, &g, BLUE);
    second.destroy(&mut c);
    first.destroy(&mut c);
    c.ok();
    let mut probe = Probe::new(&comp);
    probe.present();
    assert_eq!(rgb(&comp, 1, (115, 115)), 0xff0000);
}

#[test]
fn grab_without_a_valid_serial_dismisses_the_popup() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let popup = Popup::new(&mut c, &g, Some(parent.xdg_surface), Pos::default());
    c.send(popup.popup, "grab", args![seat.seat, 12345u32]);
    c.send(popup.surface, "commit", args![]);
    c.wait(|e| e.is(popup.popup, "popup_done"));
    comp.alive_and_serving();
}

#[test]
fn grab_after_mapping_is_invalid_grab() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let parent = parent_window(&mut c, &g);
    comp.click(1, (100.0, 100.0));
    sync(&mut c);
    let serial = button_serial(&c, &seat);
    let popup = Popup::new(&mut c, &g, Some(parent.xdg_surface), Pos::default());
    c.send(popup.surface, "commit", args![]);
    popup.map(&mut c, &g, GREEN);
    c.send(popup.popup, "grab", args![seat.seat, serial]);
    c.expect_error(popup.popup, "xdg_popup", "error.invalid_grab");
    comp.alive_and_serving();
}

fn grabbed_popup(comp: &Compositor, c: &mut Client, g: &Globals, seat: &Seat, parent: Option<Id>, p: Pos) -> Popup {
    let serial = button_serial(c, seat);
    let popup = Popup::new(c, g, parent, p);
    c.send(popup.popup, "grab", args![seat.seat, serial]);
    c.send(popup.surface, "commit", args![]);
    popup.map(c, g, GREEN);
    let _ = comp;
    popup
}

#[test]
fn grabbing_popup_takes_keyboard_focus_and_is_dismissed_by_clicking_elsewhere() {
    let comp = Compositor::new();
    let mut other = comp.connect();
    let go = Globals::new(&mut other);
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let other_window = Window::new(&mut other, &go, BLUE);
    let parent = Window::new(&mut c, &g, RED);
    let _ = other_window;
    let mut probe = Probe::new(&comp);
    probe.settle();
    comp.click(1, (700.0, 100.0));
    sync(&mut c);
    let p = Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    let popup = grabbed_popup(&comp, &mut c, &g, &seat, Some(parent.xdg_surface), p);
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(popup.surface));
    comp.click(1, (100.0, 300.0));
    c.wait(|e| e.is(popup.popup, "popup_done"));
    popup.destroy(&mut c);
    sync(&mut c);
    assert_ne!(seat.keyboard_focus(&c), Some(popup.surface));
}

#[test]
fn grabbing_popup_survives_clicks_on_its_own_client() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let parent = parent_window(&mut c, &g);
    comp.click(1, (700.0, 500.0));
    sync(&mut c);
    let p = Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    let popup = grabbed_popup(&comp, &mut c, &g, &seat, Some(parent.xdg_surface), p);
    comp.click(1, (150.0, 130.0));
    sync(&mut c);
    assert_eq!(c.count(popup.popup, "popup_done"), 0);
    assert_eq!(seat.pointer_focus(&c), Some(popup.surface));
}

#[test]
fn nested_grab_on_a_non_grabbing_parent_popup_is_invalid_grab() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let parent = parent_window(&mut c, &g);
    comp.click(1, (700.0, 500.0));
    sync(&mut c);
    let serial = button_serial(&c, &seat);
    let p = Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    let first = Popup::new(&mut c, &g, Some(parent.xdg_surface), p);
    c.send(first.surface, "commit", args![]);
    first.map(&mut c, &g, GREEN);
    let second = Popup::new(&mut c, &g, Some(first.xdg_surface), p);
    c.send(second.popup, "grab", args![seat.seat, serial]);
    c.send(second.surface, "commit", args![]);
    c.expect_error(second.popup, "xdg_popup", "error.invalid_grab");
    comp.alive_and_serving();
}

#[test]
fn destroying_the_parent_of_a_dismissed_popup_is_not_the_topmost_popup() {
    let comp = Compositor::new();
    let mut other = comp.connect();
    let go = Globals::new(&mut other);
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    Window::new(&mut other, &go, BLUE);
    let parent = Window::new(&mut c, &g, RED);
    let mut probe = Probe::new(&comp);
    probe.settle();
    comp.click(1, (700.0, 100.0));
    sync(&mut c);
    let p = Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    let first = grabbed_popup(&comp, &mut c, &g, &seat, Some(parent.xdg_surface), p);
    let second = grabbed_popup(&comp, &mut c, &g, &seat, Some(first.xdg_surface), p);
    comp.click(1, (100.0, 300.0));
    c.wait(|e| e.is(first.popup, "popup_done"));
    assert_eq!(c.count(second.popup, "popup_done"), 1);
    c.send(first.popup, "destroy", args![]);
    c.expect_error(g.wm_base, "xdg_wm_base", "error.not_the_topmost_popup");
}

#[test]
fn popups_are_dismissed_when_their_parent_unmaps() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let parent = parent_window(&mut c, &g);
    let p = Pos { rect: (100, 100, 10, 10), anchor: BOTTOM_RIGHT, gravity: BOTTOM_RIGHT, ..Default::default() };
    let first = Popup::new(&mut c, &g, Some(parent.xdg_surface), p);
    c.send(first.surface, "commit", args![]);
    first.map(&mut c, &g, GREEN);
    let second = Popup::new(&mut c, &g, Some(first.xdg_surface), p);
    c.send(second.surface, "commit", args![]);
    second.map(&mut c, &g, BLUE);
    unmap(&mut c, parent.surface);
    c.wait(|e| e.is(first.popup, "popup_done"));
    let order: Vec<Id> = c.events.iter().filter(|e| e.name == "popup_done").map(|e| e.obj).collect();
    assert_eq!(order, [second.popup, first.popup], "dismissed topmost first");
    second.destroy(&mut c);
    first.destroy(&mut c);
    c.ok();
}

#[test]
fn xdg_decoration_is_server_side_and_reconfigures_the_toplevel() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("zxdg_decoration_manager_v1");
    let w = Window::unmapped(&mut c, &g);
    let before = last_cfg(&mut c, &w);
    let decoration = c.send(manager, "get_toplevel_decoration", args![w.toplevel]);
    let server_side = c.value("zxdg_toplevel_decoration_v1", "mode.server_side");
    let client_side = c.value("zxdg_toplevel_decoration_v1", "mode.client_side");
    c.wait(|e| e.is(decoration, "configure"));
    assert_eq!(c.last(decoration, "configure").unwrap().uint(0), server_side);
    wait_cfg(&mut c, &w, |cfg| cfg.serial != before.serial);
    let count = c.count(decoration, "configure");
    c.send(decoration, "set_mode", args![client_side]);
    sync(&mut c);
    assert_eq!(c.count(decoration, "configure"), count + 1);
    assert_eq!(c.last(decoration, "configure").unwrap().uint(0), server_side);
    c.send(decoration, "unset_mode", args![]);
    sync(&mut c);
    assert_eq!(c.count(decoration, "configure"), count + 2);
    let cfg = last_cfg(&mut c, &w);
    c.send(w.xdg_surface, "ack_configure", args![cfg.serial]);
    commit_buffer(&mut c, &g, w.surface, cfg.size, RED);
    c.send(decoration, "destroy", args![]);
    destroy_window(&mut c, &w);
    c.ok();
}

#[test]
fn kde_server_decoration_is_always_server_side_for_gtk3() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("org_kde_kwin_server_decoration_manager");
    let server = c.value("org_kde_kwin_server_decoration_manager", "mode.Server");
    let client = c.value("org_kde_kwin_server_decoration", "mode.Client");
    c.wait(|e| e.is(manager, "default_mode"));
    assert_eq!(c.last(manager, "default_mode").unwrap().uint(0), server);
    let w = Window::unmapped(&mut c, &g);
    let decoration = c.send(manager, "create", args![w.surface]);
    c.wait(|e| e.is(decoration, "mode"));
    assert_eq!(c.last(decoration, "mode").unwrap().uint(0), server);
    c.send(decoration, "request_mode", args![client]);
    sync(&mut c);
    assert_eq!(c.count(decoration, "mode"), 2);
    assert_eq!(c.last(decoration, "mode").unwrap().uint(0), server, "a client-side request is answered server-side");
    c.send(decoration, "release", args![]);
    destroy_window(&mut c, &w);
    c.ok();
}

#[test]
fn decoration_with_an_invalid_mode_is_invalid_mode() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("zxdg_decoration_manager_v1");
    let w = Window::unmapped(&mut c, &g);
    let decoration = c.send(manager, "get_toplevel_decoration", args![w.toplevel]);
    c.send(decoration, "set_mode", args![7u32]);
    c.expect_error(decoration, "zxdg_toplevel_decoration_v1", "error.invalid_mode");
    comp.alive_and_serving();
}

#[test]
fn second_decoration_is_already_constructed() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("zxdg_decoration_manager_v1");
    let w = Window::unmapped(&mut c, &g);
    c.send(manager, "get_toplevel_decoration", args![w.toplevel]);
    let second = c.send(manager, "get_toplevel_decoration", args![w.toplevel]);
    c.expect_error(second, "zxdg_toplevel_decoration_v1", "error.already_constructed");
    comp.alive_and_serving();
}

#[test]
fn toplevel_destroyed_before_its_decoration_is_orphaned() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("zxdg_decoration_manager_v1");
    let w = Window::unmapped(&mut c, &g);
    let decoration = c.send(manager, "get_toplevel_decoration", args![w.toplevel]);
    c.ok();
    c.send(w.toplevel, "destroy", args![]);
    c.expect_error(decoration, "zxdg_toplevel_decoration_v1", "error.orphaned");
    comp.alive_and_serving();
}

#[test]
fn decoration_for_a_toplevel_with_a_buffer_is_unconfigured_buffer() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("zxdg_decoration_manager_v1");
    let w = Window::new(&mut c, &g, RED);
    let decoration = c.send(manager, "get_toplevel_decoration", args![w.toplevel]);
    expect_one_of(
        &mut c,
        &[
            (decoration, "zxdg_toplevel_decoration_v1", "error.unconfigured_buffer"),
            (manager, "zxdg_toplevel_decoration_v1", "error.unconfigured_buffer"),
        ],
    );
    comp.alive_and_serving();
}

#[test]
fn dialog_hints_are_accepted() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("xdg_wm_dialog_v1");
    let parent = Window::new(&mut c, &g, RED);
    let w = Window::unmapped(&mut c, &g);
    c.send(w.toplevel, "set_parent", args![parent.toplevel]);
    let dialog = c.send(manager, "get_xdg_dialog", args![w.toplevel]);
    c.send(dialog, "set_modal", args![]);
    let w = w.map(&mut c, &g, BLUE);
    c.send(dialog, "unset_modal", args![]);
    c.send(dialog, "destroy", args![]);
    destroy_window(&mut c, &w);
    c.ok();
}

#[test]
fn second_dialog_for_a_toplevel_is_already_used() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("xdg_wm_dialog_v1");
    let w = Window::unmapped(&mut c, &g);
    c.send(manager, "get_xdg_dialog", args![w.toplevel]);
    c.send(manager, "get_xdg_dialog", args![w.toplevel]);
    c.expect_error(manager, "xdg_wm_dialog_v1", "error.already_used");
    comp.alive_and_serving();
}

#[test]
fn icon_manager_announces_done() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let manager = c.bind_latest("xdg_toplevel_icon_manager_v1");
    c.wait(|e| e.is(manager, "done"));
}

#[test]
fn icons_are_accepted() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("xdg_toplevel_icon_manager_v1");
    let w = Window::new(&mut c, &g, RED);
    let icon = c.send(manager, "create_icon", args![]);
    c.send(icon, "set_name", args!["utilities-terminal"]);
    let buffer = g.shm.buffer(&mut c, (16, 16), GREEN);
    c.send(icon, "add_buffer", args![buffer, 1]);
    c.send(manager, "set_icon", args![w.toplevel, icon]);
    c.send(w.surface, "commit", args![]);
    c.send(icon, "destroy", args![]);
    c.send(manager, "set_icon", args![w.toplevel, None::<Id>]);
    c.send(w.surface, "commit", args![]);
    c.ok();
}

#[test]
fn icon_is_immutable_once_set() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("xdg_toplevel_icon_manager_v1");
    let w = Window::new(&mut c, &g, RED);
    let icon = c.send(manager, "create_icon", args![]);
    c.send(icon, "set_name", args!["utilities-terminal"]);
    c.send(manager, "set_icon", args![w.toplevel, icon]);
    c.send(icon, "set_name", args!["other"]);
    c.expect_error(icon, "xdg_toplevel_icon_v1", "error.immutable");
    comp.alive_and_serving();
}

#[test]
fn non_square_icon_buffer_is_invalid_buffer() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("xdg_toplevel_icon_manager_v1");
    let icon = c.send(manager, "create_icon", args![]);
    let buffer = g.shm.buffer(&mut c, (16, 8), GREEN);
    c.send(icon, "add_buffer", args![buffer, 1]);
    c.expect_error(icon, "xdg_toplevel_icon_v1", "error.invalid_buffer");
    comp.alive_and_serving();
}

#[test]
fn icon_buffers_destroyed_before_the_icon_are_tolerated_as_wine_does() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("xdg_toplevel_icon_manager_v1");
    let w = Window::unmapped(&mut c, &g);
    // wayland_surface_set_icon_buffer drops the old buffer while its icon is still alive, and
    // wayland_surface_assign_icon replaces the icon only afterwards
    let icon = c.send(manager, "create_icon", args![]);
    let old = g.shm.buffer(&mut c, (16, 16), GREEN);
    c.send(icon, "add_buffer", args![old, 1]);
    c.send(manager, "set_icon", args![w.toplevel, icon]);
    c.send(old, "destroy", args![]);
    let new = g.shm.buffer(&mut c, (32, 32), GREEN);
    c.send(manager, "set_icon", args![w.toplevel, None::<Id>]);
    c.send(icon, "destroy", args![]);
    let icon = c.send(manager, "create_icon", args![]);
    c.send(icon, "add_buffer", args![new, 1]);
    c.send(manager, "set_icon", args![w.toplevel, icon]);
    sync(&mut c);
    c.ok();
}

#[test]
fn toplevel_tag_and_description_are_accepted() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let manager = c.bind_latest("xdg_toplevel_tag_manager_v1");
    let w = Window::unmapped(&mut c, &g);
    c.send(manager, "set_toplevel_tag", args![w.toplevel, "main"]);
    c.send(manager, "set_toplevel_description", args![w.toplevel, "Main window"]);
    let w = w.map(&mut c, &g, RED);
    c.send(manager, "set_toplevel_tag", args![w.toplevel, "other"]);
    c.ok();
}

#[test]
fn system_bell_rings_without_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let bell = c.bind_latest("xdg_system_bell_v1");
    let w = Window::new(&mut c, &g, RED);
    c.send(bell, "ring", args![None::<Id>]);
    c.send(bell, "ring", args![w.surface]);
    c.ok();
}

fn token(c: &mut Client, activation: Id, surface: Option<Id>) -> String {
    let token = c.send(activation, "get_activation_token", args![]);
    if let Some(surface) = surface {
        c.send(token, "set_surface", args![surface]);
    }
    c.send(token, "set_app_id", args!["org.example.test"]);
    c.send(token, "commit", args![]);
    c.wait(|e| e.is(token, "done")).str(0).unwrap().to_owned()
}

#[test]
fn activation_token_from_the_focused_client_activates_a_window() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let activation = c.bind_latest("xdg_activation_v1");
    let seat = Seat::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(b.surface));
    let token = token(&mut c, activation, Some(b.surface));
    assert!(!token.is_empty());
    c.send(activation, "activate", args![token.as_str(), a.surface]);
    wait_cfg(&mut c, &a, |cfg| cfg.has(ACTIVATED));
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(a.surface));
}

#[test]
fn activation_tokens_are_single_use() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let activation = c.bind_latest("xdg_activation_v1");
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    let token = token(&mut c, activation, None);
    c.send(activation, "activate", args![token.as_str(), a.surface]);
    wait_cfg(&mut c, &a, |cfg| cfg.has(ACTIVATED));
    c.send(activation, "activate", args![token.as_str(), b.surface]);
    sync(&mut c);
    assert!(!last_cfg(&mut c, &b).has(ACTIVATED), "a used token must not activate again");
    c.send(activation, "activate", args!["bogus-token", b.surface]);
    sync(&mut c);
    assert!(!last_cfg(&mut c, &b).has(ACTIVATED));
}

#[test]
fn committed_activation_token_cannot_be_changed() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let activation = c.bind_latest("xdg_activation_v1");
    let token = c.send(activation, "get_activation_token", args![]);
    c.send(token, "commit", args![]);
    c.wait(|e| e.is(token, "done"));
    c.send(token, "set_app_id", args!["late"]);
    c.expect_error(token, "xdg_activation_token_v1", "error.already_used");
    comp.alive_and_serving();
}

struct Drag {
    source: Id,
    device: Id,
    drag: Id,
}

fn toplevel_drag(c: &mut Client, seat: &Seat) -> Drag {
    let manager = c.bind_latest("wl_data_device_manager");
    let drags = c.bind_latest("xdg_toplevel_drag_manager_v1");
    let source = c.send(manager, "create_data_source", args![]);
    c.send(source, "offer", args!["application/x-test-tab"]);
    c.send(source, "set_actions", args![1u32]);
    let device = c.send(manager, "get_data_device", args![seat.seat]);
    let drag = c.send(drags, "get_xdg_toplevel_drag", args![source]);
    Drag { source, device, drag }
}

#[test]
fn attached_toplevel_follows_the_pointer() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let d = toplevel_drag(&mut c, &seat);
    let b = Window::unmapped(&mut c, &g);
    c.send(d.drag, "attach", args![b.toplevel, 10, 10]);
    comp.inputs(vec![motion(1, 100.0, 100.0), button(BTN_LEFT, true)]);
    sync(&mut c);
    let serial = button_serial(&c, &seat);
    c.send(d.device, "start_drag", args![d.source, a.surface, None::<Id>, serial]);
    c.ok();
    let cfg = last_cfg(&mut c, &b);
    c.send(b.xdg_surface, "ack_configure", args![cfg.serial]);
    commit_buffer(&mut c, &g, b.surface, (100, 100), BLUE);
    c.ok();
    let mut probe = Probe::new(&comp);
    probe.settle();
    comp.input(motion(1, 300.0, 200.0));
    probe.present();
    assert_eq!(rgb(&comp, 1, (380, 280)), 0x0000ff, "toplevel geometry starts at pointer - offset");
    assert_ne!(rgb(&comp, 1, (285, 280)), 0x0000ff);
    comp.input(motion(1, 500.0, 400.0));
    probe.present();
    assert_eq!(rgb(&comp, 1, (580, 480)), 0x0000ff);
    comp.input(button(BTN_LEFT, false));
    c.ok();
}

#[test]
fn attaching_a_second_toplevel_is_toplevel_attached() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    let d = toplevel_drag(&mut c, &seat);
    c.send(d.drag, "attach", args![a.toplevel, 0, 0]);
    c.send(d.drag, "attach", args![b.toplevel, 0, 0]);
    c.expect_error(d.drag, "xdg_toplevel_drag_v1", "error.toplevel_attached");
    comp.alive_and_serving();
}

#[test]
fn toplevel_drag_destroyed_during_the_drag_is_ongoing_drag() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let d = toplevel_drag(&mut c, &seat);
    comp.inputs(vec![motion(1, 100.0, 100.0), button(BTN_LEFT, true)]);
    sync(&mut c);
    let serial = button_serial(&c, &seat);
    c.send(d.device, "start_drag", args![d.source, a.surface, None::<Id>, serial]);
    c.ok();
    c.send(d.drag, "destroy", args![]);
    c.expect_error(d.drag, "xdg_toplevel_drag_v1", "error.ongoing_drag");
    comp.input(button(BTN_LEFT, false));
    comp.alive_and_serving();
}

#[test]
fn toplevel_drag_for_a_used_source_is_invalid_source() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let seat = Seat::new(&mut c);
    let d = toplevel_drag(&mut c, &seat);
    let drags = c.bind_latest("xdg_toplevel_drag_manager_v1");
    c.ok();
    c.send(drags, "get_xdg_toplevel_drag", args![d.source]);
    c.expect_error(drags, "xdg_toplevel_drag_manager_v1", "error.invalid_source");
    comp.alive_and_serving();
}
