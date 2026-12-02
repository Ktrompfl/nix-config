use getaway_tests::*;
use server::OutputConfig;
use std::{
    os::fd::{AsFd, OwnedFd},
    time::{Duration, Instant},
};

const BG: u32 = 0xff303030;
const RED: u32 = 0xffff0000;
const BLUE: u32 = 0xff0000ff;
const GREEN: u32 = 0xff00ff00;

const SHAPE_TEXT: u32 = 9;

// Frames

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

fn wait_for(what: &str, mut f: impl FnMut() -> Result<(), String>) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let Err(why) = f() else { return };
        if Instant::now() > deadline {
            panic!("{what}: {why}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn expect_frame(comp: &Compositor, output: u32, what: &str, want: impl Fn(i32, i32) -> Option<u32>) {
    wait_for(what, || {
        let snap = snapshot(comp, output).ok_or("no frame")?;
        let mut bad = vec![];
        for y in 0..snap.h {
            for x in 0..snap.w {
                if let Some(want) = want(x, y)
                    && snap.at(x, y) != want & 0xffffff
                {
                    bad.push(format!("({x},{y}) {:06x} != {:06x}", snap.at(x, y), want & 0xffffff));
                }
            }
        }
        match bad.is_empty() {
            true => Ok(()),
            false => {
                Err(format!("{} pixels differ on output {output}, e.g. {:?}", bad.len(), &bad[..bad.len().min(8)]))
            }
        }
    });
}

fn settle() {
    std::thread::sleep(Duration::from_millis(200));
}

// Cursor images

fn pattern(x: i32, y: i32) -> u32 {
    0xff000000 | (((0x20 + x * 0x0d) as u32 & 0xff) << 16) | (((0x20 + y * 0x0d) as u32 & 0xff) << 8) | 0xc0
}

fn fill(c: &mut Client, shm: Id, (w, h): (i32, i32), format: u32, color: impl Fn(i32, i32) -> u32) -> Id {
    let size = (w * h * 4) as usize;
    let fd = memfd(size, |i| color(i as i32 % w, i as i32 / w));
    let pool = c.send(shm, "create_pool", args![fd, size as i32]);
    let buffer = c.send(pool, "create_buffer", args![0, w, h, w * 4, format]);
    c.send(pool, "destroy", args![]);
    buffer
}

struct App {
    c: Client,
    g: Globals,
    seat: Seat,
    w: Window,
}

impl App {
    fn new(comp: &Compositor) -> App {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let seat = Seat::new(&mut c);
        let w = Window::new(&mut c, &g, BG);
        c.ok();
        App { c, g, seat, w }
    }

    fn cursor(&mut self, size: (i32, i32), scale: i32, hotspot: (i32, i32)) -> Id {
        let surface = self.g.surface(&mut self.c);
        self.attach(surface, size, scale, pattern);
        self.c.send(surface, "commit", args![]);
        self.set(Some(surface), hotspot);
        surface
    }

    fn attach(&mut self, surface: Id, size: (i32, i32), scale: i32, f: fn(i32, i32) -> u32) {
        let shm = self.g.shm.shm;
        let buffer = fill(&mut self.c, shm, size, ARGB8888, f);
        self.c.send(surface, "attach", args![buffer, 0, 0]);
        self.c.send(surface, "damage_buffer", args![0, 0, size.0, size.1]);
        self.c.send(surface, "set_buffer_scale", args![scale]);
    }

    fn set(&mut self, surface: Option<Id>, hotspot: (i32, i32)) {
        self.c.ok();
        let serial = self.seat.enter_serial(&self.c).expect("pointer entered");
        self.c.send(self.seat.pointer, "set_cursor", args![serial, surface, hotspot.0, hotspot.1]);
        self.c.ok();
    }
}

fn point(comp: &Compositor, output: u32, (x, y): (i32, i32)) {
    comp.input(motion(output, f64::from(x), f64::from(y)));
}

fn cursor_at(at: (i32, i32), size: (i32, i32), background: u32) -> impl Fn(i32, i32) -> Option<u32> {
    move |x, y| {
        let (i, j) = (x - at.0, y - at.1);
        Some(if (0..size.0).contains(&i) && (0..size.1).contains(&j) { pattern(i, j) } else { background })
    }
}

fn changed_box(snap: &Snap, background: u32) -> Option<(i32, i32, i32, i32)> {
    let mut found: Option<(i32, i32, i32, i32)> = None;
    for y in 0..snap.h {
        for x in 0..snap.w {
            if snap.at(x, y) != background & 0xffffff {
                found = Some(match found {
                    None => (x, y, x, y),
                    Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x), d.max(y)),
                });
            }
        }
    }
    found
}

fn two_outputs() -> Options {
    Options { outputs: vec![(800, 600), (800, 600)], ..Default::default() }
}

fn scale_two(_: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    OutputConfig { enabled: true, scale: Some(2.0), ..Default::default() }
}

fn rotated(_: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    OutputConfig { enabled: true, transform: 1, ..Default::default() }
}

// Software cursor

#[test]
fn default_cursor_is_drawn_at_the_pointer_and_follows_it() {
    let comp = Compositor::new();
    let _app = App::new(&comp);
    point(&comp, 1, (200, 150));
    wait_for("default cursor near (200,150)", || {
        let snap = snapshot(&comp, 1).ok_or("no frame")?;
        match changed_box(&snap, BG) {
            Some((x0, y0, x1, y1)) if x0 >= 200 - 48 && y0 >= 150 - 48 && x1 < 200 + 48 && y1 < 150 + 48 => Ok(()),
            other => Err(format!("cursor pixels span {other:?}")),
        }
    });
    point(&comp, 1, (600, 450));
    wait_for("default cursor moved to (600,450)", || {
        let snap = snapshot(&comp, 1).ok_or("no frame")?;
        match changed_box(&snap, BG) {
            Some((x0, y0, x1, y1)) if x0 >= 600 - 48 && y0 >= 450 - 48 && x1 < 600 + 48 && y1 < 450 + 48 => Ok(()),
            other => Err(format!("cursor pixels span {other:?}")),
        }
    });
}

#[test]
fn surface_cursor_is_drawn_at_its_hotspot_pixel_exactly() {
    let comp = Compositor::new();
    let mut app = App::new(&comp);
    point(&comp, 1, (200, 150));
    app.cursor((8, 8), 1, (3, 2));
    expect_frame(&comp, 1, "cursor surface at the hotspot", cursor_at((197, 148), (8, 8), BG));
    point(&comp, 1, (400, 300));
    expect_frame(&comp, 1, "cursor surface after motion", cursor_at((397, 298), (8, 8), BG));
}

#[test]
fn null_cursor_surface_hides_the_cursor() {
    for plane in [false, true] {
        let comp = Compositor::with(Options { cursor_plane: plane, ..Default::default() });
        let mut app = App::new(&comp);
        point(&comp, 1, (200, 150));
        app.cursor((8, 8), 1, (0, 0));
        expect_frame(&comp, 1, "visible cursor", cursor_at((200, 150), (8, 8), BG));
        app.set(None, (0, 0));
        expect_frame(&comp, 1, "hidden cursor", |_, _| Some(BG));
        assert_eq!(comp.plane_cursor(1), None, "a hidden cursor leaves the cursor plane empty");
        point(&comp, 1, (300, 250));
        expect_frame(&comp, 1, "hidden cursor after motion", |_, _| Some(BG));
    }
}

#[test]
fn motion_with_a_hidden_cursor_does_not_present_frames() {
    let comp = Compositor::new();
    let mut app = App::new(&comp);
    point(&comp, 1, (200, 150));
    app.set(None, (0, 0));
    settle();
    let shown = comp.presented();
    for i in 0..10 {
        point(&comp, 1, (210 + i * 7, 160 + i * 3));
    }
    app.c.ok();
    settle();
    assert_eq!(comp.presented(), shown, "moving an invisible cursor over an unchanged scene presented frames");
}

#[test]
fn cursor_shape_replaces_the_default_image() {
    let comp = Compositor::new();
    let mut app = App::new(&comp);
    point(&comp, 1, (200, 150));
    app.c.ok();
    settle();
    let default = snapshot(&comp, 1).unwrap();
    let manager = app.c.bind_latest("wp_cursor_shape_manager_v1");
    let device = app.c.send(manager, "get_pointer", args![app.seat.pointer]);
    let serial = app.seat.enter_serial(&app.c).unwrap();
    app.c.send(device, "set_shape", args![serial, SHAPE_TEXT]);
    app.c.ok();
    wait_for("text cursor", || {
        let snap = snapshot(&comp, 1).ok_or("no frame")?;
        let differs = (100..300).any(|y| (100..300).any(|x| snap.at(x, y) != default.at(x, y)));
        match (differs, changed_box(&snap, BG)) {
            (true, Some((x0, y0, x1, y1))) if x0 >= 152 && y0 >= 102 && x1 < 248 && y1 < 198 => Ok(()),
            other => Err(format!("text cursor not drawn near the pointer: {other:?}")),
        }
    });
}

#[test]
fn new_cursor_buffers_and_damage_are_shown() {
    for plane in [false, true] {
        let comp = Compositor::with(Options { cursor_plane: plane, ..Default::default() });
        let mut app = App::new(&comp);
        point(&comp, 1, (200, 150));
        let surface = app.cursor((8, 8), 1, (0, 0));
        expect_frame(&comp, 1, "first cursor image", cursor_at((200, 150), (8, 8), BG));
        app.attach(surface, (8, 8), 1, |_, _| BLUE);
        app.c.send(surface, "commit", args![]);
        app.c.ok();
        expect_frame(&comp, 1, "second cursor image", |x, y| {
            Some(if (200..208).contains(&x) && (150..158).contains(&y) { BLUE } else { BG })
        });
        app.attach(surface, (12, 6), 1, |x, _| if x < 6 { RED } else { GREEN });
        app.c.send(surface, "commit", args![]);
        app.c.ok();
        expect_frame(&comp, 1, "resized cursor image", |x, y| {
            let inside = (200..212).contains(&x) && (150..156).contains(&y);
            Some(if !inside {
                BG
            } else if x < 206 {
                RED
            } else {
                GREEN
            })
        });
    }
}

#[test]
fn cursor_moves_between_outputs() {
    let comp = Compositor::with(two_outputs());
    let mut a = App::new(&comp);
    point(&comp, 2, (50, 50));
    let mut b = App::new(&comp);
    point(&comp, 1, (100, 100));
    a.cursor((8, 8), 1, (0, 0));
    expect_frame(&comp, 1, "cursor on output 1", cursor_at((100, 100), (8, 8), BG));
    expect_frame(&comp, 2, "no cursor on output 2", |_, _| Some(BG));
    point(&comp, 2, (120, 130));
    b.cursor((8, 8), 1, (2, 2));
    expect_frame(&comp, 2, "cursor on output 2", cursor_at((118, 128), (8, 8), BG));
    expect_frame(&comp, 1, "cursor gone from output 1", |_, _| Some(BG));
}

#[test]
fn cursor_straddling_two_outputs_is_drawn_on_both() {
    let comp = Compositor::with(two_outputs());
    let mut app = App::new(&comp);
    point(&comp, 1, (797, 100));
    app.cursor((8, 8), 1, (0, 0));
    expect_frame(&comp, 1, "left part of the cursor", cursor_at((797, 100), (8, 8), BG));
    expect_frame(&comp, 2, "right part of the cursor", cursor_at((-3, 100), (8, 8), 0xff000000));
}

#[test]
fn surface_cursor_on_a_scale_two_output() {
    let comp = Compositor::with(Options { config: scale_two, ..Default::default() });
    let mut app = App::new(&comp);
    point(&comp, 1, (100, 75));
    app.cursor((16, 16), 2, (2, 1));
    expect_frame(&comp, 1, "scale 2 cursor buffer is shown 1:1", cursor_at((196, 148), (16, 16), BG));
    app.cursor((8, 8), 1, (2, 1));
    wait_for("scale 1 cursor buffer doubled", || {
        let snap = snapshot(&comp, 1).ok_or("no frame")?;
        match changed_box(&snap, BG) {
            Some(b) if b == (196, 148, 211, 163) => Ok(()),
            other => Err(format!("cursor covers {other:?}")),
        }
    });
}

#[test]
fn cursor_on_a_rotated_output_is_placed_in_logical_coordinates() {
    for plane in [false, true] {
        let comp = Compositor::with(Options { config: rotated, cursor_plane: plane, ..Default::default() });
        let mut app = App::new(&comp);
        point(&comp, 1, (100, 200));
        app.cursor((8, 8), 1, (1, 1));
        expect_frame(&comp, 1, "cursor on a 90 degree output", |px, py| {
            let (lx, ly) = (599 - py, px);
            let (i, j) = (lx - 99, ly - 199);
            Some(if (0..8).contains(&i) && (0..8).contains(&j) { pattern(i, j) } else { BG })
        });
        assert_eq!(comp.plane_cursor(1), None, "the plane cannot rotate the image");
    }
}

// Cursor plane

#[test]
fn cursor_plane_receives_the_surface_cursor_image_and_position() {
    let comp = Compositor::with(Options { cursor_plane: true, ..Default::default() });
    let mut app = App::new(&comp);
    point(&comp, 1, (200, 150));
    app.cursor((8, 8), 1, (3, 2));
    expect_frame(&comp, 1, "plane cursor", cursor_at((197, 148), (8, 8), BG));
    assert_eq!(comp.plane_cursor(1), Some(((8, 8), (197, 148))));
    point(&comp, 1, (20, 500));
    expect_frame(&comp, 1, "plane cursor after motion", cursor_at((17, 498), (8, 8), BG));
    assert_eq!(comp.plane_cursor(1), Some(((8, 8), (17, 498))));
    point(&comp, 1, (1, 1));
    expect_frame(&comp, 1, "plane cursor partly off screen", cursor_at((-2, -1), (8, 8), BG));
    assert_eq!(comp.plane_cursor(1), Some(((8, 8), (-2, -1))));
    point(&comp, 1, (200, 150));
    expect_frame(&comp, 1, "plane cursor back", cursor_at((197, 148), (8, 8), BG));
    for (x, y) in (197..205).flat_map(|x| (148..156).map(move |y| (x, y))) {
        assert_eq!(comp.composited_pixel(1, (x, y)), BG, "the plane cursor is also composited at {x},{y}");
    }
}

fn named_cursor_frame(plane: bool) -> (Snap, Option<((i32, i32), (i32, i32))>) {
    let comp = Compositor::with(Options { cursor_plane: plane, ..Default::default() });
    let mut app = App::new(&comp);
    let black = app.g.shm.buffer(&mut app.c, (800, 600), 0xff000000);
    app.c.send(app.w.surface, "attach", args![black, 0, 0]);
    app.c.send(app.w.surface, "damage_buffer", args![0, 0, 800, 600]);
    app.c.send(app.w.surface, "commit", args![]);
    point(&comp, 1, (300, 200));
    app.c.ok();
    settle();
    point(&comp, 1, (301, 201));
    point(&comp, 1, (300, 200));
    app.c.ok();
    settle();
    (snapshot(&comp, 1).unwrap(), comp.plane_cursor(1))
}

#[test]
fn cursor_plane_shows_the_named_cursor_like_the_composited_one() {
    let (composited, none) = named_cursor_frame(false);
    assert_eq!(none, None);
    let (planed, plane) = named_cursor_frame(true);
    let ((w, h), (x, y)) = plane.expect("the named cursor uses the plane");
    assert!(w <= 64 && h <= 64 && x <= 300 && y <= 200 && x + w > 300 && y + h > 200, "{plane:?}");
    let differ: Vec<(i32, i32)> = (0..600)
        .flat_map(|y| (0..800).map(move |x| (x, y)))
        .filter(|&(x, y)| composited.at(x, y) != planed.at(x, y))
        .collect();
    assert!(differ.is_empty(), "plane frame differs from the composited frame at {:?}", &differ[..differ.len().min(8)]);
    assert!(changed_box(&planed, 0).is_some(), "a cursor is visible");
}

#[test]
fn cursor_plane_falls_back_to_compositing_large_cursors() {
    let comp = Compositor::with(Options { cursor_plane: true, ..Default::default() });
    let mut app = App::new(&comp);
    point(&comp, 1, (200, 150));
    app.cursor((100, 70), 1, (0, 0));
    expect_frame(&comp, 1, "composited large cursor", cursor_at((200, 150), (100, 70), BG));
    assert_eq!(comp.plane_cursor(1), None);
    app.cursor((8, 8), 1, (0, 0));
    expect_frame(&comp, 1, "small cursor again", cursor_at((200, 150), (8, 8), BG));
    assert_eq!(comp.plane_cursor(1), Some(((8, 8), (200, 150))));
}

#[test]
fn cursor_plane_on_a_scale_two_output_takes_scale_two_buffers() {
    let comp = Compositor::with(Options { config: scale_two, cursor_plane: true, ..Default::default() });
    let mut app = App::new(&comp);
    point(&comp, 1, (100, 75));
    app.cursor((16, 16), 2, (2, 1));
    expect_frame(&comp, 1, "scale 2 cursor in the plane", cursor_at((196, 148), (16, 16), BG));
    assert_eq!(comp.plane_cursor(1), Some(((16, 16), (196, 148))));
    app.cursor((8, 8), 1, (2, 1));
    wait_for("scale 1 cursor composited at double size", || {
        let snap = snapshot(&comp, 1).ok_or("no frame")?;
        match changed_box(&snap, BG) {
            Some(b) if b == (196, 148, 211, 163) => Ok(()),
            other => Err(format!("cursor covers {other:?}")),
        }
    });
    assert_eq!(comp.plane_cursor(1), None, "a scale 1 buffer needs scaling, which the plane cannot do");
}

#[test]
fn cursor_plane_follows_the_pointer_across_outputs() {
    let comp = Compositor::with(Options { cursor_plane: true, ..two_outputs() });
    let mut a = App::new(&comp);
    point(&comp, 2, (50, 50));
    let mut b = App::new(&comp);
    point(&comp, 1, (100, 100));
    a.cursor((8, 8), 1, (0, 0));
    expect_frame(&comp, 1, "plane cursor on output 1", cursor_at((100, 100), (8, 8), BG));
    assert_eq!(comp.plane_cursor(1), Some(((8, 8), (100, 100))));
    point(&comp, 2, (300, 200));
    b.cursor((8, 8), 1, (1, 1));
    expect_frame(&comp, 2, "plane cursor on output 2", cursor_at((299, 199), (8, 8), BG));
    expect_frame(&comp, 1, "output 1 without cursor", |_, _| Some(BG));
    assert_eq!(comp.plane_cursor(2), Some(((8, 8), (299, 199))));
    assert_eq!(comp.plane_cursor(1), None);
}

// Capture

struct Target {
    fd: OwnedFd,
    buffer: Id,
    size: (i32, i32),
}

impl Target {
    fn new(c: &mut Client, shm: Id, (w, h): (i32, i32)) -> Self {
        let len = (w * h * 4).max(4) as usize;
        let fd = memfd(len, |_| 0x0012_3456);
        let pool = c.send(shm, "create_pool", args![fd.as_fd(), len as i32]);
        let buffer = c.send(pool, "create_buffer", args![0, w, h, w * 4, ARGB8888]);
        c.send(pool, "destroy", args![]);
        Target { fd, buffer, size: (w, h) }
    }

    fn pixel(&self, (x, y): (i32, i32)) -> u32 {
        let mut word = [0u8; 4];
        rustix::io::pread(&self.fd, &mut word, ((y * self.size.0 + x) * 4) as u64).unwrap();
        u32::from_ne_bytes(word)
    }

    fn check(&self, what: &str, want: impl Fn(i32, i32) -> u32) {
        let mut bad = vec![];
        for y in 0..self.size.1 {
            for x in 0..self.size.0 {
                let (got, want) = (self.pixel((x, y)) & 0xffffff, want(x, y) & 0xffffff);
                if got != want {
                    bad.push(format!("({x},{y}) {got:06x} != {want:06x}"));
                }
            }
        }
        assert!(bad.is_empty(), "{what}: {} pixels differ, e.g. {:?}", bad.len(), &bad[..bad.len().min(8)]);
    }
}

struct Capture {
    manager: Id,
    outputs: Id,
    toplevels: Id,
    list: Id,
}

impl Capture {
    fn new(c: &mut Client) -> Self {
        Capture {
            manager: c.bind("ext_image_copy_capture_manager_v1", 1),
            outputs: c.bind("ext_output_image_capture_source_manager_v1", 1),
            toplevels: c.bind("ext_foreign_toplevel_image_capture_source_manager_v1", 1),
            list: c.bind("ext_foreign_toplevel_list_v1", 1),
        }
    }

    fn output(&self, c: &mut Client, index: usize) -> Id {
        let name = c.globals_of("wl_output")[index];
        let output = c.bind_global(name, 4);
        c.ok();
        c.send(self.outputs, "create_source", args![output])
    }

    fn toplevel(&self, c: &mut Client, title: &str) -> Id {
        let list = self.list;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            c.ok();
            let handles: Vec<Id> = c.find(list, "toplevel").iter().filter_map(|e| e.obj(0)).collect();
            let titled = handles.into_iter().find(|&h| c.last(h, "title").and_then(|e| e.str(0)) == Some(title));
            if let Some(handle) = titled {
                return c.send(self.toplevels, "create_source", args![handle]);
            }
            assert!(Instant::now() < deadline, "no toplevel titled {title}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn session(&self, c: &mut Client, source: Id, options: u32) -> (Id, (i32, i32)) {
        let session = c.send(self.manager, "create_session", args![source, options]);
        c.wait(|e| e.is(session, "done") || e.is(session, "stopped"));
        let size = c.last(session, "buffer_size").map(|e| (e.int(0), e.int(1))).expect("buffer_size");
        (session, size)
    }

    fn capture(&self, c: &mut Client, session: Id, target: &Target) -> Frame {
        let mark = c.mark();
        let frame = c.send(session, "create_frame", args![]);
        c.send(frame, "attach_buffer", args![target.buffer]);
        c.send(frame, "damage_buffer", args![0, 0, target.size.0, target.size.1]);
        c.send(frame, "capture", args![]);
        Frame { id: frame, mark }
    }
}

#[derive(Clone, Copy)]
struct Frame {
    id: Id,
    mark: usize,
}

fn within(c: &mut Client, mark: usize, wait: Duration, f: impl Fn(&Event) -> bool) -> Option<usize> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(i) = (mark..c.events.len()).find(|&i| f(&c.events[i])) {
            return Some(i);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || c.closed || c.error.is_some() {
            return None;
        }
        c.read(Some(left));
    }
}

fn ready(c: &mut Client, frame: Frame, wait: Duration) -> Option<Result<Vec<(i32, i32, i32, i32)>, u32>> {
    let id = frame.id;
    let i = within(c, frame.mark, wait, |e| e.is(id, "ready") || e.is(id, "failed"))?;
    let e = &c.events[i];
    if e.name == "failed" {
        return Some(Err(e.uint(0)));
    }
    let damage = c.since(frame.mark).iter().filter(|e| e.is(id, "damage"));
    Some(Ok(damage.map(|e| (e.int(0), e.int(1), e.int(2), e.int(3))).collect()))
}

fn expect_ready(c: &mut Client, frame: Frame) -> Vec<(i32, i32, i32, i32)> {
    match ready(c, frame, Duration::from_secs(5)) {
        Some(Ok(damage)) => damage,
        other => panic!("capture frame did not become ready: {other:?} {:?}", c.error),
    }
}

fn covers(damage: &[(i32, i32, i32, i32)], (x, y, w, h): (i32, i32, i32, i32)) -> bool {
    (y..y + h).all(|py| {
        (x..x + w).all(|px| damage.iter().any(|d| px >= d.0 && py >= d.1 && px < d.0 + d.2 && py < d.1 + d.3))
    })
}

#[test]
fn output_capture_paints_the_cursor_only_when_asked_also_with_a_cursor_plane() {
    for plane in [false, true] {
        let comp = Compositor::with(Options { cursor_plane: plane, ..Default::default() });
        let mut app = App::new(&comp);
        point(&comp, 1, (200, 150));
        app.cursor((8, 8), 1, (3, 2));
        expect_frame(&comp, 1, "cursor on screen", cursor_at((197, 148), (8, 8), BG));
        let cap = Capture::new(&mut app.c);
        let source = cap.output(&mut app.c, 0);
        let shm = app.g.shm.shm;
        for (options, want) in [(0, None), (1, Some((197, 148)))] {
            let (session, size) = cap.session(&mut app.c, source, options);
            assert_eq!(size, (800, 600));
            let target = Target::new(&mut app.c, shm, size);
            let frame = cap.capture(&mut app.c, session, &target);
            expect_ready(&mut app.c, frame);
            let what = format!("output capture, paint_cursors {options}, cursor plane {plane}");
            match want {
                None => target.check(&what, |_, _| BG),
                Some(at) => target.check(&what, |x, y| cursor_at(at, (8, 8), BG)(x, y).unwrap()),
            }
        }
    }
}

#[test]
fn output_capture_frames_follow_cursor_motion_only_with_paint_cursors() {
    let comp = Compositor::with(Options { cursor_plane: true, ..Default::default() });
    let mut app = App::new(&comp);
    point(&comp, 1, (200, 150));
    app.cursor((8, 8), 1, (0, 0));
    let cap = Capture::new(&mut app.c);
    let source = cap.output(&mut app.c, 0);
    let shm = app.g.shm.shm;
    let (painted, size) = cap.session(&mut app.c, source, 1);
    let (plain, _) = cap.session(&mut app.c, source, 0);
    let a = Target::new(&mut app.c, shm, size);
    let b = Target::new(&mut app.c, shm, size);
    let first = cap.capture(&mut app.c, painted, &a);
    expect_ready(&mut app.c, first);
    let other = cap.capture(&mut app.c, plain, &b);
    expect_ready(&mut app.c, other);
    app.c.send(first.id, "destroy", args![]);
    app.c.send(other.id, "destroy", args![]);
    let second = cap.capture(&mut app.c, painted, &a);
    let quiet = cap.capture(&mut app.c, plain, &b);
    assert!(ready(&mut app.c, second, Duration::from_millis(200)).is_none(), "nothing changed yet");
    point(&comp, 1, (500, 400));
    let damage = expect_ready(&mut app.c, second);
    a.check("capture after cursor motion", |x, y| cursor_at((500, 400), (8, 8), BG)(x, y).unwrap());
    assert!(covers(&damage, (200, 150, 8, 8)), "damage {damage:?} misses the old cursor position");
    assert!(covers(&damage, (500, 400, 8, 8)), "damage {damage:?} misses the new cursor position");
    assert!(!covers(&damage, (10, 10, 1, 1)), "damage {damage:?} covers unchanged areas");
    assert!(
        ready(&mut app.c, quiet, Duration::from_millis(300)).is_none(),
        "a capture without cursors got a new frame for cursor motion"
    );
}

fn tiled_pair(comp: &Compositor) -> App {
    let mut app = App::new(comp);
    let g = Globals::new(&mut app.c);
    let right = Window::new(&mut app.c, &g, BLUE);
    app.c.send(right.toplevel, "set_title", args!["right"]);
    app.c.send(app.w.toplevel, "set_title", args!["left"]);
    app.c.ok();
    let left = &app.w;
    let cfg = app.c.events.iter().rev().find(|e| e.is(left.xdg_surface, "configure")).map(|e| e.uint(0)).unwrap();
    let size = app.c.last(left.toplevel, "configure").map(|e| (e.int(0), e.int(1))).unwrap();
    assert_eq!(size, (400, 600));
    app.c.send(left.xdg_surface, "ack_configure", args![cfg]);
    let buffer = app.g.shm.buffer(&mut app.c, size, RED);
    app.c.send(left.surface, "attach", args![buffer, 0, 0]);
    app.c.send(left.surface, "damage_buffer", args![0, 0, size.0, size.1]);
    app.c.send(left.surface, "commit", args![]);
    app.w.size = size;
    assert_eq!(right.size, (400, 600));
    point(comp, 1, (500, 100));
    app.set(None, (0, 0));
    expect_frame(comp, 1, "two tiles", |x, _| Some(if x < 400 { RED } else { BLUE }));
    app
}

#[test]
fn toplevel_capture_paints_the_cursor_relative_to_the_window() {
    let comp = Compositor::new();
    let mut app = tiled_pair(&comp);
    point(&comp, 1, (500, 100));
    app.cursor((8, 8), 1, (3, 2));
    let cap = Capture::new(&mut app.c);
    let source = cap.toplevel(&mut app.c, "right");
    let shm = app.g.shm.shm;
    let (painted, size) = cap.session(&mut app.c, source, 1);
    assert_eq!(size, (400, 600));
    let (plain, _) = cap.session(&mut app.c, source, 0);
    let a = Target::new(&mut app.c, shm, size);
    let b = Target::new(&mut app.c, shm, size);
    let fa = cap.capture(&mut app.c, painted, &a);
    let fb = cap.capture(&mut app.c, plain, &b);
    expect_ready(&mut app.c, fa);
    expect_ready(&mut app.c, fb);
    a.check("toplevel capture with cursor", |x, y| cursor_at((97, 98), (8, 8), BLUE)(x, y).unwrap());
    b.check("toplevel capture without cursor", |_, _| BLUE);
    app.c.send(fa.id, "destroy", args![]);
    point(&comp, 1, (100, 100));
    app.cursor((8, 8), 1, (3, 2));
    let fa = cap.capture(&mut app.c, painted, &a);
    expect_ready(&mut app.c, fa);
    a.check("toplevel capture with the cursor over another window", |_, _| BLUE);
}

#[test]
fn cursor_session_reports_enter_hotspot_position_and_leave_per_output() {
    let comp = Compositor::with(two_outputs());
    let mut app = App::new(&comp);
    point(&comp, 2, (50, 50));
    let mut other = App::new(&comp);
    point(&comp, 1, (200, 150));
    app.cursor((8, 8), 1, (3, 2));
    let cap = Capture::new(&mut app.c);
    let source = cap.output(&mut app.c, 0);
    let mark = app.c.mark();
    let cursor = app.c.send(cap.manager, "create_pointer_cursor_session", args![source, app.seat.pointer]);
    let session = app.c.send(cursor, "get_capture_session", args![]);
    app.c.wait(|e| e.is(session, "done"));
    app.c.ok();
    let names = |c: &Client, from: usize| -> Vec<(&'static str, i32, i32)> {
        let of = c.since(from).iter().filter(|e| e.obj == cursor);
        of.map(|e| (e.name, e.args.first().map_or(0, |_| e.int(0)), e.args.get(1).map_or(0, |_| e.int(1)))).collect()
    };
    assert_eq!(names(&app.c, mark), [("enter", 0, 0), ("position", 200, 150), ("hotspot", 3, 2)]);
    assert_eq!(app.c.last(session, "buffer_size").map(|e| (e.int(0), e.int(1))), Some((8, 8)));
    let target = Target::new(&mut app.c, app.g.shm.shm, (8, 8));
    let frame = cap.capture(&mut app.c, session, &target);
    expect_ready(&mut app.c, frame);
    target.check("cursor session frame", pattern);
    let mark = app.c.mark();
    point(&comp, 1, (300, 210));
    app.c.ok();
    assert_eq!(names(&app.c, mark), [("position", 300, 210)]);
    let mark = app.c.mark();
    point(&comp, 2, (300, 210));
    other.cursor((8, 8), 1, (1, 1));
    app.c.ok();
    assert_eq!(names(&app.c, mark), [("leave", 0, 0)]);
    let mark = app.c.mark();
    point(&comp, 1, (100, 120));
    app.cursor((8, 8), 1, (3, 2));
    app.c.ok();
    let events = names(&app.c, mark);
    assert_eq!(events.first(), Some(&("enter", 0, 0)), "{events:?}");
    assert_eq!(events.iter().rev().find(|e| e.0 == "position"), Some(&("position", 100, 120)), "{events:?}");
}

#[test]
fn cursor_session_frames_follow_cursor_image_changes() {
    let comp = Compositor::new();
    let mut app = App::new(&comp);
    point(&comp, 1, (200, 150));
    let surface = app.cursor((8, 8), 1, (0, 0));
    let cap = Capture::new(&mut app.c);
    let source = cap.output(&mut app.c, 0);
    let cursor = app.c.send(cap.manager, "create_pointer_cursor_session", args![source, app.seat.pointer]);
    let session = app.c.send(cursor, "get_capture_session", args![]);
    app.c.wait(|e| e.is(session, "done"));
    let target = Target::new(&mut app.c, app.g.shm.shm, (8, 8));
    let frame = cap.capture(&mut app.c, session, &target);
    expect_ready(&mut app.c, frame);
    app.c.send(frame.id, "destroy", args![]);
    let frame = cap.capture(&mut app.c, session, &target);
    app.attach(surface, (8, 8), 1, |_, _| GREEN);
    app.c.send(surface, "commit", args![]);
    expect_ready(&mut app.c, frame);
    target.check("updated cursor image", |_, _| GREEN);
}

#[test]
fn cursor_session_positions_are_in_buffer_pixels_on_a_scale_two_output() {
    let comp = Compositor::with(Options { config: scale_two, ..Default::default() });
    let mut app = App::new(&comp);
    point(&comp, 1, (100, 75));
    app.cursor((16, 16), 2, (2, 1));
    let cap = Capture::new(&mut app.c);
    let source = cap.output(&mut app.c, 0);
    let cursor = app.c.send(cap.manager, "create_pointer_cursor_session", args![source, app.seat.pointer]);
    let session = app.c.send(cursor, "get_capture_session", args![]);
    app.c.wait(|e| e.is(session, "done"));
    app.c.ok();
    assert_eq!(app.c.last(session, "buffer_size").map(|e| (e.int(0), e.int(1))), Some((16, 16)));
    assert_eq!(app.c.last(cursor, "position").map(|e| (e.int(0), e.int(1))), Some((200, 150)));
    assert_eq!(app.c.last(cursor, "hotspot").map(|e| (e.int(0), e.int(1))), Some((4, 2)));
}

#[test]
fn cursor_session_enters_when_the_image_overlaps_the_output() {
    let comp = Compositor::with(two_outputs());
    let mut app = App::new(&comp);
    point(&comp, 2, (50, 50));
    let mut right = App::new(&comp);
    point(&comp, 2, (2, 100));
    right.cursor((8, 8), 1, (6, 0));
    let cap = Capture::new(&mut right.c);
    let source = cap.output(&mut right.c, 0);
    let cursor = right.c.send(cap.manager, "create_pointer_cursor_session", args![source, right.seat.pointer]);
    right.c.send(cursor, "get_capture_session", args![]);
    right.c.ok();
    settle();
    right.c.ok();
    assert_eq!(right.c.count(cursor, "enter"), 1, "the cursor image overlaps output 1 by 4 pixels");
    assert_eq!(right.c.last(cursor, "position").map(|e| (e.int(0), e.int(1))), Some((802, 100)));
    let _ = app.w.size;
    app.c.ok();
}

fn first_scale_two(info: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    let scale = (info.name == "HEADLESS-1").then_some(2.0);
    OutputConfig { enabled: true, scale, ..Default::default() }
}

#[test]
fn cursor_session_images_use_the_scale_of_the_captured_output() {
    let comp = Compositor::with(Options { config: first_scale_two, ..two_outputs() });
    let mut app = App::new(&comp);
    point(&comp, 1, (396, 100));
    app.cursor((16, 16), 2, (0, 0));
    let cap = Capture::new(&mut app.c);
    let source = cap.output(&mut app.c, 1);
    let cursor = app.c.send(cap.manager, "create_pointer_cursor_session", args![source, app.seat.pointer]);
    let session = app.c.send(cursor, "get_capture_session", args![]);
    app.c.wait(|e| e.is(session, "done"));
    app.c.ok();
    settle();
    app.c.ok();
    assert_eq!(app.c.count(cursor, "enter"), 1, "the 8x8 logical cursor reaches 4 pixels into output 2");
    assert_eq!(app.c.last(cursor, "position").map(|e| (e.int(0), e.int(1))), Some((-4, 100)));
    assert_eq!(app.c.last(session, "buffer_size").map(|e| (e.int(0), e.int(1))), Some((8, 8)));
}

#[test]
fn cursor_session_for_a_toplevel_tracks_the_pointer_over_the_window() {
    let comp = Compositor::new();
    let mut app = tiled_pair(&comp);
    point(&comp, 1, (500, 100));
    app.cursor((8, 8), 1, (3, 2));
    let cap = Capture::new(&mut app.c);
    let source = cap.toplevel(&mut app.c, "right");
    let cursor = app.c.send(cap.manager, "create_pointer_cursor_session", args![source, app.seat.pointer]);
    let session = app.c.send(cursor, "get_capture_session", args![]);
    app.c.wait(|e| e.is(session, "done") || e.is(session, "stopped"));
    app.c.ok();
    assert_eq!(app.c.count(cursor, "enter"), 1, "the pointer is over the captured window");
    assert_eq!(app.c.last(cursor, "position").map(|e| (e.int(0), e.int(1))), Some((100, 100)));
    point(&comp, 1, (100, 100));
    app.c.ok();
    assert_eq!(app.c.count(cursor, "leave"), 1, "the cursor left the captured window");
}

fn mirrored(info: &OutputInfo, _: &[OutputInfo]) -> OutputConfig {
    let mirror = (info.name == "HEADLESS-2").then(|| "HEADLESS-1".to_string());
    OutputConfig { enabled: true, mirror, ..Default::default() }
}

#[test]
fn mirror_shows_the_source_cursor_scaled() {
    let comp = Compositor::with(Options {
        outputs: vec![(800, 600), (400, 300)],
        config: mirrored,
        cursor_plane: true,
        ..Default::default()
    });
    let mut app = App::new(&comp);
    point(&comp, 1, (200, 150));
    app.cursor((8, 8), 1, (0, 0));
    expect_frame(&comp, 1, "cursor on the source", cursor_at((200, 150), (8, 8), BG));
    wait_for("cursor on the mirror", || {
        let snap = snapshot(&comp, 2).ok_or("no frame")?;
        match changed_box(&snap, BG) {
            Some(b) if b == (100, 75, 103, 78) => Ok(()),
            other => Err(format!("cursor covers {other:?}")),
        }
    });
    assert_eq!(comp.plane_cursor(2), None, "the mirror composites the cursor");
}

#[test]
fn cursor_session_leaves_while_the_session_is_locked() {
    let comp = Compositor::with(two_outputs());
    let mut app = App::new(&comp);
    point(&comp, 1, (200, 150));
    app.cursor((8, 8), 1, (3, 2));
    let cap = Capture::new(&mut app.c);
    let source = cap.output(&mut app.c, 0);
    let cursor = app.c.send(cap.manager, "create_pointer_cursor_session", args![source, app.seat.pointer]);
    app.c.ok();
    assert_eq!(app.c.count(cursor, "enter"), 1);
    let mut locker = comp.connect();
    let manager = locker.bind("ext_session_lock_manager_v1", 1);
    let lock = locker.send(manager, "lock", args![]);
    locker.ok();
    let mark = app.c.mark();
    point(&comp, 1, (300, 200));
    app.c.ok();
    let seen: Vec<&str> = app.c.since(mark).iter().filter(|e| e.obj == cursor).map(|e| e.name).collect();
    assert_eq!(seen, ["leave"], "the cursor must not be reported while locked");
    locker.wait(|e| e.is(lock, "locked"));
    locker.send(lock, "unlock_and_destroy", args![]);
    locker.ok();
    point(&comp, 1, (310, 210));
    app.c.ok();
    assert_eq!(app.c.count(cursor, "enter"), 2, "the cursor is reported again after unlocking");
}
