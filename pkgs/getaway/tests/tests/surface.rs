use getaway_tests::*;
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use std::time::Duration;

const BG: u32 = 0x303030;
const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;
const YELLOW: u32 = 0xffffff00;
const DRM_XRGB8888: u32 = 0x34325258;
const DRM_ARGB8888: u32 = 0x34325241;

fn rgb(comp: &Compositor, (x, y): (i32, i32)) -> u32 {
    comp.pixel(1, (x, y)) & 0xffffff
}

fn present(c: &mut Client, surface: Id) {
    let frame = c.send(surface, "frame", args![]);
    c.send(surface, "commit", args![]);
    c.wait(|e| e.is(frame, "done"));
}

fn fill(c: &mut Client, shm: Id, (w, h): (i32, i32), format: u32, color: impl Fn(i32, i32) -> u32) -> Id {
    let size = (w * h * 4) as usize;
    let fd = memfd(size, |i| color(i as i32 % w, i as i32 / w));
    let pool = c.send(shm, "create_pool", args![fd, size as i32]);
    let buffer = c.send(pool, "create_buffer", args![0, w, h, w * 4, format]);
    c.send(pool, "destroy", args![]);
    buffer
}

fn now_ns() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

fn timestamp(c: &mut Client, timer: Id, ns: u64) {
    let sec = ns / 1_000_000_000;
    c.send(timer, "set_timestamp", args![(sec >> 32) as u32, sec as u32, (ns % 1_000_000_000) as u32]);
}

fn fired(c: &Client, since: usize, obj: Id, name: &str) -> usize {
    c.since(since).iter().filter(|e| e.is(obj, name)).count()
}

fn error_code(c: &Client) -> Option<(Id, u32)> {
    c.error.as_ref().map(|e| (e.object, e.code))
}

struct Scene {
    c: Client,
    g: Globals,
    w: Window,
    ticker: Id,
}

impl Scene {
    fn new(comp: &Compositor) -> Self {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let w = Window::new(&mut c, &g, 0xff000000 | BG);
        let ticker = g.surface(&mut c);
        let sub = c.send(g.subcompositor, "get_subsurface", args![ticker, w.surface]);
        c.send(sub, "set_desync", args![]);
        c.send(sub, "set_position", args![799, 599]);
        let buffer = g.shm.buffer(&mut c, (1, 1), 0xff000000 | BG);
        c.send(ticker, "attach", args![buffer, 0, 0]);
        c.send(ticker, "commit", args![]);
        present(&mut c, w.surface);
        Scene { c, g, w, ticker }
    }

    fn present(&mut self) {
        present(&mut self.c, self.w.surface);
    }

    fn tick(&mut self) {
        present(&mut self.c, self.ticker);
    }

    fn buffer(&mut self, size: (i32, i32), color: u32) -> Id {
        self.g.shm.buffer(&mut self.c, size, color)
    }

    fn sub(&mut self, parent: Id, at: (i32, i32), size: (i32, i32), color: u32) -> (Id, Id) {
        let surface = self.g.surface(&mut self.c);
        let sub = self.c.send(self.g.subcompositor, "get_subsurface", args![surface, parent]);
        self.c.send(sub, "set_position", args![at.0, at.1]);
        let buffer = self.buffer(size, color);
        self.c.send(surface, "attach", args![buffer, 0, 0]);
        self.c.send(surface, "commit", args![]);
        (surface, sub)
    }

    fn wait_release(&mut self, buffer: Id) {
        for _ in 0..20 {
            self.c.roundtrip();
            if self.c.count(buffer, "release") > 0 {
                return;
            }
            self.tick();
        }
        panic!("buffer {buffer:?} was never released");
    }
}

fn manual() -> Compositor {
    Compositor::with(Options { manual_vblank: true, ..Default::default() })
}

fn flip_until(comp: &Compositor, c: &mut Client, callback: Id, since: usize) {
    for _ in 0..20 {
        let n = comp.presented();
        comp.vblank(1);
        c.roundtrip();
        if fired(c, since, callback, "done") > 0 {
            return;
        }
        comp.wait_presented(n);
    }
    panic!("frame callback never fired");
}

fn next_frame(comp: &Compositor, c: &mut Client) {
    let n = comp.presented();
    comp.vblank(1);
    c.roundtrip();
    comp.wait_presented(n);
}

fn map_manual(comp: &Compositor, c: &mut Client, g: &Globals, color: u32) -> Window {
    let mut w = Window::unmapped(c, g);
    let (serial, size, _) = w.configure(c);
    let size = if size.0 == 0 || size.1 == 0 { (100, 100) } else { size };
    c.send(w.xdg_surface, "ack_configure", args![serial]);
    let buffer = g.shm.buffer(c, size, color);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    let since = c.mark();
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    flip_until(comp, c, frame, since);
    w.size = size;
    w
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

    #[repr(C)]
    #[derive(Default)]
    struct TimelineArray {
        handles: u64,
        points: u64,
        count: u32,
        flags: u32,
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
        pub size: u64,
    }

    pub fn dumb((w, h): (u32, u32), color: u32) -> Option<Dumb> {
        let card = node("card")?;
        let mut create = CreateDumb { height: h, width: w, bpp: 32, ..Default::default() };
        unsafe {
            ioctl(&card, Updater::<{ opcode::read_write::<CreateDumb>(b'd', 0xB2) }, _>::new(&mut create)).ok()?;
        }
        let mut prime = PrimeHandle { handle: create.handle, flags: CLOEXEC_RDWR, fd: -1 };
        unsafe {
            ioctl(&card, Updater::<{ opcode::read_write::<PrimeHandle>(b'd', 0x2d) }, _>::new(&mut prime)).ok()?;
        }
        let fd = unsafe { OwnedFd::from_raw_fd(prime.fd) };
        let len = create.size as usize;
        unsafe {
            use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
            if let Ok(ptr) =
                mmap(std::ptr::null_mut(), len, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, &fd, 0)
            {
                std::slice::from_raw_parts_mut(ptr.cast::<u32>(), len / 4).fill(color);
                let _ = munmap(ptr, len);
            }
        }
        Some(Dumb { fd, stride: create.pitch, size: create.size })
    }

    pub struct Syncobj {
        dev: OwnedFd,
        handle: u32,
    }

    impl Syncobj {
        pub fn new() -> Option<(Self, OwnedFd)> {
            let dev = node("renderD")?;
            let mut create = SyncobjCreate::default();
            unsafe {
                ioctl(&dev, Updater::<{ opcode::read_write::<SyncobjCreate>(b'd', 0xBF) }, _>::new(&mut create))
                    .ok()?;
            }
            let mut handle = SyncobjHandle { handle: create.handle, fd: -1, ..Default::default() };
            unsafe {
                ioctl(&dev, Updater::<{ opcode::read_write::<SyncobjHandle>(b'd', 0xC1) }, _>::new(&mut handle))
                    .ok()?;
            }
            let fd = unsafe { OwnedFd::from_raw_fd(handle.fd) };
            Some((Syncobj { dev, handle: create.handle }, fd))
        }

        pub fn signal(&self, point: u64) {
            let (handle, point) = (self.handle, point);
            let mut array = TimelineArray {
                handles: &handle as *const u32 as u64,
                points: &point as *const u64 as u64,
                count: 1,
                flags: 0,
            };
            unsafe {
                ioctl(&self.dev, Updater::<{ opcode::read_write::<TimelineArray>(b'd', 0xCD) }, _>::new(&mut array))
                    .expect("timeline signal");
            }
        }
    }
}

fn dmabuf_buffer(c: &mut Client, size: (i32, i32), color: u32, flags: u32) -> Id {
    let dmabuf = c.bind("zwp_linux_dmabuf_v1", 4);
    let dumb = drm::dumb((size.0 as u32, size.1 as u32), color).expect("cannot allocate a dumb buffer");
    let params = c.send(dmabuf, "create_params", args![]);
    c.send(params, "add", args![dumb.fd, 0u32, 0u32, dumb.stride, 0u32, 0u32]);
    let buffer = c.send(params, "create_immed", args![size.0, size.1, DRM_XRGB8888, flags]);
    c.send(params, "destroy", args![]);
    buffer
}

// wl_surface

#[test]
fn attached_buffer_is_shown_only_after_commit() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (100, 100), RED);
    s.present();
    s.c.send(sub, "set_desync", args![]);
    present(&mut s.c, child);
    assert_eq!(rgb(&comp, (150, 150)), RED & 0xffffff);
    let green = s.buffer((100, 100), GREEN);
    s.c.send(child, "attach", args![green, 0, 0]);
    s.c.send(child, "damage_buffer", args![0, 0, 100, 100]);
    s.tick();
    assert_eq!(rgb(&comp, (150, 150)), RED & 0xffffff);
    present(&mut s.c, child);
    assert_eq!(rgb(&comp, (150, 150)), GREEN & 0xffffff);
}

#[test]
fn frame_callback_fires_only_for_a_committed_request() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let since = s.c.mark();
    let early = s.c.send(s.w.surface, "frame", args![]);
    s.tick();
    s.tick();
    assert_eq!(fired(&s.c, since, early, "done"), 0);
    s.present();
    s.c.roundtrip();
    assert_eq!(fired(&s.c, since, early, "done"), 1);
}

#[test]
fn frame_callbacks_fire_in_request_order() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let first = s.c.send(s.w.surface, "frame", args![]);
    let second = s.c.send(s.w.surface, "frame", args![]);
    s.c.send(s.w.surface, "commit", args![]);
    s.c.wait(|e| e.is(second, "done"));
    let done: Vec<Id> = s.c.events.iter().filter(|e| e.name == "done").map(|e| e.obj).collect();
    let at = |id| done.iter().position(|&d| d == id).expect("callback fired");
    assert!(at(first) < at(second));
}

#[test]
fn replaced_buffer_is_released_and_the_shown_one_is_not() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    let first = s.buffer((50, 50), YELLOW);
    s.c.send(child, "attach", args![first, 0, 0]);
    s.c.send(child, "commit", args![]);
    s.present();
    let second = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![second, 0, 0]);
    s.c.send(child, "commit", args![]);
    s.present();
    s.wait_release(first);
    s.tick();
    s.c.roundtrip();
    assert_eq!(s.c.count(second, "release"), 0);
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
}

#[test]
fn reattaching_the_shown_buffer_does_not_release_it() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    let buffer = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![buffer, 0, 0]);
    s.c.send(child, "commit", args![]);
    s.present();
    s.c.send(child, "attach", args![buffer, 0, 0]);
    s.c.send(child, "damage_buffer", args![0, 0, 10, 10]);
    s.c.send(child, "commit", args![]);
    s.present();
    s.tick();
    s.c.roundtrip();
    assert_eq!(s.c.count(buffer, "release"), 0);
}

#[test]
fn buffer_shown_on_another_surface_is_not_released() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let shared = s.buffer((50, 50), GREEN);
    let mut children = vec![];
    for x in [100, 300] {
        let surface = s.g.surface(&mut s.c);
        let sub = s.c.send(s.g.subcompositor, "get_subsurface", args![surface, s.w.surface]);
        s.c.send(sub, "set_position", args![x, 100]);
        s.c.send(surface, "attach", args![shared, 0, 0]);
        s.c.send(surface, "commit", args![]);
        children.push(surface);
    }
    s.present();
    let other = s.buffer((50, 50), RED);
    s.c.send(children[0], "attach", args![other, 0, 0]);
    s.c.send(children[0], "commit", args![]);
    s.present();
    s.tick();
    s.tick();
    s.c.roundtrip();
    assert_eq!(rgb(&comp, (320, 120)), GREEN & 0xffffff);
    assert_eq!(s.c.count(shared, "release"), 0, "released while still shown on another surface");
    s.c.send(children[1], "attach", args![None::<Id>, 0, 0]);
    s.c.send(children[1], "commit", args![]);
    s.present();
    s.wait_release(shared);
}

#[test]
fn release_callback_fires_when_the_buffer_is_replaced() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    let first = s.buffer((50, 50), YELLOW);
    s.c.send(child, "attach", args![first, 0, 0]);
    let since = s.c.mark();
    let release = s.c.send(child, "get_release", args![]);
    s.c.send(child, "commit", args![]);
    s.present();
    s.tick();
    s.c.roundtrip();
    assert_eq!(fired(&s.c, since, release, "done"), 0);
    let second = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![second, 0, 0]);
    s.c.send(child, "commit", args![]);
    s.present();
    for _ in 0..20 {
        s.c.roundtrip();
        if fired(&s.c, since, release, "done") > 0 {
            break;
        }
        s.tick();
    }
    assert_eq!(fired(&s.c, since, release, "done"), 1);
}

#[test]
fn release_callback_without_buffer_is_no_buffer() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let surface = s.g.surface(&mut s.c);
    s.c.send(surface, "get_release", args![]);
    s.c.send(surface, "commit", args![]);
    s.c.expect_error(surface, "wl_surface", "error.no_buffer");
    comp.alive_and_serving();
}

#[test]
fn invalid_buffer_scale_is_an_error() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    s.c.send(s.w.surface, "set_buffer_scale", args![0]);
    s.c.expect_error(s.w.surface, "wl_surface", "error.invalid_scale");
    comp.alive_and_serving();
}

#[test]
fn invalid_buffer_transform_is_an_error() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    s.c.send(s.w.surface, "set_buffer_transform", args![8]);
    s.c.expect_error(s.w.surface, "wl_surface", "error.invalid_transform");
    comp.alive_and_serving();
}

#[test]
fn buffer_not_divisible_by_scale_is_invalid_size() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (0, 0), (10, 10), RED);
    let odd = s.buffer((11, 10), RED);
    s.c.send(child, "attach", args![odd, 0, 0]);
    s.c.send(child, "set_buffer_scale", args![2]);
    s.c.send(child, "commit", args![]);
    s.c.expect_error(child, "wl_surface", "error.invalid_size");
    comp.alive_and_serving();
}

#[test]
fn attach_offset_on_version_5_is_invalid_offset() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let surface = s.g.surface(&mut s.c);
    let buffer = s.buffer((10, 10), RED);
    s.c.send(surface, "attach", args![buffer, 1, 0]);
    s.c.expect_error(surface, "wl_surface", "error.invalid_offset");
    comp.alive_and_serving();
}

#[test]
fn attaching_a_non_buffer_is_invalid_object() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let region = s.c.send(s.g.compositor, "create_region", args![]);
    s.c.send(s.w.surface, "attach", args![region, 0, 0]);
    s.c.expect_display_error("error.invalid_object");
    comp.alive_and_serving();
}

#[test]
fn buffer_scale_divides_the_surface_size() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), (200, 200), RED);
    s.c.send(child, "set_buffer_scale", args![2]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (190, 190)), RED & 0xffffff);
    assert_eq!(rgb(&comp, (210, 210)), BG);
}

#[test]
fn buffer_transform_rotates_the_surface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), (100, 40), RED);
    s.c.send(child, "set_buffer_transform", args![1]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (120, 190)), RED & 0xffffff);
    assert_eq!(rgb(&comp, (190, 120)), BG);
}

#[test]
fn surface_state_is_double_buffered() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (200, 200), RED);
    s.present();
    s.c.send(sub, "set_desync", args![]);
    present(&mut s.c, child);
    assert_eq!(rgb(&comp, (250, 250)), RED & 0xffffff);
    s.c.send(child, "set_buffer_scale", args![2]);
    s.tick();
    assert_eq!(rgb(&comp, (250, 250)), RED & 0xffffff);
    present(&mut s.c, child);
    assert_eq!(rgb(&comp, (250, 250)), BG);
    assert_eq!(rgb(&comp, (150, 150)), RED & 0xffffff);
}

#[test]
fn null_attach_hides_a_subsurface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff);
    s.c.send(child, "attach", args![None::<Id>, 0, 0]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), BG);
}

#[test]
fn damage_far_outside_the_surface_is_harmless() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    s.c.send(s.w.surface, "damage", args![i32::MIN, i32::MIN, i32::MAX, i32::MAX]);
    s.c.send(s.w.surface, "damage_buffer", args![i32::MAX, i32::MAX, i32::MAX, i32::MAX]);
    s.c.send(s.w.surface, "damage_buffer", args![0, 0, -5, -5]);
    s.present();
    s.c.ok();
    comp.alive_and_serving();
}

fn cursor_scene(comp: &Compositor, version: u32) -> (Client, Id, Id) {
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _w = Window::new(&mut c, &g, 0xff000000 | BG);
    let seat = Seat::new(&mut c);
    comp.input(motion(1, 200.0, 150.0));
    c.roundtrip();
    let serial = seat.enter_serial(&c).expect("pointer entered");
    let compositor = c.bind("wl_compositor", version);
    let cursor = c.send(compositor, "create_surface", args![]);
    let buffer = g.shm.buffer(&mut c, (10, 10), GREEN);
    c.send(cursor, "attach", args![buffer, 0, 0]);
    c.send(seat.pointer, "set_cursor", args![serial, cursor, 0, 0]);
    present(&mut c, cursor);
    assert_eq!(rgb(comp, (205, 155)), GREEN & 0xffffff);
    assert_eq!(rgb(comp, (212, 155)), BG);
    (c, cursor, buffer)
}

#[test]
fn offset_moves_the_cursor_hotspot() {
    let comp = Compositor::new();
    let (mut c, cursor, _) = cursor_scene(&comp, 7);
    c.send(cursor, "offset", args![5, 5]);
    present(&mut c, cursor);
    assert_eq!(rgb(&comp, (212, 157)), GREEN & 0xffffff);
    assert_eq!(rgb(&comp, (202, 152)), BG);
}

#[test]
fn offset_requests_in_one_commit_replace_each_other() {
    let comp = Compositor::new();
    let (mut c, cursor, _) = cursor_scene(&comp, 7);
    c.send(cursor, "offset", args![5, 5]);
    c.send(cursor, "offset", args![5, 5]);
    present(&mut c, cursor);
    assert_eq!(rgb(&comp, (207, 157)), GREEN & 0xffffff, "the cursor moved by the sum of both offsets");
    assert_eq!(rgb(&comp, (217, 157)), BG);
}

#[test]
fn attach_offsets_in_one_commit_replace_each_other() {
    let comp = Compositor::new();
    let (mut c, cursor, buffer) = cursor_scene(&comp, 4);
    c.send(cursor, "attach", args![buffer, 5, 5]);
    c.send(cursor, "attach", args![buffer, 5, 5]);
    present(&mut c, cursor);
    assert_eq!(rgb(&comp, (207, 157)), GREEN & 0xffffff, "the cursor moved by the sum of both attach offsets");
    assert_eq!(rgb(&comp, (217, 157)), BG);
}

#[test]
fn destroying_a_shown_buffer_keeps_the_compositor_serving() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    let buffer = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![buffer, 0, 0]);
    s.c.send(child, "commit", args![]);
    s.present();
    s.c.send(buffer, "destroy", args![]);
    s.c.send(child, "damage", args![0, 0, 50, 50]);
    s.c.send(child, "commit", args![]);
    s.present();
    s.tick();
    s.c.ok();
    comp.alive_and_serving();
}

// wl_subsurface

#[test]
fn subsurface_starts_at_the_parent_origin() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let surface = s.g.surface(&mut s.c);
    s.c.send(s.g.subcompositor, "get_subsurface", args![surface, s.w.surface]);
    let buffer = s.buffer((50, 50), RED);
    s.c.send(surface, "attach", args![buffer, 0, 0]);
    s.c.send(surface, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (10, 10)), RED & 0xffffff);
    assert_eq!(rgb(&comp, (60, 60)), BG);
}

#[test]
fn subsurface_position_is_applied_on_parent_commit() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.c.send(sub, "set_desync", args![]);
    s.present();
    s.c.send(sub, "set_position", args![200, 100]);
    present(&mut s.c, child);
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff);
    assert_eq!(rgb(&comp, (220, 120)), BG);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), BG);
    assert_eq!(rgb(&comp, (220, 120)), RED & 0xffffff);
}

#[test]
fn synchronized_subsurface_commit_waits_for_the_parent() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.tick();
    assert_eq!(rgb(&comp, (120, 120)), BG);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff);
    let green = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![green, 0, 0]);
    let since = s.c.mark();
    let frame = s.c.send(child, "frame", args![]);
    s.c.send(child, "commit", args![]);
    s.tick();
    s.tick();
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff);
    assert_eq!(fired(&s.c, since, frame, "done"), 0);
    s.present();
    s.c.roundtrip();
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
    assert_eq!(fired(&s.c, since, frame, "done"), 1);
}

#[test]
fn desynchronized_subsurface_commit_applies_immediately() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    s.c.send(sub, "set_desync", args![]);
    let green = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![green, 0, 0]);
    present(&mut s.c, child);
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
}

#[test]
fn set_desync_applies_the_cached_state() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    let green = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![green, 0, 0]);
    s.c.send(child, "commit", args![]);
    s.tick();
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff);
    s.c.send(sub, "set_desync", args![]);
    s.tick();
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
}

#[test]
fn child_of_a_synchronized_subsurface_is_effectively_synchronized() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (middle, _) = s.sub(s.w.surface, (100, 100), (100, 100), RED);
    let (inner, inner_sub) = s.sub(middle, (10, 10), (20, 20), YELLOW);
    s.c.send(middle, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (115, 115)), YELLOW & 0xffffff);
    s.c.send(inner_sub, "set_desync", args![]);
    let green = s.buffer((20, 20), GREEN);
    s.c.send(inner, "attach", args![green, 0, 0]);
    s.c.send(inner, "commit", args![]);
    s.c.send(middle, "commit", args![]);
    s.tick();
    assert_eq!(rgb(&comp, (115, 115)), YELLOW & 0xffffff);
    s.present();
    assert_eq!(rgb(&comp, (115, 115)), GREEN & 0xffffff);
}

#[test]
fn subsurface_stacking_is_applied_on_parent_commit() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (lower, lower_sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    let (upper, _) = s.sub(s.w.surface, (100, 100), (50, 50), GREEN);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
    s.c.send(lower_sub, "place_above", args![upper]);
    s.tick();
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff);
    s.c.send(lower_sub, "place_below", args![s.w.surface]);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
    let _ = lower;
}

#[test]
fn subsurface_below_the_parent_is_covered_by_it() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (_, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.c.send(sub, "place_below", args![s.w.surface]);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), BG);
}

#[test]
fn destroying_a_subsurface_unmaps_it_immediately() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (_, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff);
    s.c.send(sub, "destroy", args![]);
    s.tick();
    assert_eq!(rgb(&comp, (120, 120)), BG);
}

#[test]
fn recreated_subsurface_forgets_its_position() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    s.c.send(sub, "destroy", args![]);
    s.c.send(s.g.subcompositor, "get_subsurface", args![child, s.w.surface]);
    s.c.send(child, "commit", args![]);
    s.present();
    s.c.ok();
    assert_eq!(rgb(&comp, (20, 20)), RED & 0xffffff);
    assert_eq!(rgb(&comp, (120, 120)), BG);
}

#[test]
fn subsurface_of_itself_is_bad_parent() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let surface = s.g.surface(&mut s.c);
    s.c.send(s.g.subcompositor, "get_subsurface", args![surface, surface]);
    s.c.expect_error(s.g.subcompositor, "wl_subcompositor", "error.bad_parent");
    comp.alive_and_serving();
}

#[test]
fn subsurfaces_cannot_be_nested_without_limit() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let surfaces: Vec<_> = (0..60).map(|_| s.g.surface(&mut s.c)).collect();
    for half in surfaces.chunks(30) {
        for pair in half.windows(2) {
            s.c.send(s.g.subcompositor, "get_subsurface", args![pair[1], pair[0]]);
        }
    }
    s.c.ok();
    s.c.send(s.g.subcompositor, "get_subsurface", args![surfaces[30], surfaces[29]]);
    s.c.expect_error(s.g.subcompositor, "wl_subcompositor", "error.bad_parent");
    comp.alive_and_serving();
}

#[test]
fn subsurfaces_far_outside_the_coordinate_range_are_harmless() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let mut parent = s.w.surface;
    for _ in 0..30 {
        parent = s.sub(parent, (i32::MAX, i32::MAX), (10, 10), RED).0;
    }
    s.present();
    s.c.ok();
    comp.alive_and_serving();
}

#[test]
fn subsurface_of_a_descendant_is_bad_parent() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (0, 0), (10, 10), RED);
    let (grandchild, _) = s.sub(child, (0, 0), (10, 10), RED);
    s.c.send(s.g.subcompositor, "get_subsurface", args![child, grandchild]);
    s.c.expect_error(s.g.subcompositor, "wl_subcompositor", "error.bad_parent");
    comp.alive_and_serving();
}

#[test]
fn surface_with_a_role_cannot_become_a_subsurface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let parent = s.g.surface(&mut s.c);
    s.c.send(s.g.subcompositor, "get_subsurface", args![s.w.surface, parent]);
    s.c.expect_error(s.g.subcompositor, "wl_subcompositor", "error.bad_surface");
    comp.alive_and_serving();
}

#[test]
fn subsurface_twice_is_bad_surface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (0, 0), (10, 10), RED);
    s.c.send(s.g.subcompositor, "get_subsurface", args![child, s.w.surface]);
    s.c.expect_error(s.g.subcompositor, "wl_subcompositor", "error.bad_surface");
    comp.alive_and_serving();
}

#[test]
fn subsurface_with_unknown_parent_is_invalid_object() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let surface = s.g.surface(&mut s.c);
    s.c.send(s.g.subcompositor, "get_subsurface", args![surface, Id(9999)]);
    s.c.expect_display_error("error.invalid_object");
    comp.alive_and_serving();
}

#[test]
fn place_above_a_non_sibling_is_bad_surface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (_, sub) = s.sub(s.w.surface, (0, 0), (10, 10), RED);
    let stranger = s.g.surface(&mut s.c);
    s.c.send(sub, "place_above", args![stranger]);
    s.c.expect_error(sub, "wl_subsurface", "error.bad_surface");
    comp.alive_and_serving();
}

#[test]
fn place_below_itself_is_bad_surface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (0, 0), (10, 10), RED);
    s.c.send(sub, "place_below", args![child]);
    s.c.expect_error(sub, "wl_subsurface", "error.bad_surface");
    comp.alive_and_serving();
}

#[test]
fn destroying_a_surface_before_its_subsurface_is_defunct_role_object() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (0, 0), (10, 10), RED);
    s.present();
    s.c.send(child, "destroy", args![]);
    s.c.expect_error(child, "wl_surface", "error.defunct_role_object");
    comp.alive_and_serving();
}

#[test]
fn destroyed_subsurface_keeps_its_role() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (0, 0), (10, 10), RED);
    s.present();
    s.c.send(sub, "destroy", args![]);
    let xdg_surface = s.c.send(s.g.wm_base, "get_xdg_surface", args![child]);
    s.c.send(xdg_surface, "get_toplevel", args![]);
    let _ = s.c.try_roundtrip();
    let role = s.c.value("xdg_wm_base", "error.role");
    match error_code(&s.c) {
        Some((obj, code)) if (obj == s.g.wm_base || obj == xdg_surface) && code == role => {}
        other => panic!("a former subsurface took the toplevel role: {other:?}"),
    }
    comp.alive_and_serving();
}

#[test]
fn place_relative_to_a_sibling_after_the_parent_is_destroyed_is_not_an_error() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let parent = s.g.surface(&mut s.c);
    let (_, first) = s.sub(parent, (0, 0), (10, 10), RED);
    let (second, _) = s.sub(parent, (0, 0), (10, 10), GREEN);
    s.c.send(parent, "commit", args![]);
    s.c.ok();
    s.c.send(parent, "destroy", args![]);
    s.c.send(first, "place_above", args![second]);
    s.c.send(first, "place_below", args![second]);
    assert!(s.c.try_roundtrip(), "placing an orphaned subsurface failed: {:?}", s.c.error);
    comp.alive_and_serving();
}

#[test]
fn place_above_a_sibling_added_in_the_same_parent_commit() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (_, old) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.present();
    let (new, _) = s.sub(s.w.surface, (100, 100), (50, 50), GREEN);
    s.c.send(old, "place_above", args![new]);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff, "place_above a not yet committed sibling was ignored");
}

#[test]
fn reused_surface_id_does_not_inherit_a_destroyed_subsurface_position() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    s.c.reuse_ids = true;
    let (child, sub) = s.sub(s.w.surface, (0, 0), (20, 20), RED);
    s.present();
    s.c.send(sub, "set_position", args![300, 300]);
    s.c.send(sub, "destroy", args![]);
    s.c.send(child, "destroy", args![]);
    s.c.roundtrip();
    s.c.roundtrip();
    let reused = (0..8).map(|_| s.g.surface(&mut s.c)).find(|&id| id == child);
    let reused = reused.expect("the client did not reuse the surface id");
    s.c.send(s.g.subcompositor, "get_subsurface", args![reused, s.w.surface]);
    let green = s.buffer((20, 20), GREEN);
    s.c.send(reused, "attach", args![green, 0, 0]);
    s.c.send(reused, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (10, 10)), GREEN & 0xffffff, "the new subsurface inherited the old pending position");
    assert_eq!(rgb(&comp, (310, 310)), BG);
}

#[test]
fn synchronized_commit_does_not_overtake_a_queued_one() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.c.send(sub, "set_desync", args![]);
    s.present();
    let timing = s.c.bind_latest("wp_commit_timing_manager_v1");
    let timer = s.c.send(timing, "get_timer", args![child]);
    let target = now_ns() + 300_000_000;
    let green = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![green, 0, 0]);
    timestamp(&mut s.c, timer, target);
    s.c.send(child, "commit", args![]);
    s.c.send(sub, "set_sync", args![]);
    let blue = s.buffer((50, 50), BLUE);
    s.c.send(child, "attach", args![blue, 0, 0]);
    s.c.send(child, "commit", args![]);
    s.present();
    while now_ns() < target + 100_000_000 {
        std::thread::sleep(Duration::from_millis(20));
    }
    s.tick();
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), BLUE & 0xffffff, "an older queued commit overwrote a newer one");
}

#[test]
fn parent_commit_waits_for_a_synchronized_child_with_queued_commits() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.c.send(sub, "set_desync", args![]);
    s.present();
    let timing = s.c.bind_latest("wp_commit_timing_manager_v1");
    let timer = s.c.send(timing, "get_timer", args![child]);
    let target = now_ns() + 400_000_000;
    let green = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![green, 0, 0]);
    timestamp(&mut s.c, timer, target);
    s.c.send(child, "commit", args![]);
    s.c.send(sub, "set_sync", args![]);
    let blue = s.buffer((50, 50), BLUE);
    s.c.send(child, "attach", args![blue, 0, 0]);
    s.c.send(child, "commit", args![]);
    let yellow = s.buffer(s.w.size, YELLOW);
    s.c.send(s.w.surface, "attach", args![yellow, 0, 0]);
    s.c.send(s.w.surface, "damage_buffer", args![0, 0, s.w.size.0, s.w.size.1]);
    s.c.send(s.w.surface, "commit", args![]);
    s.tick();
    s.tick();
    assert!(now_ns() < target, "the test machine was too slow to observe the wait");
    assert_eq!(rgb(&comp, (10, 10)), BG, "the parent latched before its synchronized child could");
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff);
    while now_ns() < target + 100_000_000 {
        std::thread::sleep(Duration::from_millis(20));
    }
    s.tick();
    s.present();
    assert_eq!(rgb(&comp, (10, 10)), YELLOW & 0xffffff);
    assert_eq!(rgb(&comp, (120, 120)), BLUE & 0xffffff);
}

// wl_region

#[test]
fn input_region_limits_pointer_focus() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let seat = Seat::new(&mut s.c);
    let region = s.c.send(s.g.compositor, "create_region", args![]);
    s.c.send(region, "add", args![0, 0, 100, 100]);
    s.c.send(region, "subtract", args![0, 0, 50, 50]);
    s.c.send(s.w.surface, "set_input_region", args![region]);
    s.c.send(region, "destroy", args![]);
    s.present();
    comp.input(motion(1, 75.0, 75.0));
    s.c.roundtrip();
    assert_eq!(seat.pointer_focus(&s.c), Some(s.w.surface));
    comp.input(motion(1, 25.0, 25.0));
    s.c.roundtrip();
    assert_eq!(seat.pointer_focus(&s.c), None);
    comp.input(motion(1, 75.0, 75.0));
    s.c.roundtrip();
    assert_eq!(seat.pointer_focus(&s.c), Some(s.w.surface));
    comp.input(motion(1, 300.0, 200.0));
    s.c.roundtrip();
    assert_eq!(seat.pointer_focus(&s.c), None);
}

#[test]
fn input_region_with_a_non_region_object_is_invalid_object() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let buffer = s.buffer((10, 10), RED);
    s.c.send(s.w.surface, "set_input_region", args![buffer]);
    s.c.expect_display_error("error.invalid_object");
    comp.alive_and_serving();
}

fn resident() -> usize {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
    statm.split_whitespace().nth(1).unwrap().parse::<usize>().unwrap() * 4096
}

#[test]
fn redundant_region_operations_do_not_grow_memory() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let compositor = c.bind_latest("wl_compositor");
    let region = c.send(compositor, "create_region", args![]);
    c.roundtrip();
    let mut message = region.0.to_ne_bytes().to_vec();
    message.extend(((24u32 << 16) | 1).to_ne_bytes());
    for v in [0i32, 0, 10, 10] {
        message.extend(v.to_ne_bytes());
    }
    let chunk = message.repeat(8192);
    let before = resident();
    for _ in 0..512 {
        c.raw(&chunk, &[]);
    }
    c.ok();
    let grown = resident().saturating_sub(before);
    assert!(grown < 32 << 20, "four million identical wl_region.add requests grew memory by {} MiB", grown >> 20);
}

// wl_shm

#[test]
fn shm_advertises_the_required_formats() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let shm = c.bind("wl_shm", 1);
    c.roundtrip();
    let formats: Vec<u32> = c.find(shm, "format").iter().map(|e| e.uint(0)).collect();
    assert!(formats.contains(&ARGB8888) && formats.contains(&XRGB8888), "{formats:?}");
}

#[test]
fn shm_release_destroys_the_object() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let shm = c.bind("wl_shm", 2);
    c.send(shm, "release", args![]);
    c.ok();
}

#[test]
fn shm_argb_buffer_is_blended() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let surface = s.g.surface(&mut s.c);
    let sub = s.c.send(s.g.subcompositor, "get_subsurface", args![surface, s.w.surface]);
    s.c.send(sub, "set_position", args![100, 100]);
    let shm = s.g.shm.shm;
    let buffer = fill(&mut s.c, shm, (50, 50), ARGB8888, |x, _| if x < 25 { 0 } else { 0xff00ff00 });
    s.c.send(surface, "attach", args![buffer, 0, 0]);
    s.c.send(surface, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (110, 120)), BG);
    assert_eq!(rgb(&comp, (140, 120)), 0x00ff00);
}

fn shm_pool_error(size: i32, buffer: (i32, i32, i32, i32, u32), code: &str) {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let shm = c.bind("wl_shm", 3);
    let pool = c.send(shm, "create_pool", args![memfd(size as usize, |_| 0), size]);
    let (offset, w, h, stride, format) = buffer;
    c.send(pool, "create_buffer", args![offset, w, h, stride, format]);
    c.expect_error(pool, "wl_shm_pool", code);
    comp.alive_and_serving();
}

#[test]
fn shm_buffer_with_unknown_format_is_invalid_format() {
    shm_pool_error(4096, (0, 10, 10, 40, 0x5a5a5a5a), "error.invalid_format");
}

#[test]
fn shm_buffer_with_short_stride_is_invalid_stride() {
    shm_pool_error(4096, (0, 10, 10, 36, XRGB8888), "error.invalid_stride");
}

#[test]
fn shm_buffer_outside_the_pool_is_invalid_stride() {
    shm_pool_error(400, (4, 10, 10, 40, XRGB8888), "error.invalid_stride");
}

#[test]
fn shm_buffer_with_negative_offset_is_invalid_stride() {
    shm_pool_error(4096, (-4, 10, 10, 40, XRGB8888), "error.invalid_stride");
}

#[test]
fn shm_buffer_with_zero_size_is_invalid_stride() {
    shm_pool_error(4096, (0, 0, 10, 40, XRGB8888), "error.invalid_stride");
}

#[test]
fn shm_pool_with_zero_size_is_invalid_stride() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let shm = c.bind("wl_shm", 1);
    c.send(shm, "create_pool", args![memfd(4096, |_| 0), 0]);
    c.expect_error(shm, "wl_shm", "error.invalid_stride");
    comp.alive_and_serving();
}

#[test]
fn shm_pool_with_an_unmappable_fd_is_invalid_fd() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let shm = c.bind("wl_shm", 1);
    let fd = rustix::event::eventfd(0, rustix::event::EventfdFlags::CLOEXEC).unwrap();
    c.send(shm, "create_pool", args![fd, 4096]);
    c.expect_error(shm, "wl_shm", "error.invalid_fd");
    comp.alive_and_serving();
}

#[test]
fn shm_pool_cannot_shrink() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let shm = c.bind("wl_shm", 3);
    let pool = c.send(shm, "create_pool", args![memfd(4096, |_| 0), 4096]);
    c.send(pool, "resize", args![1024]);
    let _ = c.try_roundtrip();
    assert_eq!(c.error.as_ref().map(|e| e.object), Some(pool), "shrinking a pool was accepted");
    comp.alive_and_serving();
}

#[test]
fn shm_pool_resize_makes_new_memory_usable() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let fd = memfd(800, |i| if i < 100 { RED } else { GREEN });
    let shm = s.g.shm.shm;
    let pool = s.c.send(shm, "create_pool", args![fd, 400]);
    s.c.send(pool, "resize", args![800]);
    let buffer = s.c.send(pool, "create_buffer", args![400, 10, 10, 40, XRGB8888]);
    s.c.send(pool, "destroy", args![]);
    let surface = s.g.surface(&mut s.c);
    let sub = s.c.send(s.g.subcompositor, "get_subsurface", args![surface, s.w.surface]);
    s.c.send(sub, "set_position", args![100, 100]);
    s.c.send(surface, "attach", args![buffer, 0, 0]);
    s.c.send(surface, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (105, 105)), GREEN & 0xffffff);
}

#[test]
fn shm_buffer_beyond_the_pool_before_resize_is_invalid_stride() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let shm = c.bind("wl_shm", 3);
    let pool = c.send(shm, "create_pool", args![memfd(800, |_| 0), 400]);
    c.send(pool, "create_buffer", args![400, 10, 10, 40, XRGB8888]);
    c.expect_error(pool, "wl_shm_pool", "error.invalid_stride");
    comp.alive_and_serving();
}

#[test]
fn shm_buffer_wider_than_16384_is_accepted() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (w, h) = (16385, 1);
    let shm = s.g.shm.shm;
    let buffer = fill(&mut s.c, shm, (w, h), XRGB8888, |_, _| RED);
    let surface = s.g.surface(&mut s.c);
    s.c.send(surface, "attach", args![buffer, 0, 0]);
    s.c.send(surface, "commit", args![]);
    assert!(s.c.try_roundtrip(), "a {w}x{h} shm buffer was rejected: {:?}", s.c.error);
    comp.alive_and_serving();
}

#[test]
fn a_pool_that_cannot_be_read_is_refused() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let shm = c.bind("wl_shm", 3);
    let dumb = drm::dumb((64, 64), 0).expect("cannot allocate a dumb buffer");
    c.send(shm, "create_pool", args![dumb.fd, dumb.size as i32]);
    c.expect_error(shm, "wl_shm", "error.invalid_fd");
    comp.alive_and_serving();
}

// zwp_linux_dmabuf_v1

#[test]
fn dmabuf_v3_advertises_modifiers() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let dmabuf = c.bind("zwp_linux_dmabuf_v1", 3);
    c.roundtrip();
    let formats: Vec<u32> = c.find(dmabuf, "modifier").iter().map(|e| e.uint(0)).collect();
    assert!(formats.contains(&DRM_XRGB8888) || formats.contains(&DRM_ARGB8888), "{formats:?}");
    assert_eq!(c.count(dmabuf, "format"), 0);
}

#[test]
fn dmabuf_v2_advertises_formats() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let dmabuf = c.bind("zwp_linux_dmabuf_v1", 2);
    c.roundtrip();
    let formats: Vec<u32> = c.find(dmabuf, "format").iter().map(|e| e.uint(0)).collect();
    assert!(!formats.is_empty());
    let mut unique = formats.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), formats.len(), "duplicate format events");
}

fn feedback_events(c: &mut Client, feedback: Id) -> Vec<&'static str> {
    c.wait(|e| e.is(feedback, "done"));
    c.events.iter().filter(|e| e.obj == feedback).map(|e| e.name).collect()
}

fn check_feedback(c: &mut Client, feedback: Id, main_device: bool) {
    let names = feedback_events(c, feedback);
    assert_eq!(names.first(), Some(&"format_table"), "{names:?}");
    assert_eq!(names.last(), Some(&"done"), "{names:?}");
    assert_eq!(names.contains(&"main_device"), main_device, "{names:?}");
    assert!(names.contains(&"tranche_done"), "{names:?}");
    let table = c.last(feedback, "format_table").unwrap();
    let size = table.uint(1) as usize;
    assert!(size > 0 && size.is_multiple_of(16));
    let entries = unsafe {
        let ptr = mmap(std::ptr::null_mut(), size, ProtFlags::READ, MapFlags::PRIVATE, table.fd(0), 0).unwrap();
        let words = std::slice::from_raw_parts(ptr.cast::<u32>(), size / 4).to_vec();
        munmap(ptr, size).unwrap();
        words
    };
    let formats: Vec<u32> = entries.chunks(4).map(|e| e[0]).collect();
    assert!(formats.contains(&DRM_XRGB8888) || formats.contains(&DRM_ARGB8888));
    let indices = c.last(feedback, "tranche_formats").unwrap().array(0).to_vec();
    assert!(!indices.is_empty());
    for index in indices.chunks(2).map(|i| u16::from_ne_bytes([i[0], i[1]])) {
        assert!((index as usize) < formats.len());
    }
    let target = c.last(feedback, "tranche_target_device").unwrap().array(0).len();
    assert_eq!(target, 8);
}

#[test]
fn dmabuf_default_feedback_describes_the_format_table() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let dmabuf = c.bind("zwp_linux_dmabuf_v1", 4);
    let feedback = c.send(dmabuf, "get_default_feedback", args![]);
    check_feedback(&mut c, feedback, true);
}

#[test]
fn dmabuf_v6_feedback_omits_the_main_device() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let dmabuf = c.bind("zwp_linux_dmabuf_v1", 6);
    let feedback = c.send(dmabuf, "get_default_feedback", args![]);
    check_feedback(&mut c, feedback, false);
    let flags = c.last(feedback, "tranche_flags").unwrap().uint(0);
    assert_eq!(flags & 2, 2, "the sampling tranche lacks the sampling flag");
}

#[test]
fn dmabuf_surface_feedback_is_sent() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let dmabuf = s.c.bind("zwp_linux_dmabuf_v1", 5);
    let feedback = s.c.send(dmabuf, "get_surface_feedback", args![s.w.surface]);
    check_feedback(&mut s.c, feedback, true);
}

fn params(c: &mut Client, version: u32) -> Id {
    let dmabuf = c.bind("zwp_linux_dmabuf_v1", version);
    c.send(dmabuf, "create_params", args![])
}

fn add_plane(c: &mut Client, params: Id, index: u32, offset: u32, size: usize) {
    c.send(params, "add", args![memfd(size, |_| 0), index, offset, 40u32, 0u32, 0u32]);
}

#[test]
fn dmabuf_plane_index_out_of_range_is_plane_idx() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 4, 0, 4096);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.plane_idx");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_plane_set_twice_is_plane_set() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 0, 0, 4096);
    add_plane(&mut c, params, 0, 0, 4096);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.plane_set");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_without_planes_is_incomplete() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    c.send(params, "create", args![10, 10, DRM_XRGB8888, 0u32]);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.incomplete");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_with_a_plane_gap_is_incomplete() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 1, 0, 4096);
    c.send(params, "create", args![10, 10, DRM_XRGB8888, 0u32]);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.incomplete");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_params_used_twice_is_already_used() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 0, 0, 4096);
    c.send(params, "create", args![10, 10, DRM_XRGB8888, 0u32]);
    c.send(params, "create", args![10, 10, DRM_XRGB8888, 0u32]);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.already_used");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_add_after_create_is_already_used() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 0, 0, 4096);
    c.send(params, "create", args![10, 10, DRM_XRGB8888, 0u32]);
    add_plane(&mut c, params, 1, 0, 4096);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.already_used");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_with_zero_width_is_invalid_dimensions() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 0, 0, 4096);
    c.send(params, "create", args![0, 10, DRM_XRGB8888, 0u32]);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.invalid_dimensions");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_planes_with_different_modifiers_are_invalid_format() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 5);
    c.send(params, "add", args![memfd(4096, |_| 0), 0u32, 0u32, 40u32, 0u32, 0u32]);
    c.send(params, "add", args![memfd(4096, |_| 0), 1u32, 0u32, 40u32, 0u32, 1u32]);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.invalid_format");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_sampling_device_of_wrong_size_is_invalid_dev_t_size() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 6);
    c.send(params, "set_sampling_device", args![vec![0u8; 4]]);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.invalid_dev_t_size");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_import_failure_is_reported_with_failed() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 0, 0, 4096);
    c.send(params, "create", args![10, 10, DRM_XRGB8888, 0u32]);
    c.wait(|e| e.is(params, "failed") || e.is(params, "created"));
    c.ok();
    comp.alive_and_serving();
}

#[test]
fn dmabuf_buffer_is_shown() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let buffer = dmabuf_buffer(&mut s.c, (64, 64), GREEN, 0);
    let surface = s.g.surface(&mut s.c);
    let sub = s.c.send(s.g.subcompositor, "get_subsurface", args![surface, s.w.surface]);
    s.c.send(sub, "set_position", args![100, 100]);
    s.c.send(surface, "attach", args![buffer, 0, 0]);
    s.c.send(surface, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (130, 130)), GREEN & 0xffffff);
}

#[test]
fn dmabuf_larger_than_16384_is_not_invalid_dimensions() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    c.send(params, "add", args![memfd(16385 * 4, |_| 0), 0u32, 0u32, 16385u32 * 4, 0u32, 0u32]);
    c.send(params, "create", args![16385, 1, DRM_XRGB8888, 0u32]);
    let _ = c.try_roundtrip();
    assert_eq!(c.error, None, "a 16385x1 dmabuf was rejected with a protocol error");
}

#[test]
fn dmabuf_y_invert_flag_is_accepted() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let buffer = dmabuf_buffer(&mut s.c, (64, 64), GREEN, 1);
    let surface = s.g.surface(&mut s.c);
    let sub = s.c.send(s.g.subcompositor, "get_subsurface", args![surface, s.w.surface]);
    s.c.send(sub, "set_position", args![100, 100]);
    s.c.send(surface, "attach", args![buffer, 0, 0]);
    s.c.send(surface, "commit", args![]);
    assert!(s.c.try_roundtrip(), "a y_invert dmabuf was rejected: {:?}", s.c.error);
    s.present();
    assert_eq!(rgb(&comp, (130, 130)), GREEN & 0xffffff);
}

#[test]
fn dmabuf_unadvertised_format_is_invalid_format() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 0, 0, 4096);
    c.send(params, "create", args![10, 10, 0x5a5a5a5au32, 0u32]);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.invalid_format");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_plane_outside_the_fd_is_out_of_bounds() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 0, 1 << 20, 4096);
    c.send(params, "create", args![10, 10, DRM_XRGB8888, 0u32]);
    c.expect_error(params, "zwp_linux_buffer_params_v1", "error.out_of_bounds");
    comp.alive_and_serving();
}

#[test]
fn dmabuf_plane_count_must_match_the_format() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let params = params(&mut c, 4);
    add_plane(&mut c, params, 0, 0, 4096);
    add_plane(&mut c, params, 1, 0, 4096);
    c.send(params, "create", args![10, 10, DRM_XRGB8888, 0u32]);
    let _ = c.try_roundtrip();
    let allowed = [
        c.value("zwp_linux_buffer_params_v1", "error.incomplete"),
        c.value("zwp_linux_buffer_params_v1", "error.invalid_format"),
    ];
    match error_code(&c) {
        Some((obj, code)) if obj == params && allowed.contains(&code) => {}
        other => panic!("two planes for XRGB8888 were not rejected: {other:?}"),
    }
    comp.alive_and_serving();
}

// wp_linux_drm_syncobj_v1

fn syncobj_scene(comp: &Compositor) -> (Scene, Id, Id) {
    let mut s = Scene::new(comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.c.send(sub, "set_desync", args![]);
    s.present();
    let manager = s.c.bind_latest("wp_linux_drm_syncobj_manager_v1");
    let sync = s.c.send(manager, "get_surface", args![child]);
    (s, child, sync)
}

fn import_timeline(c: &mut Client) -> (drm::Syncobj, Id) {
    let manager = c.bind_latest("wp_linux_drm_syncobj_manager_v1");
    let (syncobj, fd) = drm::Syncobj::new().expect("cannot create a DRM syncobj");
    let timeline = c.send(manager, "import_timeline", args![fd]);
    c.ok();
    (syncobj, timeline)
}

fn points(c: &mut Client, sync: Id, timeline: Id, acquire: Option<u32>, release: Option<u32>) {
    if let Some(p) = acquire {
        c.send(sync, "set_acquire_point", args![timeline, 0u32, p]);
    }
    if let Some(p) = release {
        c.send(sync, "set_release_point", args![timeline, 0u32, p]);
    }
}

#[test]
fn syncobj_surface_twice_is_surface_exists() {
    let comp = Compositor::new();
    let (mut s, child, _) = syncobj_scene(&comp);
    let manager = s.c.bind_latest("wp_linux_drm_syncobj_manager_v1");
    s.c.send(manager, "get_surface", args![child]);
    s.c.expect_error(manager, "wp_linux_drm_syncobj_manager_v1", "error.surface_exists");
    comp.alive_and_serving();
}

#[test]
fn syncobj_timeline_from_a_non_syncobj_fd_is_invalid_timeline() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let manager = c.bind_latest("wp_linux_drm_syncobj_manager_v1");
    c.send(manager, "import_timeline", args![memfd(4096, |_| 0)]);
    c.expect_error(manager, "wp_linux_drm_syncobj_manager_v1", "error.invalid_timeline");
    comp.alive_and_serving();
}

#[test]
fn syncobj_points_after_the_surface_is_gone_are_no_surface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    let manager = s.c.bind_latest("wp_linux_drm_syncobj_manager_v1");
    let sync = s.c.send(manager, "get_surface", args![child]);
    let (_syncobj, timeline) = import_timeline(&mut s.c);
    s.c.send(sub, "destroy", args![]);
    s.c.send(child, "destroy", args![]);
    points(&mut s.c, sync, timeline, Some(1), None);
    s.c.expect_error(sync, "wp_linux_drm_syncobj_surface_v1", "error.no_surface");
    comp.alive_and_serving();
}

#[test]
fn syncobj_with_shm_buffer_is_unsupported_buffer() {
    let comp = Compositor::new();
    let (mut s, child, sync) = syncobj_scene(&comp);
    let (_syncobj, timeline) = import_timeline(&mut s.c);
    let buffer = s.buffer((50, 50), GREEN);
    s.c.send(child, "attach", args![buffer, 0, 0]);
    points(&mut s.c, sync, timeline, Some(1), Some(2));
    s.c.send(child, "commit", args![]);
    s.c.expect_error(sync, "wp_linux_drm_syncobj_surface_v1", "error.unsupported_buffer");
    comp.alive_and_serving();
}

#[test]
fn syncobj_points_without_buffer_are_no_buffer() {
    let comp = Compositor::new();
    let (mut s, child, sync) = syncobj_scene(&comp);
    let (_syncobj, timeline) = import_timeline(&mut s.c);
    points(&mut s.c, sync, timeline, Some(1), Some(2));
    s.c.send(child, "commit", args![]);
    s.c.expect_error(sync, "wp_linux_drm_syncobj_surface_v1", "error.no_buffer");
    comp.alive_and_serving();
}

fn syncobj_dmabuf_error(acquire: Option<u32>, release: Option<u32>, code: &str) {
    let comp = Compositor::new();
    let (mut s, child, sync) = syncobj_scene(&comp);
    let (_syncobj, timeline) = import_timeline(&mut s.c);
    let buffer = dmabuf_buffer(&mut s.c, (50, 50), GREEN, 0);
    s.c.send(child, "attach", args![buffer, 0, 0]);
    points(&mut s.c, sync, timeline, acquire, release);
    s.c.send(child, "commit", args![]);
    s.c.expect_error(sync, "wp_linux_drm_syncobj_surface_v1", code);
    comp.alive_and_serving();
}

#[test]
fn syncobj_buffer_without_acquire_point_is_no_acquire_point() {
    syncobj_dmabuf_error(None, Some(2), "error.no_acquire_point");
}

#[test]
fn syncobj_buffer_without_release_point_is_no_release_point() {
    syncobj_dmabuf_error(Some(1), None, "error.no_release_point");
}

#[test]
fn syncobj_release_not_after_acquire_is_conflicting_points() {
    syncobj_dmabuf_error(Some(3), Some(3), "error.conflicting_points");
}

#[test]
fn syncobj_commit_waits_for_the_acquire_point() {
    let comp = Compositor::new();
    let (mut s, child, sync) = syncobj_scene(&comp);
    let (syncobj, timeline) = import_timeline(&mut s.c);
    let buffer = dmabuf_buffer(&mut s.c, (50, 50), GREEN, 0);
    s.c.send(child, "attach", args![buffer, 0, 0]);
    points(&mut s.c, sync, timeline, Some(1), Some(2));
    let since = s.c.mark();
    let frame = s.c.send(child, "frame", args![]);
    s.c.send(child, "commit", args![]);
    s.tick();
    s.tick();
    assert_eq!(rgb(&comp, (120, 120)), RED & 0xffffff);
    assert_eq!(fired(&s.c, since, frame, "done"), 0);
    syncobj.signal(1);
    s.c.wait(|e| e.is(frame, "done"));
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
}

#[test]
fn syncobj_point_on_a_non_timeline_object_is_invalid_object() {
    let comp = Compositor::new();
    let (mut s, _, sync) = syncobj_scene(&comp);
    let buffer = s.buffer((10, 10), RED);
    s.c.send(sync, "set_acquire_point", args![buffer, 0u32, 1u32]);
    s.c.expect_display_error("error.invalid_object");
    comp.alive_and_serving();
}

// wp_fifo_v1

#[test]
fn fifo_twice_is_already_exists() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_fifo_manager_v1");
    s.c.send(manager, "get_fifo", args![s.w.surface]);
    s.c.send(manager, "get_fifo", args![s.w.surface]);
    s.c.expect_error(manager, "wp_fifo_manager_v1", "error.already_exists");
    comp.alive_and_serving();
}

#[test]
fn fifo_after_the_surface_is_gone_is_surface_destroyed() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_fifo_manager_v1");
    let surface = s.g.surface(&mut s.c);
    let fifo = s.c.send(manager, "get_fifo", args![surface]);
    s.c.send(surface, "destroy", args![]);
    s.c.send(fifo, "set_barrier", args![]);
    s.c.expect_error(fifo, "wp_fifo_v1", "error.surface_destroyed");
    comp.alive_and_serving();
}

#[test]
fn fifo_wait_barrier_holds_the_commit_for_a_refresh() {
    let comp = manual();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = map_manual(&comp, &mut c, &g, 0xff000000 | BG);
    let manager = c.bind_latest("wp_fifo_manager_v1");
    let fifo = c.send(manager, "get_fifo", args![w.surface]);
    let yellow = g.shm.buffer(&mut c, w.size, YELLOW);
    let shown = comp.presented();
    c.send(w.surface, "attach", args![yellow, 0, 0]);
    c.send(w.surface, "commit", args![]);
    c.roundtrip();
    comp.wait_presented(shown);
    let green = g.shm.buffer(&mut c, w.size, GREEN);
    c.send(w.surface, "attach", args![green, 0, 0]);
    c.send(fifo, "set_barrier", args![]);
    c.send(w.surface, "commit", args![]);
    let blue = g.shm.buffer(&mut c, w.size, BLUE);
    c.send(w.surface, "attach", args![blue, 0, 0]);
    c.send(fifo, "wait_barrier", args![]);
    c.send(w.surface, "commit", args![]);
    c.roundtrip();
    next_frame(&comp, &mut c);
    assert_eq!(rgb(&comp, (10, 10)), GREEN & 0xffffff, "a waiting commit replaced the barrier commit too early");
    next_frame(&comp, &mut c);
    assert_eq!(rgb(&comp, (10, 10)), BLUE & 0xffffff);
}

#[test]
fn fifo_barrier_set_on_a_synchronized_subsurface_is_kept() {
    let comp = manual();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = map_manual(&comp, &mut c, &g, 0xff000000 | BG);
    let child = g.surface(&mut c);
    let sub = c.send(g.subcompositor, "get_subsurface", args![child, w.surface]);
    c.send(sub, "set_position", args![100, 100]);
    let red = g.shm.buffer(&mut c, (50, 50), RED);
    c.send(child, "attach", args![red, 0, 0]);
    c.send(child, "commit", args![]);
    let since = c.mark();
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    flip_until(&comp, &mut c, frame, since);
    let manager = c.bind_latest("wp_fifo_manager_v1");
    let fifo = c.send(manager, "get_fifo", args![child]);
    let yellow = g.shm.buffer(&mut c, w.size, YELLOW);
    let shown = comp.presented();
    c.send(w.surface, "attach", args![yellow, 0, 0]);
    c.send(w.surface, "commit", args![]);
    c.roundtrip();
    comp.wait_presented(shown);
    let green = g.shm.buffer(&mut c, (50, 50), GREEN);
    c.send(child, "attach", args![green, 0, 0]);
    c.send(fifo, "set_barrier", args![]);
    c.send(child, "commit", args![]);
    c.send(w.surface, "commit", args![]);
    c.send(sub, "set_desync", args![]);
    let blue = g.shm.buffer(&mut c, (50, 50), BLUE);
    c.send(child, "attach", args![blue, 0, 0]);
    c.send(fifo, "wait_barrier", args![]);
    c.send(child, "commit", args![]);
    c.roundtrip();
    next_frame(&comp, &mut c);
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff, "the barrier set through the parent commit was lost");
    next_frame(&comp, &mut c);
    assert_eq!(rgb(&comp, (120, 120)), BLUE & 0xffffff);
}

// wp_commit_timing_v1

#[test]
fn commit_timer_twice_is_commit_timer_exists() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_commit_timing_manager_v1");
    s.c.send(manager, "get_timer", args![s.w.surface]);
    s.c.send(manager, "get_timer", args![s.w.surface]);
    s.c.expect_error(manager, "wp_commit_timing_manager_v1", "error.commit_timer_exists");
    comp.alive_and_serving();
}

#[test]
fn commit_timestamp_twice_is_timestamp_exists() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_commit_timing_manager_v1");
    let timer = s.c.send(manager, "get_timer", args![s.w.surface]);
    timestamp(&mut s.c, timer, now_ns());
    timestamp(&mut s.c, timer, now_ns());
    s.c.expect_error(timer, "wp_commit_timer_v1", "error.timestamp_exists");
    comp.alive_and_serving();
}

#[test]
fn commit_timestamp_is_reset_by_commit() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_commit_timing_manager_v1");
    let timer = s.c.send(manager, "get_timer", args![s.w.surface]);
    timestamp(&mut s.c, timer, now_ns());
    s.present();
    timestamp(&mut s.c, timer, now_ns());
    s.present();
    s.c.ok();
}

#[test]
fn commit_timestamp_with_invalid_nanoseconds_is_invalid_timestamp() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_commit_timing_manager_v1");
    let timer = s.c.send(manager, "get_timer", args![s.w.surface]);
    s.c.send(timer, "set_timestamp", args![0u32, 1u32, 1_000_000_000u32]);
    s.c.expect_error(timer, "wp_commit_timer_v1", "error.invalid_timestamp");
    comp.alive_and_serving();
}

#[test]
fn commit_timestamp_after_the_surface_is_gone_is_surface_destroyed() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_commit_timing_manager_v1");
    let surface = s.g.surface(&mut s.c);
    let timer = s.c.send(manager, "get_timer", args![surface]);
    s.c.send(surface, "destroy", args![]);
    timestamp(&mut s.c, timer, now_ns());
    s.c.expect_error(timer, "wp_commit_timer_v1", "error.surface_destroyed");
    comp.alive_and_serving();
}

#[test]
fn commit_timestamp_delays_presentation() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let presentation = s.c.bind_latest("wp_presentation");
    let manager = s.c.bind_latest("wp_commit_timing_manager_v1");
    let timer = s.c.send(manager, "get_timer", args![s.w.surface]);
    let target = now_ns() + 200_000_000;
    let green = s.buffer(s.w.size, GREEN);
    s.c.send(s.w.surface, "attach", args![green, 0, 0]);
    timestamp(&mut s.c, timer, target);
    let since = s.c.mark();
    let feedback = s.c.send(presentation, "feedback", args![s.w.surface]);
    s.c.send(s.w.surface, "commit", args![]);
    s.c.roundtrip();
    assert_eq!(fired(&s.c, since, feedback, "presented"), 0);
    let e = s.c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
    assert_eq!(e.name, "presented");
    let shown = ((u64::from(e.uint(0)) << 32) | u64::from(e.uint(1))) * 1_000_000_000 + u64::from(e.uint(2));
    assert!(shown + 20_000_000 >= target, "presented {} ms early", (target - shown) / 1_000_000);
    assert_eq!(rgb(&comp, (10, 10)), GREEN & 0xffffff);
}

#[test]
fn commit_timestamp_far_in_the_future_is_accepted() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.c.send(sub, "set_desync", args![]);
    s.present();
    let manager = s.c.bind_latest("wp_commit_timing_manager_v1");
    let timer = s.c.send(manager, "get_timer", args![child]);
    s.c.send(timer, "set_timestamp", args![u32::MAX, u32::MAX, 0u32]);
    s.c.send(child, "commit", args![]);
    assert!(s.c.try_roundtrip(), "a far-future timestamp was rejected: {:?}", s.c.error);
    comp.alive_and_serving();
}

#[test]
fn many_queued_commits_do_not_disconnect() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.c.send(sub, "set_desync", args![]);
    s.present();
    let manager = s.c.bind_latest("wp_commit_timing_manager_v1");
    let timer = s.c.send(manager, "get_timer", args![child]);
    let later = now_ns() + 60_000_000_000;
    for i in 0..40 {
        timestamp(&mut s.c, timer, later + i);
        s.c.send(child, "commit", args![]);
    }
    assert!(s.c.try_roundtrip(), "40 queued commits disconnected the client: {:?}", s.c.error);
    comp.alive_and_serving();
}

// wp_viewporter

fn viewport_scene(comp: &Compositor, size: (i32, i32)) -> (Scene, Id, Id) {
    let mut s = Scene::new(comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), size, RED);
    s.present();
    let viewporter = s.c.bind_latest("wp_viewporter");
    let viewport = s.c.send(viewporter, "get_viewport", args![child]);
    (s, child, viewport)
}

#[test]
fn viewport_twice_is_viewport_exists() {
    let comp = Compositor::new();
    let (mut s, child, _) = viewport_scene(&comp, (10, 10));
    let viewporter = s.c.bind_latest("wp_viewporter");
    s.c.send(viewporter, "get_viewport", args![child]);
    s.c.expect_error(viewporter, "wp_viewporter", "error.viewport_exists");
    comp.alive_and_serving();
}

fn viewport_error(request: &str, values: Vec<Value>, code: &str) {
    let comp = Compositor::new();
    let (mut s, _, viewport) = viewport_scene(&comp, (10, 10));
    s.c.send(viewport, request, values);
    s.c.expect_error(viewport, "wp_viewport", code);
    comp.alive_and_serving();
}

#[test]
fn viewport_source_with_negative_origin_is_bad_value() {
    viewport_error("set_source", args![-1.0, 0.0, 5.0, 5.0], "error.bad_value");
}

#[test]
fn viewport_source_with_zero_size_is_bad_value() {
    viewport_error("set_source", args![0.0, 0.0, 0.0, 5.0], "error.bad_value");
}

#[test]
fn viewport_partially_unset_source_is_bad_value() {
    viewport_error("set_source", args![-1.0, -1.0, 5.0, 5.0], "error.bad_value");
}

#[test]
fn viewport_destination_with_zero_size_is_bad_value() {
    viewport_error("set_destination", args![0, 10], "error.bad_value");
}

#[test]
fn viewport_partially_unset_destination_is_bad_value() {
    viewport_error("set_destination", args![-1, 10], "error.bad_value");
}

#[test]
fn viewport_source_outside_the_buffer_is_out_of_buffer() {
    let comp = Compositor::new();
    let (mut s, child, viewport) = viewport_scene(&comp, (10, 10));
    s.c.send(viewport, "set_source", args![5.0, 5.0, 10.0, 10.0]);
    s.c.send(child, "commit", args![]);
    s.c.expect_error(viewport, "wp_viewport", "error.out_of_buffer");
    comp.alive_and_serving();
}

#[test]
fn viewport_source_is_checked_against_the_scaled_buffer() {
    let comp = Compositor::new();
    let (mut s, child, viewport) = viewport_scene(&comp, (20, 20));
    s.c.send(child, "set_buffer_scale", args![2]);
    s.c.send(viewport, "set_source", args![0.0, 0.0, 15.0, 15.0]);
    s.c.send(child, "commit", args![]);
    s.c.expect_error(viewport, "wp_viewport", "error.out_of_buffer");
    comp.alive_and_serving();
}

#[test]
fn viewport_fractional_source_without_destination_is_bad_size() {
    let comp = Compositor::new();
    let (mut s, child, viewport) = viewport_scene(&comp, (10, 10));
    s.c.send(viewport, "set_source", args![0.0, 0.0, 5.5, 5.0]);
    s.c.send(child, "commit", args![]);
    s.c.expect_error(viewport, "wp_viewport", "error.bad_size");
    comp.alive_and_serving();
}

#[test]
fn viewport_requests_after_the_surface_is_gone_are_no_surface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let viewporter = s.c.bind_latest("wp_viewporter");
    let surface = s.g.surface(&mut s.c);
    let viewport = s.c.send(viewporter, "get_viewport", args![surface]);
    s.c.send(surface, "destroy", args![]);
    s.c.send(viewport, "set_destination", args![10, 10]);
    s.c.expect_error(viewport, "wp_viewport", "error.no_surface");
    comp.alive_and_serving();
}

#[test]
fn viewport_destroy_after_the_surface_is_gone_is_allowed() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let viewporter = s.c.bind_latest("wp_viewporter");
    let surface = s.g.surface(&mut s.c);
    let viewport = s.c.send(viewporter, "get_viewport", args![surface]);
    s.c.send(surface, "destroy", args![]);
    s.c.send(viewport, "destroy", args![]);
    s.c.ok();
}

#[test]
fn viewport_destination_scales_the_surface() {
    let comp = Compositor::new();
    let (mut s, child, viewport) = viewport_scene(&comp, (10, 10));
    s.c.send(viewport, "set_destination", args![200, 100]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (290, 190)), RED & 0xffffff);
    assert_eq!(rgb(&comp, (310, 150)), BG);
    assert_eq!(rgb(&comp, (150, 210)), BG);
}

#[test]
fn viewport_source_crops_the_buffer() {
    let comp = Compositor::new();
    let (mut s, child, viewport) = viewport_scene(&comp, (10, 10));
    let shm = s.g.shm.shm;
    let buffer = fill(&mut s.c, shm, (20, 10), XRGB8888, |x, _| if x < 10 { RED } else { GREEN });
    s.c.send(child, "attach", args![buffer, 0, 0]);
    s.c.send(viewport, "set_source", args![10.0, 0.0, 10.0, 10.0]);
    s.c.send(viewport, "set_destination", args![100, 100]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (105, 105)), GREEN & 0xffffff);
    assert_eq!(rgb(&comp, (195, 195)), GREEN & 0xffffff);
    assert_eq!(rgb(&comp, (205, 150)), BG);
}

#[test]
fn viewport_unset_restores_the_buffer_size() {
    let comp = Compositor::new();
    let (mut s, child, viewport) = viewport_scene(&comp, (10, 10));
    s.c.send(viewport, "set_destination", args![100, 100]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (150, 150)), RED & 0xffffff);
    s.c.send(viewport, "set_destination", args![-1, -1]);
    s.c.send(viewport, "set_source", args![-1.0, -1.0, -1.0, -1.0]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (105, 105)), RED & 0xffffff);
    assert_eq!(rgb(&comp, (150, 150)), BG);
}

#[test]
fn viewport_destroy_restores_the_buffer_size() {
    let comp = Compositor::new();
    let (mut s, child, viewport) = viewport_scene(&comp, (10, 10));
    s.c.send(viewport, "set_destination", args![100, 100]);
    s.c.send(child, "commit", args![]);
    s.present();
    s.c.send(viewport, "destroy", args![]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (150, 150)), BG);
}

// wp_fractional_scale_v1

#[test]
fn fractional_scale_twice_is_fractional_scale_exists() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_fractional_scale_manager_v1");
    s.c.send(manager, "get_fractional_scale", args![s.w.surface]);
    s.c.send(manager, "get_fractional_scale", args![s.w.surface]);
    s.c.expect_error(manager, "wp_fractional_scale_manager_v1", "error.fractional_scale_exists");
    comp.alive_and_serving();
}

#[test]
fn fractional_scale_reports_the_output_scale() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_fractional_scale_manager_v1");
    let fractional = s.c.send(manager, "get_fractional_scale", args![s.w.surface]);
    let scale = s.c.wait(|e| e.is(fractional, "preferred_scale")).uint(0);
    assert_eq!(scale, 120);
}

#[test]
fn fractional_scale_can_be_recreated_after_destroy() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_fractional_scale_manager_v1");
    let fractional = s.c.send(manager, "get_fractional_scale", args![s.w.surface]);
    s.c.send(fractional, "destroy", args![]);
    let again = s.c.send(manager, "get_fractional_scale", args![s.w.surface]);
    s.c.wait(|e| e.is(again, "preferred_scale"));
    s.c.ok();
}

// wp_presentation

#[test]
fn presentation_clock_is_monotonic() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let presentation = c.bind_latest("wp_presentation");
    let clock = c.wait(|e| e.is(presentation, "clock_id")).uint(0);
    assert_eq!(clock, 1);
}

#[test]
fn presentation_feedback_reports_presentation() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    s.c.bind_latest("wl_output");
    let presentation = s.c.bind_latest("wp_presentation");
    s.c.roundtrip();
    let feedback = s.c.send(presentation, "feedback", args![s.w.surface]);
    let before = now_ns();
    s.present();
    let e = s.c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
    assert_eq!(e.name, "presented");
    let shown = ((u64::from(e.uint(0)) << 32) | u64::from(e.uint(1))) * 1_000_000_000 + u64::from(e.uint(2));
    assert!(shown >= before && shown <= now_ns(), "presentation time is not on the monotonic clock");
    assert_eq!(e.uint(3), 16_666_666);
    assert_eq!(e.uint(6) & 0x7, 0x7, "flags {:#x}", e.uint(6));
    assert!(s.c.count(feedback, "sync_output") >= 1);
}

#[test]
fn presentation_feedback_is_discarded_when_superseded() {
    let comp = manual();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = map_manual(&comp, &mut c, &g, 0xff000000 | BG);
    let presentation = c.bind_latest("wp_presentation");
    let yellow = g.shm.buffer(&mut c, w.size, YELLOW);
    let shown = comp.presented();
    c.send(w.surface, "attach", args![yellow, 0, 0]);
    c.send(w.surface, "commit", args![]);
    c.roundtrip();
    comp.wait_presented(shown);
    let since = c.mark();
    let first = c.send(presentation, "feedback", args![w.surface]);
    let green = g.shm.buffer(&mut c, w.size, GREEN);
    c.send(w.surface, "attach", args![green, 0, 0]);
    c.send(w.surface, "commit", args![]);
    let second = c.send(presentation, "feedback", args![w.surface]);
    let blue = g.shm.buffer(&mut c, w.size, BLUE);
    c.send(w.surface, "attach", args![blue, 0, 0]);
    c.send(w.surface, "commit", args![]);
    // large shm commits latch once their upload thread copied them
    c.wait(|e| e.is(first, "discarded"));
    assert_eq!(fired(&c, since, first, "discarded"), 1);
    assert_eq!(fired(&c, since, second, "presented") + fired(&c, since, second, "discarded"), 0);
    next_frame(&comp, &mut c);
    comp.vblank(1);
    c.wait(|e| e.is(second, "presented"));
    assert_eq!(rgb(&comp, (10, 10)), BLUE & 0xffffff);
}

#[test]
fn presentation_feedback_for_an_invisible_surface_is_discarded() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let presentation = s.c.bind_latest("wp_presentation");
    let surface = s.g.surface(&mut s.c);
    let buffer = s.buffer((10, 10), RED);
    s.c.send(surface, "attach", args![buffer, 0, 0]);
    let feedback = s.c.send(presentation, "feedback", args![surface]);
    s.c.send(surface, "commit", args![]);
    let e = s.c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
    assert_eq!(e.name, "discarded");
}

#[test]
fn presentation_feedback_for_a_destroyed_surface_is_discarded() {
    let comp = manual();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = map_manual(&comp, &mut c, &g, 0xff000000 | BG);
    let presentation = c.bind_latest("wp_presentation");
    let child = g.surface(&mut c);
    let sub = c.send(g.subcompositor, "get_subsurface", args![child, w.surface]);
    c.send(sub, "set_desync", args![]);
    let feedback = c.send(presentation, "feedback", args![child]);
    c.send(child, "commit", args![]);
    c.send(sub, "destroy", args![]);
    c.send(child, "destroy", args![]);
    let e = c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
    assert_eq!(e.name, "discarded");
}

fn enable_vrr(c: &mut Client) {
    let manager = c.bind_latest("zwlr_output_manager_v1");
    let serial = c.wait(|e| e.is(manager, "done")).uint(0);
    let head = c.find(manager, "head")[0].obj(0).unwrap();
    let config = c.send(manager, "create_configuration", args![serial]);
    let config_head = c.send(config, "enable_head", args![head]);
    c.send(config_head, "set_adaptive_sync", args![1u32]);
    c.send(config, "apply", args![]);
    let e = c.wait(|e| e.obj == config && ["succeeded", "failed", "cancelled"].contains(&e.name));
    assert_eq!(e.name, "succeeded");
}

fn vrr_feedback(version: u32) -> (u32, u32) {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    enable_vrr(&mut s.c);
    let presentation = s.c.bind("wp_presentation", version);
    let feedback = s.c.send(presentation, "feedback", args![s.w.surface]);
    s.present();
    let e = s.c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
    assert_eq!(e.name, "presented");
    (e.uint(3), e.uint(6))
}

#[test]
fn presentation_v3_reports_variable_rate_under_vrr() {
    let (refresh, flags) = vrr_feedback(3);
    assert_eq!(flags & 0x30, 0x20, "flags {flags:#x}");
    assert_ne!(refresh, 0);
}

#[test]
fn presentation_v1_refresh_is_zero_under_vrr() {
    let (refresh, _) = vrr_feedback(1);
    assert_eq!(refresh, 0, "a version 1 client was given a refresh period for a variable rate output");
}

// wp_single_pixel_buffer_v1

fn single_pixel(c: &mut Client, [r, g, b, a]: [u32; 4]) -> Id {
    let manager = c.bind_latest("wp_single_pixel_buffer_manager_v1");
    c.send(manager, "create_u32_rgba_buffer", args![r, g, b, a])
}

#[test]
fn single_pixel_buffer_is_one_by_one() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let buffer = single_pixel(&mut s.c, [u32::MAX, 0, 0, u32::MAX]);
    let surface = s.g.surface(&mut s.c);
    let sub = s.c.send(s.g.subcompositor, "get_subsurface", args![surface, s.w.surface]);
    s.c.send(sub, "set_position", args![100, 100]);
    s.c.send(surface, "attach", args![buffer, 0, 0]);
    s.c.send(surface, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (100, 100)), 0xff0000);
    assert_eq!(rgb(&comp, (101, 100)), BG);
}

#[test]
fn single_pixel_buffer_fills_its_viewport() {
    let comp = Compositor::new();
    let (mut s, child, viewport) = viewport_scene(&comp, (10, 10));
    let buffer = single_pixel(&mut s.c, [0, u32::MAX, 0, u32::MAX]);
    s.c.send(child, "attach", args![buffer, 0, 0]);
    s.c.send(viewport, "set_destination", args![100, 50]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (190, 140)), 0x00ff00);
    assert_eq!(rgb(&comp, (190, 160)), BG);
}

#[test]
fn transparent_single_pixel_buffer_shows_what_is_below() {
    let comp = Compositor::new();
    let (mut s, child, viewport) = viewport_scene(&comp, (10, 10));
    let buffer = single_pixel(&mut s.c, [0, 0, 0, 0]);
    s.c.send(child, "attach", args![buffer, 0, 0]);
    s.c.send(viewport, "set_destination", args![100, 100]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (150, 150)), BG);
}

// wp_alpha_modifier_v1

#[test]
fn alpha_modifier_twice_is_already_constructed() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_alpha_modifier_v1");
    s.c.send(manager, "get_surface", args![s.w.surface]);
    s.c.send(manager, "get_surface", args![s.w.surface]);
    s.c.expect_error(manager, "wp_alpha_modifier_v1", "error.already_constructed");
    comp.alive_and_serving();
}

#[test]
fn alpha_modifier_after_the_surface_is_gone_is_no_surface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_alpha_modifier_v1");
    let surface = s.g.surface(&mut s.c);
    let modifier = s.c.send(manager, "get_surface", args![surface]);
    s.c.send(surface, "destroy", args![]);
    s.c.send(modifier, "set_multiplier", args![0u32]);
    s.c.expect_error(modifier, "wp_alpha_modifier_surface_v1", "error.no_surface");
    comp.alive_and_serving();
}

#[test]
fn alpha_multiplier_blends_the_surface() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, _) = s.sub(s.w.surface, (100, 100), (50, 50), GREEN);
    s.present();
    let manager = s.c.bind_latest("wp_alpha_modifier_v1");
    let modifier = s.c.send(manager, "get_surface", args![child]);
    s.c.send(modifier, "set_multiplier", args![0u32]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), BG);
    s.c.send(modifier, "set_multiplier", args![u32::MAX / 2]);
    s.c.send(child, "commit", args![]);
    s.present();
    let green = (rgb(&comp, (120, 120)) >> 8) & 0xff;
    let expected = (0xff + (BG >> 8 & 0xff)) / 2;
    assert!(green.abs_diff(expected) <= 4, "green {green:#x}, expected about {expected:#x}");
    s.c.send(modifier, "destroy", args![]);
    s.c.send(child, "commit", args![]);
    s.present();
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
}

// wp_tearing_control_v1

#[test]
fn tearing_control_twice_is_tearing_control_exists() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let manager = s.c.bind_latest("wp_tearing_control_manager_v1");
    let control = s.c.send(manager, "get_tearing_control", args![s.w.surface]);
    s.c.send(control, "set_presentation_hint", args![1u32]);
    s.present();
    s.c.send(manager, "get_tearing_control", args![s.w.surface]);
    s.c.expect_error(manager, "wp_tearing_control_manager_v1", "error.tearing_control_exists");
    comp.alive_and_serving();
}

#[test]
fn surface_extensions_can_be_recreated_after_destroy() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    for (global, request, destroy) in [
        ("wp_tearing_control_manager_v1", "get_tearing_control", "destroy"),
        ("wp_alpha_modifier_v1", "get_surface", "destroy"),
        ("wp_viewporter", "get_viewport", "destroy"),
        ("wp_fifo_manager_v1", "get_fifo", "destroy"),
        ("wp_commit_timing_manager_v1", "get_timer", "destroy"),
        ("wp_linux_drm_syncobj_manager_v1", "get_surface", "destroy"),
    ] {
        let manager = s.c.bind_latest(global);
        let first = s.c.send(manager, request, args![s.w.surface]);
        s.c.send(first, destroy, args![]);
        s.c.send(manager, request, args![s.w.surface]);
        assert!(s.c.try_roundtrip(), "{global}: {:?}", s.c.error);
    }
    s.present();
}

// wl_fixes

#[test]
fn fixes_destroy_registry_deletes_it() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let fixes = c.bind_latest("wl_fixes");
    let registry = c.send(DISPLAY, "get_registry", args![]);
    c.roundtrip();
    c.send(fixes, "destroy_registry", args![registry]);
    c.roundtrip();
    assert!(c.find(DISPLAY, "delete_id").iter().any(|e| e.uint(0) == registry.0));
    c.ok();
}

#[test]
fn fixes_ack_of_an_unknown_global_is_invalid_ack_remove() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let fixes = c.bind_latest("wl_fixes");
    let registry = c.registry;
    c.send(fixes, "ack_global_remove", args![registry, 3u32]);
    c.expect_error(fixes, "wl_fixes", "error.invalid_ack_remove");
    comp.alive_and_serving();
}

#[test]
fn fixes_ack_of_a_removed_output_is_accepted() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (800, 600)], ..Default::default() });
    let mut c = comp.connect();
    let fixes = c.bind_latest("wl_fixes");
    let registry = c.registry;
    let (name, _) =
        *c.globals.iter().filter(|g| g.1 == "wl_output").map(|g| (g.0, g.2)).collect::<Vec<_>>().last().unwrap();
    comp.remove_output(2);
    c.wait(|e| e.is(registry, "global_remove") && e.uint(0) == name);
    c.send(fixes, "ack_global_remove", args![registry, name]);
    c.ok();
}

#[test]
fn fixes_ack_of_a_present_global_is_invalid_ack_remove() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let fixes = c.bind_latest("wl_fixes");
    let registry = c.registry;
    let (name, _) = c.global("wl_output").unwrap();
    c.send(fixes, "ack_global_remove", args![registry, name]);
    c.expect_error(fixes, "wl_fixes", "error.invalid_ack_remove");
    comp.alive_and_serving();
}

#[test]
fn readded_output_gets_a_fresh_global_name() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (800, 600)], ..Default::default() });
    let mut c = comp.connect();
    let registry = c.registry;
    let names: Vec<u32> = c.globals.iter().filter(|g| g.1 == "wl_output").map(|g| g.0).collect();
    let old = *names.last().unwrap();
    comp.remove_output(2);
    c.wait(|e| e.is(registry, "global_remove") && e.uint(0) == old);
    comp.add_output(2, (800, 600));
    let new = c.wait(|e| e.is(registry, "global") && e.str(1) == Some("wl_output")).uint(0);
    assert_ne!(new, old, "a removed global name was reused");
}

// robustness

#[test]
fn vanishing_client_with_pending_state_leaves_the_compositor_serving() {
    let comp = Compositor::new();
    {
        let mut s = Scene::new(&comp);
        let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
        let (grandchild, _) = s.sub(child, (0, 0), (10, 10), GREEN);
        s.c.send(grandchild, "frame", args![]);
        s.c.send(grandchild, "commit", args![]);
        let presentation = s.c.bind_latest("wp_presentation");
        s.c.send(presentation, "feedback", args![child]);
        s.c.send(child, "commit", args![]);
        s.c.send(sub, "set_desync", args![]);
        let timing = s.c.bind_latest("wp_commit_timing_manager_v1");
        let timer = s.c.send(timing, "get_timer", args![child]);
        timestamp(&mut s.c, timer, now_ns() + 10_000_000_000);
        let release = s.c.send(child, "get_release", args![]);
        let _ = release;
        let buffer = s.buffer((50, 50), BLUE);
        s.c.send(child, "attach", args![buffer, 0, 0]);
        s.c.send(child, "commit", args![]);
        let shm = s.g.shm.shm;
        let pool = s.c.send(shm, "create_pool", args![memfd(4096, |_| 0), 4096]);
        s.c.send(pool, "create_buffer", args![0, 10, 10, 40, XRGB8888]);
        let region = s.c.send(s.g.compositor, "create_region", args![]);
        s.c.send(region, "add", args![0, 0, 10, 10]);
        s.c.ok();
    }
    comp.alive_and_serving();
    let mut s = Scene::new(&comp);
    s.present();
}

#[test]
fn destroying_a_parent_before_its_children_leaves_the_compositor_serving() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let parent = s.g.surface(&mut s.c);
    let parent_sub = s.c.send(s.g.subcompositor, "get_subsurface", args![parent, s.w.surface]);
    let buffer = s.buffer((100, 100), RED);
    s.c.send(parent, "attach", args![buffer, 0, 0]);
    let (child, child_sub) = s.sub(parent, (10, 10), (20, 20), GREEN);
    s.c.send(parent, "commit", args![]);
    s.present();
    s.c.send(parent_sub, "destroy", args![]);
    s.c.send(parent, "destroy", args![]);
    s.c.send(child_sub, "set_position", args![5, 5]);
    s.c.send(child_sub, "set_desync", args![]);
    s.c.send(child, "commit", args![]);
    s.tick();
    assert_eq!(rgb(&comp, (20, 20)), BG);
    s.c.ok();
    comp.alive_and_serving();
}

#[test]
fn request_on_an_unknown_object_is_invalid_object() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let mut message = 4000u32.to_ne_bytes().to_vec();
    message.extend((8u32 << 16).to_ne_bytes());
    c.raw(&message, &[]);
    c.expect_display_error("error.invalid_object");
    comp.alive_and_serving();
}

#[test]
fn a_failing_client_does_not_disturb_another() {
    let comp = Compositor::new();
    let mut good = Scene::new(&comp);
    let mut bad = comp.connect();
    let compositor = bad.bind_latest("wl_compositor");
    let surface = bad.send(compositor, "create_surface", args![]);
    bad.send(surface, "set_buffer_scale", args![-3]);
    bad.expect_error(surface, "wl_surface", "error.invalid_scale");
    let (child, _) = good.sub(good.w.surface, (100, 100), (50, 50), GREEN);
    let _ = child;
    good.present();
    assert_eq!(rgb(&comp, (120, 120)), GREEN & 0xffffff);
}

#[test]
fn surface_destroyed_with_a_cached_commit_leaves_the_compositor_serving() {
    let comp = Compositor::new();
    let mut s = Scene::new(&comp);
    let (child, sub) = s.sub(s.w.surface, (100, 100), (50, 50), RED);
    s.c.send(child, "frame", args![]);
    s.c.send(child, "commit", args![]);
    s.c.send(sub, "destroy", args![]);
    s.c.send(child, "destroy", args![]);
    s.present();
    s.c.ok();
    comp.alive_and_serving();
}
