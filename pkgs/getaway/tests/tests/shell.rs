use getaway_tests::*;
use std::time::Duration;

const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;
const YELLOW: u32 = 0xffffff00;
const BLACK: u32 = 0x000000;

const TOP: u32 = 1;
const BOTTOM: u32 = 2;
const LEFT: u32 = 4;
const RIGHT: u32 = 8;

const BACKGROUND: u32 = 0;
const BOTTOM_LAYER: u32 = 1;
const TOP_LAYER: u32 = 2;
const OVERLAY: u32 = 3;

const FULLSCREEN: u32 = 2;
const ACTIVATED: u32 = 4;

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

fn commit_buffer(c: &mut Client, g: &Globals, surface: Id, size: (i32, i32), color: u32) {
    let buffer = g.shm.buffer(c, size, color);
    c.send(surface, "attach", args![buffer, 0, 0]);
    c.send(surface, "damage_buffer", args![0, 0, size.0, size.1]);
    c.send(surface, "commit", args![]);
}

fn frame(c: &mut Client, surface: Id) {
    let callback = c.send(surface, "frame", args![]);
    c.send(surface, "commit", args![]);
    c.wait(|e| e.is(callback, "done"));
}

#[derive(Debug, Clone)]
struct Cfg {
    serial: u32,
    size: (i32, i32),
    states: Vec<u32>,
    bounds: Option<(i32, i32)>,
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

fn respond(c: &mut Client, g: &Globals, w: &Window, cfg: &Cfg, color: u32) {
    c.send(w.xdg_surface, "ack_configure", args![cfg.serial]);
    commit_buffer(c, g, w.surface, cfg.size, color);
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

fn two_outputs() -> Compositor {
    Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() })
}

#[derive(Clone, Copy)]
struct Spec {
    layer: u32,
    anchor: u32,
    size: (u32, u32),
    zone: i32,
    margin: [i32; 4],
    keyboard: u32,
    output: Option<Id>,
}

impl Default for Spec {
    fn default() -> Self {
        Spec { layer: TOP_LAYER, anchor: 0, size: (50, 50), zone: 0, margin: [0; 4], keyboard: 0, output: None }
    }
}

struct Layer {
    surface: Id,
    layer: Id,
}

impl Layer {
    fn new(c: &mut Client, g: &Globals, shell: Id, s: Spec) -> Layer {
        let surface = g.surface(c);
        let layer = c.send(shell, "get_layer_surface", args![surface, s.output, s.layer, "test"]);
        c.send(layer, "set_size", args![s.size.0, s.size.1]);
        c.send(layer, "set_anchor", args![s.anchor]);
        c.send(layer, "set_exclusive_zone", args![s.zone]);
        c.send(layer, "set_margin", args![s.margin[0], s.margin[1], s.margin[2], s.margin[3]]);
        c.send(layer, "set_keyboard_interactivity", args![s.keyboard]);
        c.send(surface, "commit", args![]);
        Layer { surface, layer }
    }

    fn configure(&self, c: &mut Client) -> (u32, (i32, i32)) {
        let layer = self.layer;
        let i = c.try_wait(|e| e.is(layer, "configure")).unwrap_or_else(|| panic!("no configure: {:?}", c.error));
        let e = &c.events[i];
        (e.uint(0), (e.int(1), e.int(2)))
    }

    fn map(&self, c: &mut Client, g: &Globals, color: u32) -> (i32, i32) {
        let (serial, size) = self.configure(c);
        c.send(self.layer, "ack_configure", args![serial]);
        let buffer = g.shm.buffer(c, size, color);
        c.send(self.surface, "attach", args![buffer, 0, 0]);
        c.send(self.surface, "damage_buffer", args![0, 0, size.0, size.1]);
        frame(c, self.surface);
        size
    }

    fn mapped(c: &mut Client, g: &Globals, shell: Id, s: Spec, color: u32) -> Layer {
        let l = Layer::new(c, g, shell, s);
        l.map(c, g, color);
        l
    }
}

fn layer_shell(c: &mut Client) -> Id {
    c.bind_latest("zwlr_layer_shell_v1")
}

#[test]
fn top_bar_exclusive_zone_shrinks_windows() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let bar = Layer::new(
        &mut c,
        &g,
        shell,
        Spec { anchor: TOP | LEFT | RIGHT, size: (0, 30), zone: 30, ..Default::default() },
    );
    assert_eq!(bar.map(&mut c, &g, GREEN), (800, 30));
    let cfg = wait_cfg(&mut c, &w, |cfg| cfg.size == (800, 570));
    assert_eq!(cfg.bounds, Some((800, 570)));
    respond(&mut c, &g, &w, &cfg, RED);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 10)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (10, 29)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (10, 30)), 0xff0000);
    assert_eq!(rgb(&comp, 1, (10, 599)), 0xff0000);
}

#[test]
fn exclusive_zones_on_each_edge_shrink_the_usable_area() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let w = Window::new(&mut c, &g, RED);
    Layer::mapped(
        &mut c,
        &g,
        shell,
        Spec { anchor: BOTTOM | LEFT | RIGHT, size: (0, 40), zone: 40, ..Default::default() },
        GREEN,
    );
    Layer::mapped(
        &mut c,
        &g,
        shell,
        Spec { anchor: LEFT | TOP | BOTTOM, size: (50, 0), zone: 50, ..Default::default() },
        BLUE,
    );
    Layer::mapped(&mut c, &g, shell, Spec { anchor: RIGHT, size: (20, 100), zone: 20, ..Default::default() }, YELLOW);
    let cfg = wait_cfg(&mut c, &w, |cfg| cfg.size == (730, 560));
    respond(&mut c, &g, &w, &cfg, RED);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (100, 580)), 0x00ff00, "bottom bar spans the full width");
    assert_eq!(rgb(&comp, 1, (10, 100)), 0x0000ff, "left bar sits above the bottom bar's zone");
    assert_eq!(rgb(&comp, 1, (10, 570)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (60, 100)), 0xff0000);
    assert_eq!(rgb(&comp, 1, (779, 100)), 0xff0000);
    assert_eq!(rgb(&comp, 1, (790, 280)), 0xffff00, "unstretched surface is centred on its free axis");
}

#[test]
fn exclusive_zone_includes_the_anchored_margin() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let spec =
        Spec { anchor: TOP | LEFT | RIGHT, size: (0, 30), zone: 30, margin: [10, 0, 0, 0], ..Default::default() };
    Layer::mapped(&mut c, &g, shell, spec, GREEN);
    let cfg = wait_cfg(&mut c, &w, |cfg| cfg.size == (800, 560));
    respond(&mut c, &g, &w, &cfg, RED);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 5)), BLACK);
    assert_eq!(rgb(&comp, 1, (10, 15)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (10, 45)), 0xff0000);
}

#[test]
fn zero_zone_surfaces_avoid_exclusive_zones_and_negative_zones_ignore_them() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    Layer::mapped(
        &mut c,
        &g,
        shell,
        Spec { anchor: TOP | LEFT | RIGHT, size: (0, 30), zone: 30, ..Default::default() },
        GREEN,
    );
    let avoid =
        Layer::new(&mut c, &g, shell, Spec { layer: OVERLAY, anchor: TOP, size: (100, 20), ..Default::default() });
    assert_eq!(avoid.map(&mut c, &g, BLUE), (100, 20));
    Layer::mapped(
        &mut c,
        &g,
        shell,
        Spec { layer: OVERLAY, anchor: TOP | LEFT, size: (40, 20), zone: -1, ..Default::default() },
        YELLOW,
    );
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (360, 35)), 0x0000ff);
    assert_eq!(rgb(&comp, 1, (360, 25)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (345, 35)), BLACK, "centred horizontally");
    assert_eq!(rgb(&comp, 1, (5, 5)), 0xffff00, "zone -1 is placed against the output edge");
}

#[test]
fn corner_anchored_surface_uses_its_margins() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let spec = Spec { anchor: BOTTOM | RIGHT, size: (40, 30), margin: [0, 7, 5, 0], ..Default::default() };
    Layer::mapped(&mut c, &g, shell, spec, GREEN);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (792, 594)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (753, 565)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (793, 594)), BLACK);
    assert_eq!(rgb(&comp, 1, (792, 595)), BLACK);
    assert_eq!(rgb(&comp, 1, (752, 565)), BLACK);
}

#[test]
fn margins_on_unanchored_edges_are_ignored() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let spec = Spec { anchor: TOP, size: (200, 50), margin: [0, 0, 0, 200], ..Default::default() };
    Layer::mapped(&mut c, &g, shell, spec, GREEN);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (305, 10)), 0x00ff00, "centred at x=300 regardless of the left margin");
    assert_eq!(rgb(&comp, 1, (495, 10)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (505, 10)), BLACK);
}

#[test]
fn a_layer_of_absurd_size_is_configured_with_a_bounded_one() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let surface = g.surface(&mut c);
    let layer = c.send(shell, "get_layer_surface", args![surface, None::<Id>, 2, "test"]);
    c.send(layer, "set_size", args![u32::MAX, u32::MAX]);
    c.send(layer, "set_margin", args![i32::MAX, i32::MAX, i32::MIN, i32::MIN]);
    c.send(surface, "commit", args![]);
    let configure = c.wait(|e| e.is(layer, "configure"));
    assert_eq!((configure.uint(1), configure.uint(2)), (1 << 20, 1 << 20));
    comp.alive_and_serving();
}

#[test]
fn destroying_or_unmapping_a_layer_releases_its_zone() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let spec = Spec { anchor: TOP | LEFT | RIGHT, size: (0, 30), zone: 30, ..Default::default() };
    let bar = Layer::mapped(&mut c, &g, shell, spec, GREEN);
    wait_cfg(&mut c, &w, |cfg| cfg.size == (800, 570));
    c.send(bar.surface, "attach", args![None::<Id>, 0, 0]);
    c.send(bar.surface, "commit", args![]);
    wait_cfg(&mut c, &w, |cfg| cfg.size == (800, 600));
    let before = configures(&c, &w).len();
    let bar = Layer::mapped(&mut c, &g, shell, spec, GREEN);
    wait_new_cfg(&mut c, &w, before, |cfg| cfg.size == (800, 570));
    let before = configures(&c, &w).len();
    c.send(bar.layer, "destroy", args![]);
    wait_new_cfg(&mut c, &w, before, |cfg| cfg.size == (800, 600));
}

fn wait_new_cfg(c: &mut Client, w: &Window, after: usize, f: impl Fn(&Cfg) -> bool) -> Cfg {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        c.ok();
        if let Some(cfg) = configures(c, w).into_iter().skip(after).rev().find(|cfg| f(cfg)) {
            return cfg;
        }
        assert!(std::time::Instant::now() < deadline, "no matching configure: {:?}", configures(c, w));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn layers_stack_around_windows() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    Window::new(&mut c, &g, RED);
    let corner = |layer, anchor| Spec { layer, anchor, size: (50, 50), ..Default::default() };
    Layer::mapped(&mut c, &g, shell, corner(BACKGROUND, TOP | LEFT), GREEN);
    Layer::mapped(&mut c, &g, shell, corner(BOTTOM_LAYER, TOP | RIGHT), GREEN);
    Layer::mapped(&mut c, &g, shell, corner(TOP_LAYER, BOTTOM | LEFT), GREEN);
    Layer::mapped(&mut c, &g, shell, corner(OVERLAY, BOTTOM | RIGHT), GREEN);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 10)), 0xff0000, "background is below windows");
    assert_eq!(rgb(&comp, 1, (790, 10)), 0xff0000, "bottom is below windows");
    assert_eq!(rgb(&comp, 1, (10, 590)), 0x00ff00, "top is above windows");
    assert_eq!(rgb(&comp, 1, (790, 590)), 0x00ff00, "overlay is above windows");
}

#[test]
fn background_layer_shows_where_no_window_is() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let spec =
        Spec { layer: BACKGROUND, anchor: TOP | BOTTOM | LEFT | RIGHT, size: (0, 0), zone: -1, ..Default::default() };
    let l = Layer::new(&mut c, &g, shell, spec);
    assert_eq!(l.map(&mut c, &g, BLUE), (800, 600));
    assert_eq!(rgb(&comp, 1, (10, 10)), 0x0000ff);
}

#[test]
fn set_layer_moves_a_surface_between_layers() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    Window::new(&mut c, &g, RED);
    let l = Layer::mapped(&mut c, &g, shell, Spec { anchor: TOP | LEFT, ..Default::default() }, GREEN);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 10)), 0x00ff00);
    c.send(l.layer, "set_layer", args![BACKGROUND]);
    sync(&mut c);
    probe.present();
    assert_eq!(rgb(&comp, 1, (10, 10)), 0x00ff00, "set_layer is double-buffered");
    frame(&mut c, l.surface);
    probe.present();
    assert_eq!(rgb(&comp, 1, (10, 10)), 0xff0000);
}

#[test]
fn fullscreen_covers_the_top_layer_but_not_overlay() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let w = Window::new(&mut c, &g, RED);
    Layer::mapped(&mut c, &g, shell, Spec { layer: TOP_LAYER, anchor: TOP | LEFT, ..Default::default() }, GREEN);
    Layer::mapped(&mut c, &g, shell, Spec { layer: OVERLAY, anchor: TOP | RIGHT, ..Default::default() }, BLUE);
    c.send(w.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &w, |cfg| cfg.states.contains(&FULLSCREEN));
    respond(&mut c, &g, &w, &cfg, RED);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 10)), 0xff0000);
    assert_eq!(rgb(&comp, 1, (790, 10)), 0x0000ff);
}

#[test]
fn fullscreen_on_one_output_leaves_the_top_layer_of_another_above_windows() {
    let comp = two_outputs();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let outputs = bind_outputs(&mut c);
    let second = output_named(&outputs, "HEADLESS-2");
    let a = Window::new(&mut c, &g, RED);
    comp.input(motion(2, 100.0, 100.0));
    let b = Window::new(&mut c, &g, BLUE);
    assert_eq!(b.size, (640, 480), "the second window lands on the hovered output");
    let spec = Spec { layer: TOP_LAYER, anchor: TOP | LEFT, output: Some(second), ..Default::default() };
    Layer::mapped(&mut c, &g, shell, spec, GREEN);
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 2, (10, 10)), 0x00ff00);
    c.send(a.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &a, |cfg| cfg.states.contains(&FULLSCREEN));
    assert_eq!(cfg.size, (800, 600));
    respond(&mut c, &g, &a, &cfg, RED);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (100, 100)), 0xff0000);
    assert_eq!(rgb(&comp, 2, (300, 300)), 0x0000ff);
    assert_eq!(rgb(&comp, 2, (10, 10)), 0x00ff00, "output 2 has no fullscreen window");
}

#[test]
fn layer_on_a_given_output_is_placed_there() {
    let comp = two_outputs();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let outputs = bind_outputs(&mut c);
    let second = output_named(&outputs, "HEADLESS-2");
    let spec = Spec { anchor: BOTTOM | LEFT | RIGHT, size: (0, 25), output: Some(second), ..Default::default() };
    let l = Layer::new(&mut c, &g, shell, spec);
    assert_eq!(l.map(&mut c, &g, GREEN), (640, 25));
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 2, (10, 470)), 0x00ff00);
    assert_eq!(rgb(&comp, 1, (10, 590)), BLACK);
}

#[test]
fn layer_is_closed_when_its_output_goes_away() {
    let mut comp = two_outputs();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let outputs = bind_outputs(&mut c);
    let second = output_named(&outputs, "HEADLESS-2");
    let l = Layer::mapped(&mut c, &g, shell, Spec { anchor: TOP, output: Some(second), ..Default::default() }, GREEN);
    let stay = Layer::mapped(&mut c, &g, shell, Spec { anchor: TOP, ..Default::default() }, BLUE);
    comp.remove_output(2);
    c.wait(|e| e.is(l.layer, "closed"));
    sync(&mut c);
    assert_eq!(c.count(stay.layer, "closed"), 0);
    c.send(l.layer, "destroy", args![]);
    c.send(l.surface, "destroy", args![]);
    c.ok();
}

#[test]
fn layer_popup_is_placed_relative_to_the_layer_surface() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let spec = Spec { anchor: BOTTOM | RIGHT, size: (200, 100), ..Default::default() };
    let l = Layer::mapped(&mut c, &g, shell, spec, GREEN);
    let surface = g.surface(&mut c);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    let positioner = c.send(g.wm_base, "create_positioner", args![]);
    c.send(positioner, "set_size", args![50, 40]);
    c.send(positioner, "set_anchor_rect", args![10, 10, 10, 10]);
    c.send(positioner, "set_anchor", args![8u32]);
    c.send(positioner, "set_gravity", args![8u32]);
    let popup = c.send(xdg_surface, "get_popup", args![None::<Id>, positioner]);
    c.send(l.layer, "get_popup", args![popup]);
    c.send(surface, "commit", args![]);
    let i = c.try_wait(|e| e.is(xdg_surface, "configure")).expect("popup configure");
    let serial = c.events[i].uint(0);
    let e = c.last(popup, "configure").unwrap();
    assert_eq!((e.int(0), e.int(1), e.int(2), e.int(3)), (20, 20, 50, 40));
    c.send(xdg_surface, "ack_configure", args![serial]);
    commit_buffer(&mut c, &g, surface, (50, 40), BLUE);
    let mut probe = Probe::new(&comp);
    probe.present();
    assert_eq!(rgb(&comp, 1, (625, 525)), 0x0000ff);
    assert_eq!(rgb(&comp, 1, (615, 515)), 0x00ff00);
}

#[test]
fn exclusive_keyboard_layer_takes_focus_and_returns_it() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(w.surface));
    let l = Layer::mapped(&mut c, &g, shell, Spec { anchor: TOP, keyboard: 1, ..Default::default() }, GREEN);
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(l.surface));
    comp.click(1, (100.0, 300.0));
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(l.surface), "exclusive focus is not taken away by clicks");
    c.send(l.layer, "destroy", args![]);
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(w.surface));
}

#[test]
fn on_demand_keyboard_layer_gets_focus_when_clicked() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let l = Layer::mapped(&mut c, &g, shell, Spec { anchor: TOP | LEFT, keyboard: 2, ..Default::default() }, GREEN);
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(w.surface));
    comp.click(1, (10.0, 10.0));
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(l.surface));
    comp.click(1, (300.0, 300.0));
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(w.surface));
}

#[test]
fn zero_size_without_opposite_anchors_is_invalid_size() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let l = Layer::new(&mut c, &g, shell, Spec { anchor: TOP | LEFT, size: (0, 30), ..Default::default() });
    c.expect_error(l.layer, "zwlr_layer_surface_v1", "error.invalid_size");
    comp.alive_and_serving();
}

#[test]
fn layer_buffer_before_the_first_ack_is_invalid_surface_state() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let l = Layer::new(&mut c, &g, shell, Spec { anchor: TOP, ..Default::default() });
    c.ok();
    commit_buffer(&mut c, &g, l.surface, (50, 50), GREEN);
    c.expect_error(l.layer, "zwlr_layer_surface_v1", "error.invalid_surface_state");
    comp.alive_and_serving();
}

#[test]
fn layer_shell_rejects_invalid_arguments() {
    let comp = Compositor::new();
    {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let shell = layer_shell(&mut c);
        let surface = g.surface(&mut c);
        c.send(shell, "get_layer_surface", args![surface, None::<Id>, 4u32, "test"]);
        c.expect_error(shell, "zwlr_layer_shell_v1", "error.invalid_layer");
    }
    {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let shell = layer_shell(&mut c);
        let surface = g.surface(&mut c);
        let layer = c.send(shell, "get_layer_surface", args![surface, None::<Id>, 2u32, "test"]);
        c.send(layer, "set_anchor", args![16u32]);
        c.expect_error(layer, "zwlr_layer_surface_v1", "error.invalid_anchor");
    }
    {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let shell = layer_shell(&mut c);
        let surface = g.surface(&mut c);
        let layer = c.send(shell, "get_layer_surface", args![surface, None::<Id>, 2u32, "test"]);
        c.send(layer, "set_keyboard_interactivity", args![3u32]);
        c.expect_error(layer, "zwlr_layer_surface_v1", "error.invalid_keyboard_interactivity");
    }
    {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let shell = c.bind("zwlr_layer_shell_v1", 3);
        let surface = g.surface(&mut c);
        let layer = c.send(shell, "get_layer_surface", args![surface, None::<Id>, 2u32, "test"]);
        c.send(layer, "set_keyboard_interactivity", args![2u32]);
        c.expect_error(layer, "zwlr_layer_surface_v1", "error.invalid_keyboard_interactivity");
    }
    comp.alive_and_serving();
}

#[test]
fn layer_surface_for_a_surface_with_a_buffer_is_already_constructed() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let surface = g.surface(&mut c);
    commit_buffer(&mut c, &g, surface, (10, 10), GREEN);
    c.send(shell, "get_layer_surface", args![surface, None::<Id>, 2u32, "test"]);
    c.expect_error(shell, "zwlr_layer_shell_v1", "error.already_constructed");
    comp.alive_and_serving();
}

#[test]
fn layer_surface_for_a_toplevel_is_a_role_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let shell = layer_shell(&mut c);
    let w = Window::unmapped(&mut c, &g);
    c.send(shell, "get_layer_surface", args![w.surface, None::<Id>, 2u32, "test"]);
    c.expect_error(shell, "zwlr_layer_shell_v1", "error.role");
    comp.alive_and_serving();
}

struct Locker {
    c: Client,
    g: Globals,
    lock: Id,
    dummy: Id,
}

impl Locker {
    fn new(comp: &Compositor) -> Locker {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let manager = c.bind_latest("ext_session_lock_manager_v1");
        let lock = c.send(manager, "lock", args![]);
        let dummy = g.surface(&mut c);
        Locker { c, g, lock, dummy }
    }

    fn poke(&mut self) {
        self.c.send(self.dummy, "frame", args![]);
        self.c.send(self.dummy, "commit", args![]);
    }

    fn wait_locked(&mut self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while self.c.count(self.lock, "locked") == 0 {
            assert!(std::time::Instant::now() < deadline, "never locked");
            self.poke();
            self.c.ok();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn surface(&mut self, output: Id) -> (Id, Id) {
        let surface = self.g.surface(&mut self.c);
        let lock_surface = self.c.send(self.lock, "get_lock_surface", args![surface, output]);
        (surface, lock_surface)
    }

    fn map(&mut self, output: Id, color: u32) -> (Id, (i32, i32)) {
        let (surface, lock_surface) = self.surface(output);
        let i = self.c.try_wait(|e| e.is(lock_surface, "configure")).expect("lock surface configure");
        let e = &self.c.events[i];
        let (serial, size) = (e.uint(0), (e.int(1), e.int(2)));
        self.c.send(lock_surface, "ack_configure", args![serial]);
        let buffer = self.g.shm.buffer(&mut self.c, size, color);
        self.c.send(surface, "attach", args![buffer, 0, 0]);
        self.c.send(surface, "damage_buffer", args![0, 0, size.0, size.1]);
        frame(&mut self.c, surface);
        (surface, size)
    }

    fn output(&mut self) -> Id {
        self.c.bind("wl_output", 4)
    }
}

#[test]
fn locked_is_sent_only_after_every_output_shows_the_lock() {
    let comp =
        Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], manual_vblank: true, ..Default::default() });
    let mut locker = Locker::new(&comp);
    let outputs = bind_outputs(&mut locker.c);
    for (output, _) in &outputs {
        let (surface, lock_surface) = locker.surface(*output);
        let e = locker.c.wait(|e| e.is(lock_surface, "configure"));
        let (serial, size) = (e.uint(0), (e.int(1), e.int(2)));
        locker.c.send(lock_surface, "ack_configure", args![serial]);
        commit_buffer(&mut locker.c, &locker.g, surface, size, BLUE);
    }
    sync(&mut locker.c);
    assert_eq!(locker.c.count(locker.lock, "locked"), 0);
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(40));
        comp.vblank(1);
        sync(&mut locker.c);
    }
    assert_eq!(locker.c.count(locker.lock, "locked"), 0, "output 2 has not shown a locked frame yet");
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(40));
        comp.vblank(2);
        sync(&mut locker.c);
        if locker.c.count(locker.lock, "locked") > 0 {
            return;
        }
    }
    panic!("never locked");
}

#[test]
fn lock_hides_windows_and_shows_lock_surfaces() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    Window::new(&mut c, &g, RED);
    let mut locker = Locker::new(&comp);
    locker.wait_locked();
    let mut probe = Probe::new(&comp);
    probe.present();
    assert_eq!(rgb(&comp, 1, (10, 10)), BLACK);
    let output = locker.output();
    let (_, size) = locker.map(output, BLUE);
    assert_eq!(size, (800, 600));
    assert_eq!(rgb(&comp, 1, (10, 10)), 0x0000ff);
}

#[test]
fn lock_surfaces_are_sized_to_their_outputs() {
    let comp = two_outputs();
    let mut locker = Locker::new(&comp);
    let outputs = bind_outputs(&mut locker.c);
    locker.wait_locked();
    let (_, first) = locker.map(output_named(&outputs, "HEADLESS-1"), BLUE);
    let (_, second) = locker.map(output_named(&outputs, "HEADLESS-2"), GREEN);
    assert_eq!((first, second), ((800, 600), (640, 480)));
    assert_eq!(rgb(&comp, 1, (10, 10)), 0x0000ff);
    assert_eq!(rgb(&comp, 2, (10, 10)), 0x00ff00);
}

#[test]
fn lock_surface_protocol_errors() {
    let comp = Compositor::new();
    {
        let mut l = Locker::new(&comp);
        let output = l.output();
        let (surface, lock_surface) = l.surface(output);
        commit_buffer(&mut l.c, &l.g, surface, (800, 600), BLUE);
        l.c.expect_error(lock_surface, "ext_session_lock_surface_v1", "error.commit_before_first_ack");
    }
    {
        let mut l = Locker::new(&comp);
        let output = l.output();
        let (surface, lock_surface) = l.surface(output);
        let serial = l.c.wait(|e| e.is(lock_surface, "configure")).uint(0);
        l.c.send(lock_surface, "ack_configure", args![serial]);
        commit_buffer(&mut l.c, &l.g, surface, (100, 100), BLUE);
        l.c.expect_error(lock_surface, "ext_session_lock_surface_v1", "error.dimensions_mismatch");
    }
    {
        let mut l = Locker::new(&comp);
        let output = l.output();
        let (surface, lock_surface) = l.surface(output);
        let serial = l.c.wait(|e| e.is(lock_surface, "configure")).uint(0);
        l.c.send(lock_surface, "ack_configure", args![serial]);
        l.c.send(surface, "commit", args![]);
        l.c.expect_error(lock_surface, "ext_session_lock_surface_v1", "error.null_buffer");
    }
    {
        let mut l = Locker::new(&comp);
        let output = l.output();
        let (_, lock_surface) = l.surface(output);
        let serial = l.c.wait(|e| e.is(lock_surface, "configure")).uint(0);
        l.c.send(lock_surface, "ack_configure", args![serial.wrapping_add(100)]);
        l.c.expect_error(lock_surface, "ext_session_lock_surface_v1", "error.invalid_serial");
    }
    {
        let mut l = Locker::new(&comp);
        let output = l.output();
        l.surface(output);
        l.surface(output);
        l.c.expect_error(l.lock, "ext_session_lock_v1", "error.duplicate_output");
    }
    comp.alive_and_serving();
}

#[test]
fn unlock_before_locked_is_invalid_unlock() {
    let comp = Compositor::with(Options { manual_vblank: true, ..Default::default() });
    let mut l = Locker::new(&comp);
    l.c.send(l.lock, "unlock_and_destroy", args![]);
    l.c.expect_error(l.lock, "ext_session_lock_v1", "error.invalid_unlock");
    comp.alive_and_serving();
}

#[test]
fn destroy_after_locked_is_invalid_destroy() {
    let comp = Compositor::new();
    let mut l = Locker::new(&comp);
    l.wait_locked();
    l.c.send(l.lock, "destroy", args![]);
    l.c.expect_error(l.lock, "ext_session_lock_v1", "error.invalid_destroy");
    comp.alive_and_serving();
}

#[test]
fn locker_death_keeps_the_session_locked() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    {
        let mut l = Locker::new(&comp);
        l.wait_locked();
        let output = l.output();
        l.map(output, BLUE);
    }
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 10)), BLACK);
    sync(&mut c);
    let mark = c.mark();
    comp.click(1, (100.0, 100.0));
    comp.tap_key(KEY_A);
    sync(&mut c);
    assert!(
        c.since(mark).iter().all(|e| e.obj != seat.pointer && e.obj != seat.keyboard || e.name == "leave"),
        "{:?}",
        c.since(mark)
    );
    assert_ne!(seat.keyboard_focus(&c), Some(w.surface));
    let _b = Window::unmapped(&mut c, &g).map_nowait(&mut c, &g, GREEN);
    probe.present();
    assert_eq!(rgb(&comp, 1, (10, 10)), BLACK);
}

#[test]
fn second_locker_is_finished_while_the_first_is_alive() {
    let comp = Compositor::new();
    let mut first = Locker::new(&comp);
    first.wait_locked();
    let mut second = Locker::new(&comp);
    second.c.wait(|e| e.is(second.lock, "finished"));
    sync(&mut second.c);
    assert_eq!(second.c.count(second.lock, "locked"), 0);
    second.c.send(second.lock, "destroy", args![]);
    second.c.ok();
    first.c.ok();
}

#[test]
fn new_locker_takes_over_after_the_first_dies_and_can_unlock() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    {
        let mut first = Locker::new(&comp);
        first.wait_locked();
    }
    let mut probe = Probe::new(&comp);
    probe.settle();
    sync(&mut c);
    assert_ne!(seat.keyboard_focus(&c), Some(w.surface));
    let mut second = Locker::new(&comp);
    second.wait_locked();
    assert_eq!(second.c.count(second.lock, "finished"), 0);
    second.c.send(second.lock, "unlock_and_destroy", args![]);
    second.c.ok();
    probe.settle();
    assert_eq!(rgb(&comp, 1, (10, 10)), 0xff0000);
    sync(&mut c);
    assert_eq!(seat.keyboard_focus(&c), Some(w.surface));
}

#[test]
fn input_goes_only_to_lock_surfaces_while_locked() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    comp.input(motion(1, 100.0, 100.0));
    sync(&mut c);
    assert_eq!(seat.pointer_focus(&c), Some(w.surface));
    let mut l = Locker::new(&comp);
    let lseat = Seat::new(&mut l.c);
    l.wait_locked();
    let output = l.output();
    let (surface, _) = l.map(output, BLUE);
    sync(&mut c);
    assert_eq!(seat.pointer_focus(&c), None);
    assert_eq!(seat.keyboard_focus(&c), None);
    let mark = c.mark();
    comp.click(1, (200.0, 200.0));
    comp.tap_key(KEY_A);
    sync(&mut c);
    sync(&mut l.c);
    assert!(c.since(mark).iter().all(|e| e.obj != seat.pointer && e.obj != seat.keyboard), "{:?}", c.since(mark));
    assert_eq!(lseat.pointer_focus(&l.c), Some(surface));
    assert_eq!(lseat.keyboard_focus(&l.c), Some(surface));
    assert!(l.c.count(lseat.pointer, "button") >= 2);
    assert!(l.c.count(lseat.keyboard, "key") >= 2);
    l.c.send(l.lock, "unlock_and_destroy", args![]);
    l.c.ok();
    sync(&mut c);
    wait_cfg(&mut c, &w, |cfg| cfg.states.contains(&ACTIVATED));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while seat.keyboard_focus(&c) != Some(w.surface) {
        assert!(std::time::Instant::now() < deadline, "keyboard focus did not return");
        c.ok();
    }
}

#[test]
fn lock_dismisses_popups() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let surface = g.surface(&mut c);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    let positioner = c.send(g.wm_base, "create_positioner", args![]);
    c.send(positioner, "set_size", args![50, 40]);
    c.send(positioner, "set_anchor_rect", args![10, 10, 10, 10]);
    let popup = c.send(xdg_surface, "get_popup", args![w.xdg_surface, positioner]);
    c.send(surface, "commit", args![]);
    let serial = c.wait(|e| e.is(xdg_surface, "configure")).uint(0);
    c.send(xdg_surface, "ack_configure", args![serial]);
    commit_buffer(&mut c, &g, surface, (50, 40), BLUE);
    c.ok();
    let mut l = Locker::new(&comp);
    l.wait_locked();
    c.wait(|e| e.is(popup, "popup_done"));
}

#[test]
fn lock_surface_for_a_just_removed_output_is_not_an_error() {
    let mut comp = two_outputs();
    let mut l = Locker::new(&comp);
    let outputs = bind_outputs(&mut l.c);
    l.wait_locked();
    l.map(output_named(&outputs, "HEADLESS-1"), BLUE);
    comp.remove_output(2);
    l.surface(output_named(&outputs, "HEADLESS-2"));
    l.c.ok();
    l.c.send(l.lock, "unlock_and_destroy", args![]);
    l.c.ok();
}

#[test]
fn lock_survives_output_hotplug() {
    let mut comp = Compositor::new();
    let mut l = Locker::new(&comp);
    l.wait_locked();
    let output = l.output();
    l.map(output, BLUE);
    comp.add_output(2, (640, 480));
    let mut probe = Probe::new(&comp);
    probe.settle();
    assert_eq!(rgb(&comp, 2, (10, 10)), BLACK, "a new output shows the locked background");
    assert_eq!(rgb(&comp, 1, (10, 10)), 0x0000ff);
}

#[test]
fn lock_of_an_unchanged_screen_is_confirmed() {
    let comp = Compositor::new();
    let mut probe = Probe::new(&comp);
    probe.settle();
    let mut c = comp.connect();
    let manager = c.bind_latest("ext_session_lock_manager_v1");
    let lock = c.send(manager, "lock", args![]);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while c.count(lock, "locked") == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "locked was never sent although the black lock screen is displayed"
        );
        c.ok();
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn xdg_output_reports_logical_geometry_and_name() {
    let comp = two_outputs();
    let mut c = comp.connect();
    let outputs = bind_outputs(&mut c);
    let manager = c.bind_latest("zxdg_output_manager_v1");
    for (output, name) in &outputs {
        let xdg = c.send(manager, "get_xdg_output", args![*output]);
        let mark = c.mark();
        c.wait(|e| e.is(*output, "done"));
        let events = c.since(mark);
        let position = events.iter().find(|e| e.is(xdg, "logical_position")).expect("logical_position");
        let size = events.iter().find(|e| e.is(xdg, "logical_size")).expect("logical_size");
        let reported = events.iter().find(|e| e.is(xdg, "name")).expect("name");
        assert_eq!(reported.str(0), Some(name.as_str()));
        let expected = if name == "HEADLESS-1" { ((0, 0), (800, 600)) } else { ((800, 0), (640, 480)) };
        assert_eq!(((position.int(0), position.int(1)), (size.int(0), size.int(1))), expected);
    }
}

#[test]
fn xdg_output_v1_ends_with_its_own_done() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let output = c.bind("wl_output", 4);
    let manager = c.bind("zxdg_output_manager_v1", 1);
    c.ok();
    let xdg = c.send(manager, "get_xdg_output", args![output]);
    c.wait(|e| e.is(xdg, "done"));
    assert!(c.last(xdg, "logical_size").is_some());
    assert_eq!(c.count(xdg, "name"), 0, "name is v2+");
}

#[test]
fn xdg_output_sends_a_description() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let output = c.bind("wl_output", 4);
    let manager = c.bind_latest("zxdg_output_manager_v1");
    c.ok();
    let xdg = c.send(manager, "get_xdg_output", args![output]);
    c.wait(|e| e.is(output, "done"));
    assert!(c.last(xdg, "description").is_some(), "description must still be sent (v2+)");
}

#[test]
fn xdg_output_follows_output_changes() {
    let mut comp = Compositor::new();
    let mut c = comp.connect();
    let output = c.bind("wl_output", 4);
    let manager = c.bind_latest("zxdg_output_manager_v1");
    let xdg = c.send(manager, "get_xdg_output", args![output]);
    c.wait(|e| e.is(output, "done"));
    comp.add_output(2, (640, 480));
    comp.remove_output(1);
    sync(&mut c);
    comp.alive_and_serving();
    let _ = xdg;
}
