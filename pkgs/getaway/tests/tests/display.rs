use getaway_tests::{headless::output_info, *};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use server::OutputConfig;
use std::{
    os::fd::{AsFd, OwnedFd},
    time::{Duration, Instant},
};
use wm::Theme;

const BG: u32 = 0xff303030;
const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;
const YELLOW: u32 = 0xffffff00;
const CYAN: u32 = 0xff00ffff;
const MAGENTA: u32 = 0xffff00ff;

const FULLSCREEN: u32 = 2;
const SUSPENDED: u32 = 9;

const KEY_LEFTMETA: u32 = 125;
const KEY_F: u32 = 33;
const KEY_1: u32 = 2;
const KEY_2: u32 = 3;

const ANCHOR_TOP: u32 = 1;
const ANCHOR_BOTTOM: u32 = 2;
const ANCHOR_LEFT: u32 = 4;
const ANCHOR_RIGHT: u32 = 8;
const LAYER_BACKGROUND: u32 = 0;
const LAYER_BOTTOM: u32 = 1;
const LAYER_TOP: u32 = 2;
const LAYER_OVERLAY: u32 = 3;

const VSYNC: u32 = 1;

fn compositor(options: Options) -> Compositor {
    static NO_CURSOR_THEME: std::sync::Once = std::sync::Once::new();
    NO_CURSOR_THEME.call_once(|| unsafe {
        std::env::set_var("XCURSOR_PATH", "/nonexistent/getaway-tests");
        std::env::set_var("XCURSOR_THEME", "getaway-tests-none");
    });
    Compositor::with(options)
}

// Frame inspection

struct Snap {
    w: i32,
    h: i32,
    px: Vec<u32>,
}

impl Snap {
    fn at(&self, x: i32, y: i32) -> u32 {
        self.px[(y * self.w + x) as usize] & 0xffffff
    }
}

fn snapshot(comp: &Compositor, output: u32) -> Option<Snap> {
    let ((w, h), px) = comp.frame(output)?;
    Some(Snap { w, h, px })
}

fn mismatches(snap: &Snap, region: (i32, i32, i32, i32), want: &dyn Fn(i32, i32) -> Option<u32>) -> Vec<String> {
    let mut bad = vec![];
    let (x0, y0, w, h) = region;
    for y in y0.max(0)..(y0 + h).min(snap.h) {
        for x in x0.max(0)..(x0 + w).min(snap.w) {
            let Some(want) = want(x, y) else { continue };
            let got = snap.at(x, y);
            if got != want & 0xffffff {
                bad.push(format!("({x},{y}) {got:06x} != {:06x}", want & 0xffffff));
            }
        }
    }
    bad
}

fn expect_region(
    comp: &Compositor,
    output: u32,
    region: (i32, i32, i32, i32),
    what: &str,
    want: impl Fn(i32, i32) -> Option<u32>,
) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let bad = match snapshot(comp, output) {
            Some(snap) => mismatches(&snap, region, &want),
            None => vec!["no frame".into()],
        };
        if bad.is_empty() {
            return;
        }
        if Instant::now() > deadline {
            panic!("{what}: {} pixels differ on output {output}, e.g. {:?}", bad.len(), &bad[..bad.len().min(8)]);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn expect_frame(comp: &Compositor, output: u32, what: &str, want: impl Fn(i32, i32) -> Option<u32>) {
    expect_region(comp, output, (0, 0, i32::MAX / 2, i32::MAX / 2), what, want);
}

fn expect_pixel(comp: &Compositor, output: u32, at: (i32, i32), want: u32, what: &str) {
    expect_region(comp, output, (at.0, at.1, 1, 1), what, |_, _| Some(want));
}

fn expect_near(comp: &Compositor, output: u32, at: (i32, i32), want: u32, tolerance: u32, what: &str) {
    let close = |got: u32| (0..3).all(|i| ((got >> (8 * i)) & 0xff).abs_diff((want >> (8 * i)) & 0xff) <= tolerance);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let got = comp.frame_size(output).map(|_| comp.pixel(output, at) & 0xffffff);
        if got.is_some_and(close) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: pixel {at:?} is {got:06x?}, expected about {:06x}",
            want & 0xffffff
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn expect_frame_size(comp: &Compositor, output: u32, size: (i32, i32)) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while comp.frame_size(output) != Some(size) {
        assert!(Instant::now() < deadline, "output {output} frame is {:?}, expected {size:?}", comp.frame_size(output));
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn painter(rects: Vec<(i32, i32, i32, i32, u32)>, background: u32) -> impl Fn(i32, i32) -> Option<u32> {
    move |x, y| {
        let hit = rects.iter().rev().find(|r| x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3);
        Some(hit.map_or(background, |r| r.4))
    }
}

fn settle() {
    std::thread::sleep(Duration::from_millis(200));
}

// Test images

fn block_color(bx: i32, by: i32) -> u32 {
    0xff000000 | (((0x10 + bx * 0x18) as u32 & 0xff) << 16) | (((0x10 + by * 0x18) as u32 & 0xff) << 8) | 0x55
}

fn unique(x: i32, y: i32) -> u32 {
    let (x, y) = (x as u32, y as u32);
    0xff000000 | ((x & 0xff) << 16) | ((y & 0xff) << 8) | (((x >> 8) & 0xf) << 4) | ((y >> 8) & 0xf)
}

#[derive(Clone, Copy)]
struct Blocks {
    size: (i32, i32),
    block: i32,
}

impl Blocks {
    fn pixel(&self, x: i32, y: i32) -> u32 {
        block_color(x / self.block, y / self.block)
    }

    fn sample(&self, (x, y): (f64, f64), margin: f64) -> Option<u32> {
        let near = |v: f64| {
            let b = f64::from(self.block);
            (v - (v / b).round() * b).abs() < margin
        };
        if margin > 0.0 && (near(x) || near(y)) {
            return None;
        }
        let (ix, iy) = (x.floor() as i32, y.floor() as i32);
        if ix < 0 || iy < 0 || ix >= self.size.0 || iy >= self.size.1 {
            return Some(0xdeadbeef);
        }
        Some(self.pixel(ix, iy))
    }
}

fn to_buffer(transform: u32, (w, h): (f64, f64), (x, y): (f64, f64)) -> (f64, f64) {
    match transform {
        0 => (x, y),
        1 => (y, w - x),
        2 => (w - x, h - y),
        3 => (h - y, x),
        4 => (w - x, y),
        5 => (y, x),
        6 => (x, h - y),
        7 => (h - y, w - x),
        _ => unreachable!(),
    }
}

fn swapped((w, h): (i32, i32), transform: u32) -> (i32, i32) {
    if transform % 2 == 1 { (h, w) } else { (w, h) }
}

fn fill(c: &mut Client, shm: Id, (w, h): (i32, i32), format: u32, color: impl Fn(i32, i32) -> u32) -> Id {
    let size = (w * h * 4) as usize;
    let fd = memfd(size, |i| color(i as i32 % w, i as i32 / w));
    let pool = c.send(shm, "create_pool", args![fd, size as i32]);
    let buffer = c.send(pool, "create_buffer", args![0, w, h, w * 4, format]);
    c.send(pool, "destroy", args![]);
    buffer
}

fn present(c: &mut Client, surface: Id) {
    let frame = c.send(surface, "frame", args![]);
    c.send(surface, "commit", args![]);
    c.wait(|e| e.is(frame, "done"));
}

// Shell helpers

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

fn wait_cfg_after(c: &mut Client, w: &Window, after: usize, f: impl Fn(&Cfg) -> bool) -> Cfg {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        c.ok();
        if let Some(cfg) = configures(c, w).into_iter().skip(after).rev().find(|cfg| f(cfg)) {
            return cfg;
        }
        assert!(Instant::now() < deadline, "no matching configure: {:?}", configures(c, w));
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_cfg(c: &mut Client, w: &Window, f: impl Fn(&Cfg) -> bool) -> Cfg {
    wait_cfg_after(c, w, 0, f)
}

fn respond(c: &mut Client, g: &Globals, w: &mut Window, cfg: &Cfg, color: u32) {
    c.send(w.xdg_surface, "ack_configure", args![cfg.serial]);
    if cfg.size.0 > 0 && cfg.size.1 > 0 {
        w.size = cfg.size;
    }
    let buffer = g.shm.buffer(c, w.size, color);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, w.size.0, w.size.1]);
    c.send(w.surface, "commit", args![]);
    c.ok();
}

fn fit(c: &mut Client, g: &Globals, w: &mut Window, color: u32) {
    c.ok();
    let cfg = configures(c, w).pop().expect("configured");
    if cfg.size.0 > 0 && cfg.size.1 > 0 && cfg.size != w.size {
        respond(c, g, w, &cfg, color);
    }
}

fn keys(comp: &Compositor, codes: &[u32]) {
    let mut events: Vec<InputEvent> = codes.iter().map(|&k| key(k, true)).collect();
    events.extend(codes.iter().rev().map(|&k| key(k, false)));
    comp.inputs(events);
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

fn xdg_geometry(c: &mut Client, output: Id) -> ((i32, i32), (i32, i32)) {
    let manager = c.bind_latest("zxdg_output_manager_v1");
    let xdg = c.send(manager, "get_xdg_output", args![output]);
    c.ok();
    let position = c.last(xdg, "logical_position").map(|e| (e.int(0), e.int(1))).expect("logical_position");
    let size = c.last(xdg, "logical_size").map(|e| (e.int(0), e.int(1))).expect("logical_size");
    (position, size)
}

struct Layer;

impl Layer {
    fn mapped(c: &mut Client, g: &Globals, layer: u32, anchor: u32, size: (u32, u32), zone: i32, color: u32) -> Layer {
        let shell = c.bind_latest("zwlr_layer_shell_v1");
        let surface = g.surface(c);
        let obj = c.send(shell, "get_layer_surface", args![surface, None::<Id>, layer, "test"]);
        c.send(obj, "set_size", args![size.0, size.1]);
        c.send(obj, "set_anchor", args![anchor]);
        c.send(obj, "set_exclusive_zone", args![zone]);
        c.send(surface, "commit", args![]);
        let e = c.wait(|e| e.is(obj, "configure"));
        let (serial, size) = (e.uint(0), (e.int(1), e.int(2)));
        c.send(obj, "ack_configure", args![serial]);
        let buffer = g.shm.buffer(c, size, color);
        c.send(surface, "attach", args![buffer, 0, 0]);
        c.send(surface, "damage_buffer", args![0, 0, size.0, size.1]);
        present(c, surface);
        Layer
    }
}

// Subsurface scenes

struct Scene {
    c: Client,
    g: Globals,
    w: Window,
}

impl Scene {
    fn new(comp: &Compositor) -> Self {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let w = Window::new(&mut c, &g, BG);
        Scene { c, g, w }
    }

    fn sub(&mut self, parent: Id, at: (i32, i32), buffer: Id) -> (Id, Id) {
        let surface = self.g.surface(&mut self.c);
        let sub = self.c.send(self.g.subcompositor, "get_subsurface", args![surface, parent]);
        self.c.send(sub, "set_position", args![at.0, at.1]);
        self.c.send(surface, "attach", args![buffer, 0, 0]);
        self.c.send(surface, "commit", args![]);
        (surface, sub)
    }

    fn solid(&mut self, parent: Id, at: (i32, i32), size: (i32, i32), color: u32) -> (Id, Id) {
        let buffer = self.g.shm.buffer(&mut self.c, size, color);
        self.sub(parent, at, buffer)
    }

    fn blocks(&mut self, image: Blocks, format: u32) -> Id {
        let shm = self.g.shm.shm;
        fill(&mut self.c, shm, image.size, format, |x, y| image.pixel(x, y))
    }

    fn present(&mut self) {
        present(&mut self.c, self.w.surface);
    }
}

fn mapped_rect(
    dst: (i32, i32, i32, i32),
    map: impl Fn(f64, f64) -> (f64, f64),
    image: Blocks,
    margin: f64,
) -> impl Fn(i32, i32) -> Option<Option<u32>> {
    move |x, y| {
        if x < dst.0 || y < dst.1 || x >= dst.0 + dst.2 || y >= dst.1 + dst.3 {
            return None;
        }
        let local = (f64::from(x - dst.0) + 0.5, f64::from(y - dst.1) + 0.5);
        Some(image.sample(map(local.0, local.1), margin))
    }
}

// Subsurfaces

#[test]
fn subsurface_trees_are_composited_in_stacking_order_at_their_offsets() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let root = s.w.surface;
    let (a, _) = s.solid(root, (100, 100), (100, 100), RED);
    let (b, b_sub) = s.solid(root, (150, 150), (100, 100), GREEN);
    let (g, g_sub) = s.solid(a, (40, 40), (30, 30), BLUE);
    let (y, _) = s.solid(g, (-50, -50), (20, 20), YELLOW);
    for surface in [y, g, a, b] {
        s.c.send(surface, "commit", args![]);
    }
    s.present();
    let before = vec![
        (100, 100, 100, 100, RED),
        (140, 140, 30, 30, BLUE),
        (90, 90, 20, 20, YELLOW),
        (150, 150, 100, 100, GREEN),
    ];
    expect_frame(&comp, 1, "nested subsurfaces", painter(before, BG));
    s.c.send(b_sub, "place_below", args![root]);
    s.c.send(g_sub, "place_below", args![a]);
    s.c.send(a, "commit", args![]);
    s.present();
    let after = vec![(90, 90, 20, 20, YELLOW), (140, 140, 30, 30, BLUE), (100, 100, 100, 100, RED)];
    expect_frame(&comp, 1, "restacked subsurfaces", painter(after, BG));
    s.c.send(g_sub, "set_position", args![120, 0]);
    s.c.send(a, "commit", args![]);
    s.present();
    let moved = vec![(100, 100, 100, 100, RED), (220, 100, 30, 30, BLUE), (170, 50, 20, 20, YELLOW)];
    expect_frame(&comp, 1, "moved subtree", painter(moved, BG));
}

#[test]
fn subsurfaces_are_clipped_to_their_window_tile() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let mut left = Window::new(&mut c, &g, RED);
    let mut right = Window::new(&mut c, &g, BLUE);
    for w in [&left, &right] {
        c.send(w.xdg_surface, "set_window_geometry", args![0, 0, 400, 600]);
    }
    fit(&mut c, &g, &mut left, RED);
    fit(&mut c, &g, &mut right, BLUE);
    assert_eq!((left.size, right.size), ((400, 600), (400, 600)));
    for (parent, at, color) in [(left.surface, (350, 100), GREEN), (right.surface, (-50, 300), YELLOW)] {
        let surface = g.surface(&mut c);
        let sub = c.send(g.subcompositor, "get_subsurface", args![surface, parent]);
        c.send(sub, "set_position", args![at.0, at.1]);
        let buffer = g.shm.buffer(&mut c, (100, 50), color);
        c.send(surface, "attach", args![buffer, 0, 0]);
        c.send(surface, "commit", args![]);
        c.send(parent, "commit", args![]);
    }
    c.ok();
    let want = |x: i32, y: i32| {
        Some(match (x < 400, x >= 350 && x < 450) {
            (true, true) if (100..150).contains(&y) => GREEN,
            (false, true) if (300..350).contains(&y) => YELLOW,
            (true, _) => RED,
            (false, _) => BLUE,
        })
    };
    expect_frame(&comp, 1, "subsurfaces must not paint over the neighbouring tile", want);
}

// Viewporter

#[test]
fn viewport_crop_and_upscale_sample_the_cropped_texels() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let image = Blocks { size: (64, 48), block: 8 };
    let buffer = s.blocks(image, XRGB8888);
    let root = s.w.surface;
    let (child, _) = s.sub(root, (100, 100), buffer);
    let viewporter = s.c.bind_latest("wp_viewporter");
    let viewport = s.c.send(viewporter, "get_viewport", args![child]);
    s.c.send(viewport, "set_source", args![16.0, 8.0, 32.0, 24.0]);
    s.c.send(viewport, "set_destination", args![64, 48]);
    s.c.send(child, "commit", args![]);
    s.present();
    let inside = mapped_rect((100, 100, 64, 48), |x, y| (16.0 + x / 2.0, 8.0 + y / 2.0), image, 1.0);
    expect_frame(&comp, 1, "2x viewport", |x, y| inside(x, y).unwrap_or(Some(BG)));
}

#[test]
fn viewport_downscale_and_fractional_source_sample_the_right_texels() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let image = Blocks { size: (64, 48), block: 8 };
    let root = s.w.surface;
    let viewporter = s.c.bind_latest("wp_viewporter");
    let a = s.blocks(image, XRGB8888);
    let (half, _) = s.sub(root, (100, 100), a);
    let viewport = s.c.send(viewporter, "get_viewport", args![half]);
    s.c.send(viewport, "set_destination", args![32, 24]);
    s.c.send(half, "commit", args![]);
    let b = s.blocks(image, XRGB8888);
    let (frac, _) = s.sub(root, (300, 100), b);
    let viewport = s.c.send(viewporter, "get_viewport", args![frac]);
    s.c.send(viewport, "set_source", args![4.5, 12.25, 40.0, 30.0]);
    s.c.send(viewport, "set_destination", args![80, 60]);
    s.c.send(frac, "commit", args![]);
    s.present();
    let small = mapped_rect((100, 100, 32, 24), |x, y| (x * 2.0, y * 2.0), image, 1.5);
    let cropped = mapped_rect((300, 100, 80, 60), |x, y| (4.5 + x / 2.0, 12.25 + y / 2.0), image, 1.0);
    expect_frame(&comp, 1, "downscaled and fractional viewports", |x, y| {
        small(x, y).or_else(|| cropped(x, y)).unwrap_or(Some(BG))
    });
}

// Buffer scale and transform

#[test]
fn all_buffer_transforms_map_an_asymmetric_image() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let image = Blocks { size: (48, 32), block: 8 };
    let root = s.w.surface;
    let mut expected = vec![];
    for t in 0..8u32 {
        let buffer = s.blocks(image, XRGB8888);
        let at = (20 + t as i32 * 70, 100);
        let (child, _) = s.sub(root, at, buffer);
        s.c.send(child, "set_buffer_transform", args![t as i32]);
        s.c.send(child, "commit", args![]);
        let (w, h) = swapped(image.size, t);
        expected.push(mapped_rect(
            (at.0, at.1, w, h),
            move |x, y| to_buffer(t, (w.into(), h.into()), (x, y)),
            image,
            0.0,
        ));
    }
    s.present();
    expect_frame(&comp, 1, "buffer transforms 0-7", |x, y| expected.iter().find_map(|f| f(x, y)).unwrap_or(Some(BG)));
}

#[test]
fn buffer_transforms_with_a_viewport_source_crop_the_transformed_buffer() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let image = Blocks { size: (48, 32), block: 8 };
    let root = s.w.surface;
    let viewporter = s.c.bind_latest("wp_viewporter");
    let mut expected = vec![];
    for t in 0..8u32 {
        let buffer = s.blocks(image, XRGB8888);
        let at = (20 + t as i32 * 70, 100);
        let (child, _) = s.sub(root, at, buffer);
        s.c.send(child, "set_buffer_transform", args![t as i32]);
        let viewport = s.c.send(viewporter, "get_viewport", args![child]);
        s.c.send(viewport, "set_source", args![8.0, 4.0, 16.0, 24.0]);
        s.c.send(viewport, "set_destination", args![32, 48]);
        s.c.send(child, "commit", args![]);
        let (w, h) = swapped(image.size, t);
        let map = move |x: f64, y: f64| to_buffer(t, (w.into(), h.into()), (8.0 + x / 2.0, 4.0 + y / 2.0));
        expected.push(mapped_rect((at.0, at.1, 32, 48), map, image, 1.0));
    }
    s.present();
    expect_frame(&comp, 1, "cropped transformed buffers", |x, y| {
        expected.iter().find_map(|f| f(x, y)).unwrap_or(Some(BG))
    });
}

fn scale_two(_: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    OutputConfig { enabled: true, scale: Some(2.0), ..Default::default() }
}

fn scale_one_and_a_half(_: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    OutputConfig { enabled: true, scale: Some(1.5), ..Default::default() }
}

#[test]
fn buffer_scale_and_transforms_are_pixel_exact_on_a_scale_two_output() {
    let comp = compositor(Options { config: scale_two, ..Default::default() });
    let mut s = Scene::new(&comp);
    assert_eq!(s.w.size, (400, 300));
    let image = Blocks { size: (48, 32), block: 8 };
    let root = s.w.surface;
    let mut expected = vec![];
    for t in 0..8u32 {
        let buffer = s.blocks(image, XRGB8888);
        let at = (10 + t as i32 * 40, 50);
        let (child, _) = s.sub(root, at, buffer);
        s.c.send(child, "set_buffer_transform", args![t as i32]);
        s.c.send(child, "set_buffer_scale", args![2]);
        s.c.send(child, "commit", args![]);
        let (w, h) = swapped(image.size, t);
        let dst = (at.0 * 2, at.1 * 2, w, h);
        expected.push(mapped_rect(dst, move |x, y| to_buffer(t, (w.into(), h.into()), (x, y)), image, 0.0));
    }
    s.present();
    expect_frame(&comp, 1, "scale 2 buffers on a scale 2 output", |x, y| {
        expected.iter().find_map(|f| f(x, y)).unwrap_or(Some(BG))
    });
}

#[test]
fn buffer_scale_downscales_on_a_scale_one_output() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let image = Blocks { size: (96, 64), block: 8 };
    let root = s.w.surface;
    let a = s.blocks(image, XRGB8888);
    let (two, _) = s.sub(root, (100, 100), a);
    s.c.send(two, "set_buffer_scale", args![2]);
    s.c.send(two, "commit", args![]);
    let b = s.blocks(image, XRGB8888);
    let (four, _) = s.sub(root, (300, 100), b);
    s.c.send(four, "set_buffer_scale", args![4]);
    s.c.send(four, "commit", args![]);
    s.present();
    let half = mapped_rect((100, 100, 48, 32), |x, y| (x * 2.0, y * 2.0), image, 1.5);
    let quarter = mapped_rect((300, 100, 24, 16), |x, y| (x * 4.0, y * 4.0), image, 2.5);
    expect_frame(&comp, 1, "buffer scales 2 and 4", |x, y| half(x, y).or_else(|| quarter(x, y)).unwrap_or(Some(BG)));
}

// Output scale

fn preferred(c: &Client, surface: Id) -> Option<i32> {
    c.last(surface, "preferred_buffer_scale").map(|e| e.int(0))
}

#[test]
fn scale_two_output_shows_a_scale_two_buffer_one_to_one() {
    let comp = compositor(Options { config: scale_two, ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let outputs = bind_outputs(&mut c);
    assert_eq!(c.last(outputs[0].0, "scale").map(|e| e.int(0)), Some(2));
    let w = Window::new(&mut c, &g, BG);
    assert_eq!(w.size, (400, 300));
    let fractional = c.bind_latest("wp_fractional_scale_manager_v1");
    let fs = c.send(fractional, "get_fractional_scale", args![w.surface]);
    c.ok();
    assert_eq!(c.last(fs, "preferred_scale").map(|e| e.uint(0)), Some(240));
    assert_eq!(preferred(&c, w.surface), Some(2));
    let shm = g.shm.shm;
    let buffer = fill(&mut c, shm, (800, 600), XRGB8888, unique);
    c.send(w.surface, "set_buffer_scale", args![2]);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, 800, 600]);
    present(&mut c, w.surface);
    expect_frame(&comp, 1, "scale 2 buffer on a scale 2 output", |x, y| Some(unique(x, y)));
}

#[test]
fn fractional_output_scale_with_a_viewport_is_one_to_one() {
    let comp = compositor(Options { config: scale_one_and_a_half, ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let outputs = bind_outputs(&mut c);
    assert_eq!(c.last(outputs[0].0, "scale").map(|e| e.int(0)), Some(2), "wl_output.scale rounds up");
    let (_, logical) = xdg_geometry(&mut c, outputs[0].0);
    assert_eq!(logical, (533, 400));
    let w = Window::new(&mut c, &g, BG);
    assert_eq!(w.size, (533, 400));
    let fractional = c.bind_latest("wp_fractional_scale_manager_v1");
    let fs = c.send(fractional, "get_fractional_scale", args![w.surface]);
    c.ok();
    assert_eq!(c.last(fs, "preferred_scale").map(|e| e.uint(0)), Some(180));
    assert_eq!(preferred(&c, w.surface), Some(2));
    let viewporter = c.bind_latest("wp_viewporter");
    let viewport = c.send(viewporter, "get_viewport", args![w.surface]);
    let shm = g.shm.shm;
    let buffer = fill(&mut c, shm, (800, 600), XRGB8888, unique);
    c.send(viewport, "set_destination", args![533, 400]);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, 800, 600]);
    present(&mut c, w.surface);
    expect_frame(&comp, 1, "800x600 buffer in a 533x400 viewport at scale 1.5", |x, y| Some(unique(x, y)));
}

#[test]
fn fractional_output_scale_upscales_scale_one_content() {
    let comp = compositor(Options { config: scale_one_and_a_half, ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, BG);
    let image = Blocks { size: (533, 400), block: 20 };
    let shm = g.shm.shm;
    let buffer = fill(&mut c, shm, image.size, XRGB8888, |x, y| image.pixel(x, y));
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, 533, 400]);
    present(&mut c, w.surface);
    let map = |x: f64, y: f64| (x * 533.0 / 800.0, y * 400.0 / 600.0);
    let all = mapped_rect((0, 0, 800, 600), map, image, 1.0);
    expect_frame(&comp, 1, "scale 1 content at scale 1.5", |x, y| all(x, y).flatten());
}

#[test]
fn subsurfaces_at_a_fractional_scale_leave_no_seams() {
    let comp = compositor(Options {
        config: |_, _| OutputConfig { enabled: true, scale: Some(1.25), ..Default::default() },
        ..Default::default()
    });
    let mut s = Scene::new(&comp);
    assert_eq!(s.w.size, (640, 480));
    let root = s.w.surface;
    let mut x = 101;
    for (i, width) in [1, 1, 2, 1, 3, 1, 1, 2, 5, 1].into_iter().enumerate() {
        let color = if i % 2 == 0 { RED } else { GREEN };
        s.solid(root, (x, 101), (width, 10), color);
        x += width;
    }
    s.present();
    let (start, end) = ((101.0f64 * 1.25).round() as i32, (f64::from(x) * 1.25).round() as i32);
    expect_pixel(&comp, 1, (start, 130), RED, "first strip subsurface");
    let snap = snapshot(&comp, 1).unwrap();
    let gaps: Vec<i32> = (start..end).filter(|&x| snap.at(x, 130) == BG & 0xffffff).collect();
    assert!(gaps.is_empty(), "background shows between adjacent subsurfaces at x {gaps:?} (strip {start}..{end})");
}

#[test]
fn output_scale_change_updates_preferred_scales_and_configures() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let outputs = bind_outputs(&mut c);
    let mut w = Window::new(&mut c, &g, BG);
    let fractional = c.bind_latest("wp_fractional_scale_manager_v1");
    let fs = c.send(fractional, "get_fractional_scale", args![w.surface]);
    c.ok();
    assert_eq!(c.last(fs, "preferred_scale").map(|e| e.uint(0)), Some(120));
    let seen = configures(&c, &w).len();
    let mut info = output_info(1, (800, 600));
    info.scale = 2.0;
    comp.change_output(info);
    let cfg = wait_cfg_after(&mut c, &w, seen, |cfg| cfg.size == (400, 300));
    c.ok();
    assert_eq!(c.last(fs, "preferred_scale").map(|e| e.uint(0)), Some(240));
    assert_eq!(preferred(&c, w.surface), Some(2));
    assert_eq!(c.last(outputs[0].0, "scale").map(|e| e.int(0)), Some(2));
    respond(&mut c, &g, &mut w, &cfg, GREEN);
    expect_frame(&comp, 1, "scale 1 buffer upscaled to the whole output", |_, _| Some(GREEN));
}

// Output transform

fn rotated<const T: u32>(_: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    OutputConfig { enabled: true, transform: T, ..Default::default() }
}

fn check_output_transform(comp: Compositor, t: u32) {
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let outputs = bind_outputs(&mut c);
    let geometry = c.last(outputs[0].0, "geometry").unwrap();
    assert_eq!(geometry.int(7), t as i32, "wl_output.geometry transform");
    let logical = swapped((800, 600), t);
    assert_eq!(xdg_geometry(&mut c, outputs[0].0).1, logical);
    let w = Window::new(&mut c, &g, BG);
    assert_eq!(w.size, logical);
    let image = Blocks { size: logical, block: 25 };
    let shm = g.shm.shm;
    let buffer = fill(&mut c, shm, logical, XRGB8888, |x, y| image.pixel(x, y));
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, logical.0, logical.1]);
    present(&mut c, w.surface);
    let hint = c.last(w.surface, "preferred_buffer_transform").map(|e| e.uint(0));
    assert_eq!(hint, (t != 0).then_some(t), "preferred_buffer_transform");
    let mut want = vec![0u32; 800 * 600];
    for ly in 0..logical.1 {
        for lx in 0..logical.0 {
            let (px, py) =
                to_buffer(t, (logical.0.into(), logical.1.into()), (f64::from(lx) + 0.5, f64::from(ly) + 0.5));
            want[py.floor() as usize * 800 + px.floor() as usize] = image.pixel(lx, ly);
        }
    }
    expect_frame(&comp, 1, &format!("output transform {t}"), |x, y| Some(want[(y * 800 + x) as usize]));
    let buffer = fill(&mut c, shm, (800, 600), XRGB8888, unique);
    c.send(w.surface, "set_buffer_transform", args![t as i32]);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, 800, 600]);
    present(&mut c, w.surface);
    expect_frame(&comp, 1, &format!("buffer transform matching output transform {t}"), |x, y| Some(unique(x, y)));
}

#[test]
fn output_rotated_90_maps_the_layout_onto_the_framebuffer() {
    check_output_transform(compositor(Options { config: rotated::<1>, ..Default::default() }), 1);
}

#[test]
fn output_rotated_180_maps_the_layout_onto_the_framebuffer() {
    check_output_transform(compositor(Options { config: rotated::<2>, ..Default::default() }), 2);
}

#[test]
fn output_rotated_270_maps_the_layout_onto_the_framebuffer() {
    check_output_transform(compositor(Options { config: rotated::<3>, ..Default::default() }), 3);
}

#[test]
fn output_flipped_maps_the_layout_onto_the_framebuffer() {
    check_output_transform(compositor(Options { config: rotated::<4>, ..Default::default() }), 4);
}

#[test]
fn output_flipped_90_maps_the_layout_onto_the_framebuffer() {
    check_output_transform(compositor(Options { config: rotated::<5>, ..Default::default() }), 5);
}

#[test]
fn output_flipped_180_maps_the_layout_onto_the_framebuffer() {
    check_output_transform(compositor(Options { config: rotated::<6>, ..Default::default() }), 6);
}

#[test]
fn output_flipped_270_maps_the_layout_onto_the_framebuffer() {
    check_output_transform(compositor(Options { config: rotated::<7>, ..Default::default() }), 7);
}

#[test]
fn rotated_scaled_output_places_subsurfaces_in_logical_coordinates() {
    let comp = compositor(Options {
        config: |_, _| OutputConfig { enabled: true, scale: Some(2.0), transform: 1, ..Default::default() },
        ..Default::default()
    });
    let mut s = Scene::new(&comp);
    assert_eq!(s.w.size, (300, 400));
    let root = s.w.surface;
    s.solid(root, (10, 20), (30, 40), RED);
    s.present();
    let mut want = vec![BG; 800 * 600];
    for ly in 40..120 {
        for lx in 20..80 {
            let (px, py) = to_buffer(1, (600.0, 800.0), (f64::from(lx) + 0.5, f64::from(ly) + 0.5));
            want[py.floor() as usize * 800 + px.floor() as usize] = RED;
        }
    }
    expect_frame(&comp, 1, "subsurface on a rotated scale 2 output", |x, y| Some(want[(y * 800 + x) as usize]));
}

// Alpha

#[test]
fn argb_buffers_are_blended_as_premultiplied_alpha() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let shm = s.g.shm.shm;
    let root = s.w.surface;
    let half_green = fill(&mut s.c, shm, (50, 50), ARGB8888, |_, _| 0x80008000);
    s.sub(root, (100, 100), half_green);
    let half_white = fill(&mut s.c, shm, (50, 50), ARGB8888, |_, _| 0x80808080);
    s.sub(root, (200, 100), half_white);
    let opaque_x = fill(&mut s.c, shm, (50, 50), XRGB8888, |_, _| 0x00ff0000);
    s.sub(root, (300, 100), opaque_x);
    s.present();
    expect_near(&comp, 1, (120, 120), 0x189818, 2, "half transparent green over grey");
    expect_near(&comp, 1, (220, 120), 0x989898, 2, "half transparent white over grey");
    expect_pixel(&comp, 1, (320, 120), RED, "XRGB ignores the alpha byte");
}

#[test]
fn alpha_multiplier_scales_premultiplied_pixels_and_spares_subsurfaces() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let shm = s.g.shm.shm;
    let root = s.w.surface;
    let half_green = fill(&mut s.c, shm, (50, 50), ARGB8888, |_, _| 0x80008000);
    let (blended, _) = s.sub(root, (100, 100), half_green);
    let (parent, _) = s.solid(root, (200, 100), (50, 50), GREEN);
    let (child, _) = s.solid(parent, (10, 10), (20, 20), RED);
    s.c.send(child, "commit", args![]);
    let manager = s.c.bind_latest("wp_alpha_modifier_v1");
    let m = s.c.send(manager, "get_surface", args![blended]);
    s.c.send(m, "set_multiplier", args![u32::MAX / 2]);
    s.c.send(blended, "commit", args![]);
    let m = s.c.send(manager, "get_surface", args![parent]);
    s.c.send(m, "set_multiplier", args![0u32]);
    s.c.send(parent, "commit", args![]);
    s.present();
    expect_near(&comp, 1, (120, 120), 0x246424, 3, "alpha multiplier on a translucent buffer");
    expect_pixel(&comp, 1, (205, 105), BG, "fully transparent parent");
    expect_pixel(&comp, 1, (220, 120), RED, "the multiplier of a parent does not apply to its subsurfaces");
}

#[test]
fn single_pixel_buffers_are_premultiplied_and_scaled_by_their_viewport() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_single_pixel_buffer_manager_v1");
    let viewporter = s.c.bind_latest("wp_viewporter");
    let root = s.w.surface;
    let half_red = s.c.send(manager, "create_u32_rgba_buffer", args![u32::MAX / 2, 0u32, 0u32, u32::MAX / 2]);
    let (a, _) = s.sub(root, (100, 100), half_red);
    let v = s.c.send(viewporter, "get_viewport", args![a]);
    s.c.send(v, "set_destination", args![60, 40]);
    s.c.send(a, "commit", args![]);
    let blue = s.c.send(manager, "create_u32_rgba_buffer", args![0u32, 0u32, u32::MAX, u32::MAX]);
    let (b, _) = s.sub(root, (300, 100), blue);
    let v = s.c.send(viewporter, "get_viewport", args![b]);
    s.c.send(v, "set_destination", args![30, 70]);
    s.c.send(b, "commit", args![]);
    s.present();
    expect_near(&comp, 1, (130, 120), 0x981818, 2, "half transparent single pixel red");
    expect_frame(&comp, 1, "opaque single pixel buffer stretched to 30x70", |x, y| {
        if (100..160).contains(&x) && (100..140).contains(&y) {
            return None;
        }
        Some(if (300..330).contains(&x) && (100..170).contains(&y) { BLUE } else { BG })
    });
}

// Damage

struct Pool {
    _fd: OwnedFd,
    ptr: *mut u32,
    len: usize,
    words: usize,
    buffers: Vec<Id>,
    uses: Vec<usize>,
}

impl Pool {
    fn new(c: &mut Client, shm: Id, (w, h): (i32, i32), count: usize) -> Pool {
        let words = (w * h) as usize;
        let len = words * 4 * count;
        let fd = memfd(len, |_| 0);
        let ptr = unsafe {
            mmap(std::ptr::null_mut(), len, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, &fd, 0).unwrap()
        }
        .cast::<u32>();
        let pool = c.send(shm, "create_pool", args![fd.as_fd(), len as i32]);
        let buffers = (0..count)
            .map(|i| c.send(pool, "create_buffer", args![(i * words * 4) as i32, w, h, w * 4, XRGB8888]))
            .collect();
        c.send(pool, "destroy", args![]);
        Pool { _fd: fd, ptr, len, words, buffers, uses: vec![0; count] }
    }

    fn write(&self, i: usize, data: &[u32]) {
        let words = unsafe { std::slice::from_raw_parts_mut(self.ptr.add(i * self.words), self.words) };
        words.copy_from_slice(data);
    }

    fn free(&self, c: &Client, current: Option<usize>) -> Vec<usize> {
        (0..self.buffers.len())
            .filter(|&i| Some(i) != current && c.count(self.buffers[i], "release") >= self.uses[i])
            .collect()
    }

    fn acquire(&self, c: &mut Client, current: Option<usize>, pick: u64) -> usize {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let free = self.free(c, current);
            if !free.is_empty() {
                return free[pick as usize % free.len()];
            }
            assert!(Instant::now() < deadline, "no buffer was released");
            c.roundtrip();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        unsafe {
            let _ = munmap(self.ptr.cast(), self.len);
        }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + (self.next() % (hi - lo) as u64) as i32
    }
}

#[derive(Clone, Copy, PartialEq)]
enum DamageKind {
    Buffer,
    Surface(i32),
    Mixed,
}

fn partial_updates(comp: &Compositor, kind: DamageKind, seed: u64) {
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let scale = match kind {
        DamageKind::Surface(s) => s,
        _ => 1,
    };
    let w = Window::new(&mut c, &g, BG);
    let size = (w.size.0 * scale, w.size.1 * scale);
    assert_eq!(size, (800, 600));
    let pool = Pool::new(&mut c, g.shm.shm, size, 3);
    let mut pool = pool;
    let mut reference = vec![BG; (size.0 * size.1) as usize];
    let mut rng = Rng(seed);
    let mut current = None;
    if scale != 1 {
        c.send(w.surface, "set_buffer_scale", args![scale]);
    }
    for step in 0..40 {
        let mut rects = vec![];
        for _ in 0..1 + rng.next() % 3 {
            let (x, y) = (rng.range(0, size.0 / 2) * 2, rng.range(0, size.1 / 2) * 2);
            let (rw, rh) = (rng.range(1, 80) * 2, rng.range(1, 60) * 2);
            let (rw, rh) = (rw.min(size.0 - x), rh.min(size.1 - y));
            let color = 0xff000000 | (rng.next() as u32 & 0xffffff);
            for yy in y..y + rh {
                reference[(yy * size.0 + x) as usize..(yy * size.0 + x + rw) as usize].fill(color);
            }
            rects.push((x, y, rw, rh));
        }
        let i = pool.acquire(&mut c, current, rng.next());
        pool.write(i, &reference);
        c.send(w.surface, "attach", args![pool.buffers[i], 0, 0]);
        for (n, &(x, y, rw, rh)) in rects.iter().enumerate() {
            let legacy = match kind {
                DamageKind::Buffer => false,
                DamageKind::Surface(_) => true,
                DamageKind::Mixed => (step + n) % 2 == 0,
            };
            match legacy {
                true => c.send(w.surface, "damage", args![x / scale, y / scale, rw / scale, rh / scale]),
                false => c.send(w.surface, "damage_buffer", args![x, y, rw, rh]),
            };
        }
        pool.uses[i] += 1;
        current = Some(i);
        present(&mut c, w.surface);
        if step % 8 == 7 || step == 39 {
            let snapshot = reference.clone();
            expect_frame(comp, 1, &format!("frame after partial update {step}"), move |x, y| {
                Some(snapshot[(y * 800 + x) as usize])
            });
        }
    }
}

#[test]
fn damage_buffer_partial_updates_with_rotating_buffers_match_a_full_redraw() {
    partial_updates(&compositor(Options::default()), DamageKind::Buffer, 0x9e3779b97f4a7c15);
}

#[test]
fn legacy_and_buffer_damage_mixed_match_a_full_redraw() {
    partial_updates(&compositor(Options::default()), DamageKind::Mixed, 0x2545f4914f6cdd1d);
}

#[test]
fn legacy_surface_damage_on_a_scale_two_buffer_matches_a_full_redraw() {
    let comp = compositor(Options { config: scale_two, ..Default::default() });
    partial_updates(&comp, DamageKind::Surface(2), 0x5851f42d4c957f2d);
}

#[test]
fn double_buffered_partial_updates_match_a_full_redraw() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, BG);
    let mut pool = Pool::new(&mut c, g.shm.shm, (800, 600), 2);
    let mut reference = vec![BG; 800 * 600];
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for step in 0..16 {
        let (x, y, rw, rh) = (rng.range(0, 700), rng.range(0, 500), rng.range(1, 100), rng.range(1, 100));
        let color = 0xff000000 | (rng.next() as u32 & 0xffffff);
        for yy in y..y + rh {
            reference[(yy * 800 + x) as usize..(yy * 800 + x + rw) as usize].fill(color);
        }
        let i = step % 2;
        let deadline = Instant::now() + Duration::from_secs(5);
        while c.count(pool.buffers[i], "release") < pool.uses[i] {
            assert!(Instant::now() < deadline, "the replaced buffer is never released");
            c.roundtrip();
        }
        pool.write(i, &reference);
        c.send(w.surface, "attach", args![pool.buffers[i], 0, 0]);
        c.send(w.surface, "damage_buffer", args![x, y, rw, rh]);
        pool.uses[i] += 1;
        present(&mut c, w.surface);
    }
    expect_frame(&comp, 1, "double buffered updates", |x, y| Some(reference[(y * 800 + x) as usize]));
}

// Presentation

#[test]
fn unchanged_commits_do_not_present_a_new_frame() {
    let comp = compositor(Options::default());
    let mut s = Scene::new(&comp);
    let root = s.w.surface;
    let (child, sub) = s.solid(root, (100, 100), (50, 50), RED);
    s.present();
    settle();
    let mut presenting = vec![];
    let mut quiet = |s: &mut Scene, what: &'static str| {
        let shown = comp.presented();
        s.c.ok();
        settle();
        if comp.presented() != shown {
            presenting.push(what);
        }
    };
    s.c.send(root, "commit", args![]);
    quiet(&mut s, "an empty commit");
    s.c.send(sub, "set_position", args![100, 100]);
    s.c.send(root, "commit", args![]);
    quiet(&mut s, "setting the same subsurface position");
    s.c.send(child, "commit", args![]);
    s.c.send(root, "commit", args![]);
    quiet(&mut s, "an empty commit of a synchronized subsurface");
    s.c.send(root, "damage_buffer", args![800, 600, 10, 10]);
    s.c.send(root, "commit", args![]);
    quiet(&mut s, "damage outside the buffer");
    assert!(presenting.is_empty(), "commits that change nothing presented a new frame: {presenting:?}");
    let shown = comp.presented();
    s.c.send(sub, "set_position", args![101, 100]);
    s.c.send(root, "commit", args![]);
    s.c.ok();
    comp.wait_presented(shown);
    expect_pixel(&comp, 1, (100, 120), BG, "moved subsurface");
}

#[test]
fn frame_callbacks_fire_only_after_the_frame_is_presented() {
    let comp = compositor(Options { manual_vblank: true, ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::unmapped(&mut c, &g);
    let cfg = configures(&c, &w);
    let serial = match cfg.last() {
        Some(cfg) => cfg.serial,
        None => c.wait(|e| e.is(w.xdg_surface, "configure")).uint(0),
    };
    c.send(w.xdg_surface, "ack_configure", args![serial]);
    for color in [RED, GREEN, BLUE] {
        let buffer = g.shm.buffer(&mut c, (800, 600), color);
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        c.send(w.surface, "damage_buffer", args![0, 0, 800, 600]);
        let frame = c.send(w.surface, "frame", args![]);
        c.send(w.surface, "commit", args![]);
        c.roundtrip();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            comp.wait_pending(1);
            c.roundtrip();
            assert_eq!(c.count(frame, "done"), 0, "frame callback fired before the frame reached the screen");
            if comp.pixel(1, (10, 10)) & 0xffffff == color & 0xffffff {
                break;
            }
            comp.vblank(1);
            assert!(Instant::now() < deadline);
        }
        comp.vblank(1);
        c.wait(|e| e.is(frame, "done"));
    }
}

#[test]
fn feedback_for_a_window_covered_by_fullscreen_is_discarded() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let a = Window::new(&mut c, &g, RED);
    let mut b = Window::new(&mut c, &g, BLUE);
    c.send(b.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &b, |cfg| cfg.has(FULLSCREEN));
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    wait_cfg(&mut c, &a, |cfg| cfg.has(SUSPENDED));
    expect_frame(&comp, 1, "fullscreen window", |_, _| Some(BLUE));
    let presentation = c.bind_latest("wp_presentation");
    let feedback = c.send(presentation, "feedback", args![a.surface]);
    let buffer = g.shm.buffer(&mut c, (400, 600), GREEN);
    c.send(a.surface, "attach", args![buffer, 0, 0]);
    c.send(a.surface, "damage_buffer", args![0, 0, 400, 600]);
    c.send(a.surface, "commit", args![]);
    let e = c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
    assert_eq!(e.name, "discarded", "content hidden behind a fullscreen window was never shown");
}

#[test]
fn feedback_for_a_window_on_a_hidden_workspace_is_discarded() {
    let comp = compositor(headless::user_config());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    keys(&comp, &[KEY_LEFTMETA, KEY_2]);
    expect_frame(&comp, 1, "empty workspace", |_, _| Some(0x000000));
    let presentation = c.bind_latest("wp_presentation");
    let feedback = c.send(presentation, "feedback", args![w.surface]);
    let buffer = g.shm.buffer(&mut c, w.size, GREEN);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, w.size.0, w.size.1]);
    c.send(w.surface, "commit", args![]);
    let e = c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
    assert_eq!(e.name, "discarded");
    keys(&comp, &[KEY_LEFTMETA, KEY_1]);
    expect_frame(&comp, 1, "workspace 1 again shows the latest content", |_, _| Some(GREEN));
}

#[test]
fn feedback_on_the_second_output_syncs_to_that_output() {
    let comp = compositor(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let outputs = bind_outputs(&mut c);
    let second = output_named(&outputs, "HEADLESS-2");
    let _a = Window::new(&mut c, &g, RED);
    comp.input(motion(2, 100.0, 100.0));
    let b = Window::new(&mut c, &g, BLUE);
    assert_eq!(b.size, (640, 480));
    let presentation = c.bind_latest("wp_presentation");
    let feedback = c.send(presentation, "feedback", args![b.surface]);
    let buffer = g.shm.buffer(&mut c, b.size, GREEN);
    c.send(b.surface, "attach", args![buffer, 0, 0]);
    c.send(b.surface, "damage_buffer", args![0, 0, 640, 480]);
    c.send(b.surface, "commit", args![]);
    let e = c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
    assert_eq!(e.name, "presented");
    let synced: Vec<Option<Id>> = c.find(feedback, "sync_output").iter().map(|e| e.obj(0)).collect();
    assert_eq!(synced, vec![Some(second)]);
    expect_frame(&comp, 2, "window on output 2", |_, _| Some(GREEN));
}

// Fullscreen

fn themed() -> Theme {
    Theme { border_width: 3, ..headless::theme() }
}

#[test]
fn client_fullscreen_covers_exactly_the_output_without_decorations() {
    let comp = compositor(Options { theme: themed, ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let mut a = Window::new(&mut c, &g, RED);
    let mut b = Window::new(&mut c, &g, BLUE);
    fit(&mut c, &g, &mut a, RED);
    fit(&mut c, &g, &mut b, BLUE);
    assert_eq!(b.size, (400, 600), "nothing between the tiles");
    let tiled = snapshot(&comp, 1).unwrap();
    c.send(b.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &b, |cfg| cfg.has(FULLSCREEN));
    assert_eq!(cfg.size, (800, 600));
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    expect_frame(&comp, 1, "fullscreen window without separators", |_, _| Some(BLUE));
    c.send(b.toplevel, "unset_fullscreen", args![]);
    let cfg = wait_cfg(&mut c, &b, |cfg| !cfg.has(FULLSCREEN) && cfg.size.0 > 0);
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    fit(&mut c, &g, &mut a, RED);
    let _ = tiled;
    expect_frame(&comp, 1, "tiled layout restored", |x, y| Some(tiled.at(x, y)));
}

#[test]
fn fullscreen_surfaces_get_a_scanout_tranche_of_only_the_opaque_formats_that_scan_out() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let mut a = Window::new(&mut c, &g, RED);
    let mut b = Window::new(&mut c, &g, BLUE);
    fit(&mut c, &g, &mut a, RED);
    fit(&mut c, &g, &mut b, BLUE);
    let dmabuf = c.bind("zwp_linux_dmabuf_v1", 6);
    let feedback = c.send(dmabuf, "get_surface_feedback", args![b.surface]);
    // counted rather than waited for: waiting for configures can read past a feedback's done
    let sent = |c: &mut Client, n: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while c.count(feedback, "done") < n {
            assert!(std::time::Instant::now() < deadline, "feedback {n} never came");
            std::thread::sleep(std::time::Duration::from_millis(5));
            c.ok();
        }
    };
    sent(&mut c, 1);
    let flags = |c: &Client| -> Vec<u32> {
        let from = c.find(feedback, "done").len().saturating_sub(1);
        let mut groups = vec![vec![]];
        for e in c.events.iter().filter(|e| e.is(feedback, "tranche_flags") || e.is(feedback, "done")) {
            match e.name {
                "done" => groups.push(vec![]),
                _ => groups.last_mut().unwrap().push(e.uint(0)),
            }
        }
        groups.swap_remove(from)
    };
    assert_eq!(flags(&c), [2], "tiled: only the sampling tranche");
    c.send(b.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &b, |cfg| cfg.has(FULLSCREEN));
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    sent(&mut c, 2);
    assert_eq!(flags(&c), [1, 2], "fullscreen: a scanout tranche first");
    let scanout = c.find(feedback, "tranche_target_device");
    let device = scanout[scanout.len() - 2].array(0);
    assert_eq!(device, headless::SCANOUT_DEVICE.to_ne_bytes(), "the scanout tranche targets the display device");
    let formats = c.find(feedback, "tranche_formats");
    assert!(formats[formats.len() - 2].array(0).len() <= 2, "only opaque formats: XRGB8888 linear");
    c.send(b.toplevel, "unset_fullscreen", args![]);
    let cfg = wait_cfg(&mut c, &b, |cfg| !cfg.has(FULLSCREEN) && cfg.size.0 > 0);
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    sent(&mut c, 3);
    assert_eq!(flags(&c), [2], "tiled again: the scanout tranche is withdrawn");
}

#[test]
fn binding_toggles_fullscreen_and_restores_the_tiling() {
    let comp = compositor(headless::user_config());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let mut a = Window::new(&mut c, &g, RED);
    let mut b = Window::new(&mut c, &g, BLUE);
    let mut third = Window::new(&mut c, &g, GREEN);
    for (w, color) in [(&mut a, RED), (&mut b, BLUE), (&mut third, GREEN)] {
        fit(&mut c, &g, w, color);
    }
    let sizes = (a.size, b.size, third.size);
    expect_region(&comp, 1, (0, 0, 800, 600), "three tiles", |x, y| {
        Some(if x < a.size.0 {
            RED
        } else if y < b.size.1 {
            BLUE
        } else {
            GREEN
        })
    });
    let tiled = snapshot(&comp, 1).unwrap();
    comp.click(1, (f64::from(a.size.0 + 10), 100.0));
    let seen = configures(&c, &b).len();
    keys(&comp, &[KEY_LEFTMETA, KEY_F]);
    let cfg = wait_cfg_after(&mut c, &b, seen, |cfg| cfg.has(FULLSCREEN));
    assert_eq!(cfg.size, (800, 600));
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    expect_frame(&comp, 1, "binding fullscreen", |_, _| Some(BLUE));
    let seen = configures(&c, &b).len();
    keys(&comp, &[KEY_LEFTMETA, KEY_F]);
    let cfg = wait_cfg_after(&mut c, &b, seen, |cfg| !cfg.has(FULLSCREEN));
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    fit(&mut c, &g, &mut a, RED);
    fit(&mut c, &g, &mut third, GREEN);
    assert_eq!((a.size, b.size, third.size), sizes);
    expect_frame(&comp, 1, "tiling restored after the binding", |x, y| Some(tiled.at(x, y)));
}

#[test]
fn fullscreen_ignores_exclusive_zones_and_stacks_between_top_and_overlay() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let mut w = Window::new(&mut c, &g, RED);
    Layer::mapped(&mut c, &g, LAYER_TOP, ANCHOR_TOP | ANCHOR_LEFT | ANCHOR_RIGHT, (0, 30), 30, GREEN);
    Layer::mapped(&mut c, &g, LAYER_BOTTOM, ANCHOR_BOTTOM | ANCHOR_LEFT, (40, 40), 0, YELLOW);
    Layer::mapped(&mut c, &g, LAYER_BACKGROUND, ANCHOR_BOTTOM | ANCHOR_RIGHT, (40, 40), 0, CYAN);
    Layer::mapped(&mut c, &g, LAYER_OVERLAY, ANCHOR_BOTTOM, (40, 40), 0, MAGENTA);
    let cfg = wait_cfg(&mut c, &w, |cfg| cfg.size == (800, 570));
    respond(&mut c, &g, &mut w, &cfg, RED);
    expect_region(&comp, 1, (0, 0, 800, 600), "tiled under a top bar", |x, y| {
        Some(match (x, y) {
            (_, ..30) => GREEN,
            (380..420, 560..) => MAGENTA,
            _ => RED,
        })
    });
    c.send(w.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &w, |cfg| cfg.has(FULLSCREEN));
    assert_eq!(cfg.size, (800, 600), "fullscreen ignores exclusive zones");
    respond(&mut c, &g, &mut w, &cfg, BLUE);
    expect_frame(&comp, 1, "fullscreen covers top, bottom and background layers", |x, y| {
        Some(if (380..420).contains(&x) && y >= 560 { MAGENTA } else { BLUE })
    });
}

#[test]
fn fullscreen_on_one_output_leaves_the_other_output_alone() {
    let comp = compositor(Options { outputs: vec![(800, 600), (640, 480)], ..headless::user_config() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _a = Window::new(&mut c, &g, RED);
    comp.input(motion(2, 100.0, 100.0));
    let mut b = Window::new(&mut c, &g, BLUE);
    comp.input(motion(2, 100.0, 100.0));
    let mut d = Window::new(&mut c, &g, GREEN);
    fit(&mut c, &g, &mut b, BLUE);
    fit(&mut c, &g, &mut d, GREEN);
    assert_eq!(b.size.0 + d.size.0, 640);
    expect_frame(&comp, 1, "output 1", |_, _| Some(RED));
    keys(&comp, &[KEY_LEFTMETA, KEY_F]);
    let cfg = wait_cfg(&mut c, &d, |cfg| cfg.has(FULLSCREEN));
    assert_eq!(cfg.size, (640, 480));
    respond(&mut c, &g, &mut d, &cfg, GREEN);
    expect_frame(&comp, 2, "fullscreen on output 2", |_, _| Some(GREEN));
    expect_frame(&comp, 1, "output 1 is untouched", |_, _| Some(RED));
}

#[test]
fn popup_of_a_fullscreen_window_is_shown_above_it() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _other = Window::new(&mut c, &g, RED);
    let mut w = Window::new(&mut c, &g, BLUE);
    c.send(w.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &w, |cfg| cfg.has(FULLSCREEN));
    respond(&mut c, &g, &mut w, &cfg, BLUE);
    expect_frame(&comp, 1, "fullscreen", |_, _| Some(BLUE));
    let surface = g.surface(&mut c);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    let positioner = c.send(g.wm_base, "create_positioner", args![]);
    c.send(positioner, "set_size", args![60, 40]);
    c.send(positioner, "set_anchor_rect", args![500, 300, 1, 1]);
    c.send(positioner, "set_anchor", args![5u32]);
    c.send(positioner, "set_gravity", args![8u32]);
    let popup = c.send(xdg_surface, "get_popup", args![w.xdg_surface, positioner]);
    c.send(surface, "commit", args![]);
    let serial = c.wait(|e| e.is(xdg_surface, "configure")).uint(0);
    let rect = c.last(popup, "configure").map(|e| (e.int(0), e.int(1), e.int(2), e.int(3))).unwrap();
    assert_eq!(rect, (500, 300, 60, 40));
    c.send(xdg_surface, "ack_configure", args![serial]);
    let buffer = g.shm.buffer(&mut c, (60, 40), YELLOW);
    c.send(surface, "attach", args![buffer, 0, 0]);
    present(&mut c, surface);
    expect_frame(&comp, 1, "popup over fullscreen", painter(vec![(500, 300, 60, 40, YELLOW)], BLUE));
}

#[test]
fn closing_a_fullscreen_window_retiles_and_brings_back_the_top_layer() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let mut a = Window::new(&mut c, &g, RED);
    Layer::mapped(&mut c, &g, LAYER_TOP, ANCHOR_TOP | ANCHOR_LEFT, (50, 50), 0, GREEN);
    let mut b = Window::new(&mut c, &g, BLUE);
    c.send(b.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &b, |cfg| cfg.has(FULLSCREEN));
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    expect_frame(&comp, 1, "fullscreen over the top layer", |_, _| Some(BLUE));
    let seen = configures(&c, &a).len();
    c.send(b.toplevel, "destroy", args![]);
    c.send(b.xdg_surface, "destroy", args![]);
    c.send(b.surface, "destroy", args![]);
    let cfg = wait_cfg_after(&mut c, &a, seen, |cfg| cfg.size == (800, 600) && !cfg.has(SUSPENDED));
    respond(&mut c, &g, &mut a, &cfg, RED);
    expect_frame(&comp, 1, "remaining window with the top layer above it", painter(vec![(0, 0, 50, 50, GREEN)], RED));
}

#[test]
fn mode_change_while_fullscreen_reconfigures_to_the_new_size() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _a = Window::new(&mut c, &g, RED);
    let mut b = Window::new(&mut c, &g, BLUE);
    c.send(b.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &b, |cfg| cfg.has(FULLSCREEN));
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    let seen = configures(&c, &b).len();
    comp.change_output(output_info(1, (1024, 768)));
    let cfg = wait_cfg_after(&mut c, &b, seen, |cfg| cfg.has(FULLSCREEN) && cfg.size == (1024, 768));
    respond(&mut c, &g, &mut b, &cfg, GREEN);
    expect_frame_size(&comp, 1, (1024, 768));
    expect_frame(&comp, 1, "fullscreen at the new mode", |_, _| Some(GREEN));
}

#[test]
fn async_presentation_hint_tears_only_while_fullscreen() {
    let comp = compositor(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _a = Window::new(&mut c, &g, RED);
    let mut b = Window::new(&mut c, &g, BLUE);
    let manager = c.bind_latest("wp_tearing_control_manager_v1");
    let tearing = c.send(manager, "get_tearing_control", args![b.surface]);
    c.send(tearing, "set_presentation_hint", args![1u32]);
    fit(&mut c, &g, &mut b, BLUE);
    let presentation = c.bind_latest("wp_presentation");
    let flags = |c: &mut Client, w: &Window, color: u32| {
        let feedback = c.send(presentation, "feedback", args![w.surface]);
        let buffer = g.shm.buffer(c, w.size, color);
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        c.send(w.surface, "damage_buffer", args![0, 0, w.size.0, w.size.1]);
        c.send(w.surface, "commit", args![]);
        let e = c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
        assert_eq!(e.name, "presented");
        e.uint(6)
    };
    assert_eq!(flags(&mut c, &b, YELLOW) & VSYNC, VSYNC, "tiled windows do not tear");
    c.send(b.toplevel, "set_fullscreen", args![None::<Id>]);
    let cfg = wait_cfg(&mut c, &b, |cfg| cfg.has(FULLSCREEN));
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    expect_frame(&comp, 1, "fullscreen", |_, _| Some(BLUE));
    assert_eq!(flags(&mut c, &b, GREEN) & VSYNC, 0, "a fullscreen async window is presented without vsync");
    expect_frame(&comp, 1, "torn frame content", |_, _| Some(GREEN));
    c.send(tearing, "set_presentation_hint", args![0u32]);
    assert_eq!(flags(&mut c, &b, RED) & VSYNC, VSYNC, "vsync hint restores vsync");
}

// Output layouts

#[test]
fn outputs_are_placed_side_by_side_and_each_shows_its_windows() {
    let comp = compositor(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let outputs = bind_outputs(&mut c);
    let first = output_named(&outputs, "HEADLESS-1");
    let second = output_named(&outputs, "HEADLESS-2");
    assert_eq!(xdg_geometry(&mut c, first), ((0, 0), (800, 600)));
    assert_eq!(xdg_geometry(&mut c, second), ((800, 0), (640, 480)));
    assert_eq!(c.last(second, "geometry").map(|e| (e.int(0), e.int(1))), Some((800, 0)));
    let a = Window::new(&mut c, &g, RED);
    comp.input(motion(2, 10.0, 10.0));
    let b = Window::new(&mut c, &g, BLUE);
    assert_eq!((a.size, b.size), ((800, 600), (640, 480)));
    expect_frame(&comp, 1, "output 1", |_, _| Some(RED));
    expect_frame(&comp, 2, "output 2", |_, _| Some(BLUE));
    comp.input(motion(2, 30.0, 40.0));
    c.ok();
    assert_eq!(seat.pointer_focus(&c), Some(b.surface));
    let e = c.last(seat.pointer, "motion").or(c.last(seat.pointer, "enter")).unwrap();
    let at = if e.name == "enter" { (e.fixed(2), e.fixed(3)) } else { (e.fixed(1), e.fixed(2)) };
    assert_eq!(at, (30.0, 40.0));
    comp.input(InputEvent::RelativeMotion { delta: [-40.0, 0.0, -40.0, 0.0], usec: 1 });
    c.ok();
    assert_eq!(seat.pointer_focus(&c), Some(a.surface), "relative motion crosses into the left output");
    let e = c.last(seat.pointer, "enter").unwrap();
    assert_eq!((e.fixed(2), e.fixed(3)), (790.0, 40.0));
    let enters: Vec<Option<Id>> = c.find(b.surface, "enter").iter().map(|e| e.obj(0)).collect();
    assert_eq!(enters, vec![Some(second)]);
}

fn stacked(info: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    let position = if info.name == "HEADLESS-2" { (100, 600) } else { (0, 0) };
    OutputConfig { enabled: true, position: Some(position), ..Default::default() }
}

#[test]
fn configured_positions_place_outputs_in_the_layout() {
    let comp = compositor(Options { outputs: vec![(800, 600), (640, 480)], config: stacked, ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let outputs = bind_outputs(&mut c);
    assert_eq!(xdg_geometry(&mut c, output_named(&outputs, "HEADLESS-2")).0, (100, 600));
    let _a = Window::new(&mut c, &g, RED);
    comp.input(motion(2, 10.0, 10.0));
    let b = Window::new(&mut c, &g, BLUE);
    expect_frame(&comp, 2, "output below", |_, _| Some(BLUE));
    comp.input(motion(1, 400.0, 590.0));
    comp.input(InputEvent::RelativeMotion { delta: [0.0, 20.0, 0.0, 20.0], usec: 1 });
    c.ok();
    assert_eq!(seat.pointer_focus(&c), Some(b.surface), "moving down crosses into the output below");
    let e = c.last(seat.pointer, "enter").unwrap();
    assert_eq!((e.fixed(2), e.fixed(3)), (300.0, 10.0));
    comp.input(motion(1, 50.0, 590.0));
    comp.input(InputEvent::RelativeMotion { delta: [0.0, 20.0, 0.0, 20.0], usec: 1 });
    c.ok();
    assert_ne!(seat.pointer_focus(&c), Some(b.surface), "x 50 is left of the lower output; the pointer stays put");
}

fn mirrored(info: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    let mirror = (info.name == "HEADLESS-2").then(|| "HEADLESS-1".to_string());
    OutputConfig { enabled: true, mirror, ..Default::default() }
}

fn mirror_scene(comp: &Compositor) -> (Client, Window) {
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let image = Blocks { size: (800, 600), block: 40 };
    let w = Window::new(&mut c, &g, BG);
    let shm = g.shm.shm;
    let buffer = fill(&mut c, shm, image.size, XRGB8888, |x, y| image.pixel(x, y));
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, 800, 600]);
    present(&mut c, w.surface);
    (c, w)
}

#[test]
fn mirror_shows_the_source_scaled_down_and_is_not_a_layout_output() {
    let comp = compositor(Options { outputs: vec![(800, 600), (400, 300)], config: mirrored, ..Default::default() });
    let (c, _w) = mirror_scene(&comp);
    assert_eq!(c.globals_of("wl_output").len(), 1, "a mirror is not part of the layout");
    let image = Blocks { size: (800, 600), block: 40 };
    let all = mapped_rect((0, 0, 400, 300), |x, y| (x * 2.0, y * 2.0), image, 2.0);
    expect_frame(&comp, 2, "half size mirror", |x, y| all(x, y).flatten());
}

#[test]
fn mirror_letterboxes_a_different_aspect_ratio() {
    let comp = compositor(Options { outputs: vec![(800, 600), (1600, 1600)], config: mirrored, ..Default::default() });
    let (_c, _w) = mirror_scene(&comp);
    let image = Blocks { size: (800, 600), block: 40 };
    let content = mapped_rect((0, 200, 1600, 1200), |x, y| (x / 2.0, y / 2.0), image, 1.0);
    expect_frame(&comp, 2, "letterboxed double size mirror", |x, y| content(x, y).unwrap_or(Some(0x000000)));
}

#[test]
fn mirror_follows_source_updates() {
    let comp = compositor(Options { outputs: vec![(800, 600), (400, 300)], config: mirrored, ..Default::default() });
    let (mut c, w) = mirror_scene(&comp);
    let g = Globals::new(&mut c);
    let buffer = g.shm.buffer(&mut c, (800, 600), YELLOW);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, 800, 600]);
    present(&mut c, w.surface);
    expect_frame(&comp, 2, "mirror updated", |_, _| Some(YELLOW));
}

fn second_disabled(info: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    OutputConfig { enabled: info.name != "HEADLESS-2", ..Default::default() }
}

#[test]
fn disabled_output_is_not_advertised_used_or_rendered() {
    let comp =
        compositor(Options { outputs: vec![(800, 600), (640, 480)], config: second_disabled, ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let outputs = bind_outputs(&mut c);
    assert_eq!(outputs.iter().map(|o| o.1.as_str()).collect::<Vec<_>>(), ["HEADLESS-1"]);
    comp.input(motion(2, 10.0, 10.0));
    let mut a = Window::new(&mut c, &g, RED);
    let b = Window::new(&mut c, &g, BLUE);
    fit(&mut c, &g, &mut a, RED);
    assert_eq!(a.size.0 + b.size.0, 800, "both windows tile the only enabled output");
    expect_region(&comp, 1, (0, 0, 800, 600), "enabled output", |x, _| Some(if x < a.size.0 { RED } else { BLUE }));
    assert_eq!(comp.frame_size(2), None, "a disabled output is never rendered");
}

#[test]
fn mode_change_retiles_and_reconfigures_every_window() {
    let comp = compositor(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let outputs = bind_outputs(&mut c);
    let second = output_named(&outputs, "HEADLESS-2");
    let mut a = Window::new(&mut c, &g, RED);
    let mut b = Window::new(&mut c, &g, BLUE);
    fit(&mut c, &g, &mut a, RED);
    fit(&mut c, &g, &mut b, BLUE);
    let (seen_a, seen_b) = (configures(&c, &a).len(), configures(&c, &b).len());
    comp.change_output(output_info(1, (1024, 768)));
    let cfg = wait_cfg_after(&mut c, &a, seen_a, |cfg| cfg.size == (512, 768));
    respond(&mut c, &g, &mut a, &cfg, RED);
    let cfg = wait_cfg_after(&mut c, &b, seen_b, |cfg| cfg.size == (512, 768));
    respond(&mut c, &g, &mut b, &cfg, BLUE);
    expect_frame_size(&comp, 1, (1024, 768));
    expect_frame(&comp, 1, "re-tiled at 1024x768", |x, _| Some(if x < 512 { RED } else { BLUE }));
    c.ok();
    let first = output_named(&outputs, "HEADLESS-1");
    assert_eq!(c.last(first, "mode").map(|e| (e.int(1), e.int(2))), Some((1024, 768)));
    assert_eq!(xdg_geometry(&mut c, second).0, (1024, 0), "the output to the right moves along");
}
