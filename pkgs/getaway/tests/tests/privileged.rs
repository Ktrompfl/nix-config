use getaway_tests::{headless::output_info, *};
use kms::Mode;
use std::{
    os::fd::{AsFd, OwnedFd},
    time::{Duration, Instant},
};

const PRIVILEGED: [&str; 14] = [
    "zwlr_layer_shell_v1",
    "zwlr_output_manager_v1",
    "zwlr_gamma_control_manager_v1",
    "zwlr_output_power_manager_v1",
    "ext_image_copy_capture_manager_v1",
    "ext_output_image_capture_source_manager_v1",
    "ext_foreign_toplevel_image_capture_source_manager_v1",
    "blit_workspace_image_capture_source_manager_v1",
    "ext_session_lock_manager_v1",
    "ext_idle_notifier_v1",
    "ext_foreign_toplevel_list_v1",
    "ext_workspace_manager_v1",
    "ext_data_control_manager_v1",
    "zwp_keyboard_shortcuts_inhibit_manager_v1",
];

fn bind_global(c: &mut Client, name: u32, interface: &str, version: u32) -> Id {
    let saved = std::mem::replace(&mut c.globals, vec![(name, interface.to_owned(), version)]);
    let id = c.bind(interface, version);
    c.globals = saved;
    id
}

fn expect_err(c: &mut Client, obj: Id, interface: &str, code: &str) {
    let code = c.value(interface, code);
    let deadline = Instant::now() + Duration::from_secs(2);
    while c.error.is_none() && !c.closed && Instant::now() < deadline {
        c.read(Some(Duration::from_millis(20)));
    }
    if c.error.is_none() && !c.closed {
        let _ = c.try_roundtrip();
    }
    let error = c.error.clone().unwrap_or_else(|| panic!("expected {interface} error {code}, got none"));
    assert_eq!((error.object, error.code), (obj, code), "unexpected error {error:?}");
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

fn expect_since(c: &mut Client, mark: usize, what: &str, f: impl Fn(&Event) -> bool) {
    assert!(within(c, mark, Duration::from_secs(5), f).is_some(), "never got {what}");
}

fn since<'a>(c: &'a Client, mark: usize, obj: Id, name: &str) -> Vec<&'a Event> {
    c.since(mark).iter().filter(|e| e.is(obj, name)).collect()
}

fn output_globals(c: &Client) -> Vec<u32> {
    let mut names = vec![];
    for e in &c.events {
        if e.is(c.registry, "global") && e.str(1) == Some("wl_output") {
            names.push(e.uint(0));
        }
        if e.is(c.registry, "global_remove") {
            names.retain(|&n| n != e.uint(0));
        }
    }
    names
}

fn bind_output(c: &mut Client, wanted: &str) -> Id {
    for name in output_globals(c) {
        let mark = c.mark();
        let output = bind_global(c, name, "wl_output", 4);
        c.wait(|e| e.is(output, "done"));
        if since(c, mark, output, "name").iter().any(|e| e.str(0) == Some(wanted)) {
            return output;
        }
        c.send(output, "release", args![]);
    }
    panic!("no wl_output named {wanted}");
}

struct Target {
    fd: OwnedFd,
    buffer: Id,
    stride: i32,
}

impl Target {
    fn new(c: &mut Client, shm: &Shm, (w, h): (i32, i32)) -> Self {
        Self::with_stride(c, shm, (w, h), w * 4)
    }

    fn with_stride(c: &mut Client, shm: &Shm, (w, h): (i32, i32), stride: i32) -> Self {
        let len = (stride * h).max(4) as usize;
        let fd = memfd(len, |_| 0x0012_3456);
        let pool = c.send(shm.shm, "create_pool", args![fd.as_fd(), len as i32]);
        let buffer = c.send(pool, "create_buffer", args![0, w, h, stride, XRGB8888]);
        c.send(pool, "destroy", args![]);
        Target { fd, buffer, stride }
    }

    fn pixel(&self, (x, y): (i32, i32)) -> u32 {
        let mut word = [0u8; 4];
        rustix::io::pread(&self.fd, &mut word, (y * self.stride + x * 4) as u64).unwrap();
        u32::from_ne_bytes(word) & 0xffffff
    }
}

struct Capture {
    manager: Id,
    outputs: Id,
    shm: Shm,
}

impl Capture {
    fn new(c: &mut Client) -> Self {
        Capture {
            manager: c.bind("ext_image_copy_capture_manager_v1", 1),
            outputs: c.bind("ext_output_image_capture_source_manager_v1", 1),
            shm: Shm::new(c),
        }
    }

    fn output_source(&self, c: &mut Client, output: Id) -> Id {
        c.send(self.outputs, "create_source", args![output])
    }

    fn session(&self, c: &mut Client, source: Id, options: u32) -> Id {
        let session = c.send(self.manager, "create_session", args![source, options]);
        c.wait(|e| e.is(session, "done") || e.is(session, "stopped"));
        session
    }

    fn frame(&self, c: &mut Client, session: Id, target: &Target, size: (i32, i32)) -> Fr {
        let mark = c.mark();
        let frame = c.send(session, "create_frame", args![]);
        c.send(frame, "attach_buffer", args![target.buffer]);
        c.send(frame, "damage_buffer", args![0, 0, size.0, size.1]);
        c.send(frame, "capture", args![]);
        Fr { id: frame, mark }
    }
}

fn buffer_size(c: &Client, mark: usize, session: Id) -> (i32, i32) {
    let e = since(c, mark, session, "buffer_size").pop().expect("buffer_size");
    (e.int(0), e.int(1))
}

#[derive(Clone, Copy)]
struct Fr {
    id: Id,
    mark: usize,
}

impl From<Fr> for Value {
    fn from(f: Fr) -> Value {
        Value::Obj(Some(f.id))
    }
}

fn outcome(c: &mut Client, frame: Fr) -> Result<(), u32> {
    let id = frame.id;
    let i = within(c, frame.mark, Duration::from_secs(5), |e| e.is(id, "ready") || e.is(id, "failed"))
        .unwrap_or_else(|| panic!("frame neither ready nor failed: {:?}", c.error));
    let e = &c.events[i];
    match e.name {
        "ready" => Ok(()),
        _ => Err(e.uint(0)),
    }
}

fn reason(c: &Client, name: &str) -> u32 {
    c.value("ext_image_copy_capture_frame_v1", &format!("failure_reason.{name}"))
}

fn recolor(c: &mut Client, g: &Globals, w: &Window, color: u32) {
    let buffer = g.shm.buffer(c, w.size, color);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, w.size.0, w.size.1]);
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    c.wait(|e| e.is(frame, "done"));
}

fn settle(c: &mut Client, g: &Globals, w: &mut Window, mark: usize, color: u32) {
    c.roundtrip();
    let Some(serial) = since(c, mark, w.xdg_surface, "configure").last().map(|e| e.uint(0)) else { return };
    let size = c.last(w.toplevel, "configure").map(|e| (e.int(0), e.int(1))).unwrap();
    c.send(w.xdg_surface, "ack_configure", args![serial]);
    w.size = if size.0 > 0 && size.1 > 0 { size } else { w.size };
    recolor(c, g, w, color);
}

fn titled_window(c: &mut Client, g: &Globals, title: &str, color: u32) -> Window {
    let surface = g.surface(c);
    let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
    let toplevel = c.send(xdg_surface, "get_toplevel", args![]);
    c.send(toplevel, "set_title", args![title]);
    c.send(toplevel, "set_app_id", args!["org.example.test"]);
    c.send(surface, "commit", args![]);
    Window { surface, xdg_surface, toplevel, size: (0, 0) }.map(c, g, color)
}

fn ext_handles(c: &mut Client, list: Id, count: usize) -> Vec<Id> {
    loop {
        let handles: Vec<Id> = c.find(list, "toplevel").iter().filter_map(|e| e.obj(0)).collect();
        let done: Vec<Id> = handles.iter().copied().filter(|&h| c.count(h, "done") > 0).collect();
        if done.len() >= count {
            return done;
        }
        c.wait(|e| e.name == "done" && e.interface == "ext_foreign_toplevel_handle_v1");
    }
}

fn mode(c: &Client, mode: &str) -> u32 {
    c.value("zwlr_output_power_v1", &format!("mode.{mode}"))
}

struct Heads {
    manager: Id,
    serial: u32,
}

impl Heads {
    fn bind(c: &mut Client) -> Self {
        let manager = c.bind("zwlr_output_manager_v1", 4);
        let serial = c.wait(|e| e.is(manager, "done")).uint(0);
        Heads { manager, serial }
    }

    fn heads(&self, c: &Client) -> Vec<Id> {
        let heads = c.find(self.manager, "head").into_iter().filter_map(|e| e.obj(0));
        heads.filter(|&h| c.count(h, "finished") == 0).collect()
    }

    fn head(&self, c: &Client, name: &str) -> Id {
        let named = |h: &Id| c.last(*h, "name").and_then(|e| e.str(0)) == Some(name);
        self.heads(c).into_iter().find(named).unwrap_or_else(|| panic!("no head {name}"))
    }

    fn modes(&self, c: &Client, head: Id) -> Vec<(Id, (i32, i32))> {
        let modes = c.find(head, "mode").into_iter().filter_map(|e| e.obj(0));
        let modes = modes.filter(|&m| c.count(m, "finished") == 0);
        modes.map(|m| (m, c.last(m, "size").map(|e| (e.int(0), e.int(1))).unwrap())).collect()
    }

    fn next(&mut self, c: &mut Client) -> u32 {
        let (manager, old) = (self.manager, self.serial);
        if c.last(manager, "done").map(|e| e.uint(0)) == Some(old) {
            c.wait(|e| e.is(manager, "done") && e.uint(0) != old);
        }
        self.serial = c.last(manager, "done").unwrap().uint(0);
        self.serial
    }

    fn config(&self, c: &mut Client) -> Id {
        c.send(self.manager, "create_configuration", args![self.serial])
    }

    fn enable_all(&self, c: &mut Client, config: Id) -> Vec<(Id, Id)> {
        let heads = self.heads(c);
        heads.into_iter().map(|h| (h, c.send(config, "enable_head", args![h]))).collect()
    }

    fn result(c: &mut Client, config: Id) -> &'static str {
        c.wait(|e| e.is(config, "succeeded") || e.is(config, "failed") || e.is(config, "cancelled")).name
    }
}

fn two_mode_info() -> OutputInfo {
    let mut info = output_info(1, (800, 600));
    info.modes.push(Mode { width: 1024, height: 768, refresh: 60_000 });
    info
}

fn change(comp: &Compositor, info: OutputInfo) {
    comp.change_output(info);
}

#[test]
fn privileged_globals_are_hidden_from_unprivileged_clients() {
    let comp = Compositor::with(Options { caps: &[], ..Default::default() });
    let c = comp.connect();
    for interface in PRIVILEGED {
        assert!(c.global(interface).is_none(), "{interface} is advertised without privileges");
    }
    for interface in ["wl_compositor", "wl_shm", "xdg_wm_base", "wl_seat", "wl_output", "zxdg_output_manager_v1"] {
        assert!(c.global(interface).is_some(), "{interface} must stay available");
    }
}

#[test]
fn privileged_globals_cannot_be_bound_by_guessing_their_names() {
    let names: Vec<(u32, String, u32)> = {
        let comp = Compositor::new();
        let c = comp.connect();
        PRIVILEGED.iter().map(|i| c.globals.iter().find(|g| g.1 == *i).expect("advertised").clone()).collect()
    };
    let comp = Compositor::with(Options { caps: &[], ..Default::default() });
    for (name, interface, version) in names {
        let mut c = comp.connect();
        bind_global(&mut c, name, &interface, version);
        let registry = c.registry;
        expect_err(&mut c, registry, "wl_display", "error.invalid_object");
    }
    comp.alive_and_serving();
}

#[test]
fn partial_privileges_expose_only_the_granted_globals() {
    let comp = Compositor::with(Options { caps: &["screencopy"], ..Default::default() });
    let c = comp.connect();
    let shown: Vec<&str> = PRIVILEGED.into_iter().filter(|i| c.global(i).is_some()).collect();
    assert_eq!(
        shown,
        [
            "ext_image_copy_capture_manager_v1",
            "ext_output_image_capture_source_manager_v1",
            "ext_foreign_toplevel_image_capture_source_manager_v1",
            "blit_workspace_image_capture_source_manager_v1"
        ]
    );
}

#[test]
fn unprivileged_clients_do_not_learn_about_toplevels_or_workspaces() {
    let comp = Compositor::with(Options { caps: &[], ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _w = titled_window(&mut c, &g, "secret", 0xff112233);
    c.ok();
    assert!(c.events.iter().all(|e| !e.interface.contains("foreign_toplevel") && !e.interface.contains("workspace")));
}

#[test]
fn output_capture_session_advertises_constraints() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let mark = c.mark();
    let session = cap.session(&mut c, source, 0);
    assert!(since(&c, mark, session, "stopped").is_empty());
    assert_eq!(buffer_size(&c, mark, session), (800, 600));
    let formats: Vec<u32> = since(&c, mark, session, "shm_format").iter().map(|e| e.uint(0)).collect();
    assert!(formats.contains(&XRGB8888) && formats.contains(&ARGB8888), "{formats:?}");
    assert!(since(&c, mark, session, "dmabuf_device").len() <= 1);
    assert_eq!(since(&c, mark, session, "done").len(), 1);
}

#[test]
fn output_capture_copies_the_screen() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _w = Window::new(&mut c, &g, 0xffff0000);
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let mark = c.mark();
    let frame = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, frame), Ok(()));
    assert_eq!(target.pixel((10, 10)), 0xff0000);
    assert_eq!(target.pixel((790, 590)), 0xff0000);
    let names: Vec<&str> = c.since(mark).iter().filter(|e| e.obj == frame.id).map(|e| e.name).collect();
    assert_eq!(names.last(), Some(&"ready"));
    for wanted in ["transform", "damage", "presentation_time"] {
        assert!(names.contains(&wanted), "{wanted} missing from {names:?}");
    }
    let damage = since(&c, mark, frame.id, "damage")[0];
    assert_eq!((damage.int(0), damage.int(1), damage.int(2), damage.int(3)), (0, 0, 800, 600));
}

#[test]
fn output_capture_waits_for_new_content_then_delivers_it() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, 0xffff0000);
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let first = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, first), Ok(()));
    c.send(first.id, "destroy", args![]);
    let mark = c.mark();
    let second = cap.frame(&mut c, session, &target, (800, 600));
    assert!(within(&mut c, mark, Duration::from_millis(100), |e| e.obj == second.id).is_none());
    recolor(&mut c, &g, &w, 0xff0000ff);
    assert_eq!(outcome(&mut c, second), Ok(()));
    assert_eq!(target.pixel((10, 10)), 0x0000ff);
}

#[test]
fn output_capture_reports_partial_damage() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let mut left = Window::new(&mut c, &g, 0xffff0000);
    let mark = c.mark();
    let mut right = Window::new(&mut c, &g, 0xff00ff00);
    let after = c.mark();
    settle(&mut c, &g, &mut left, mark, 0xffff0000);
    settle(&mut c, &g, &mut right, after, 0xff00ff00);
    assert_eq!(left.size.0 + right.size.0, 800, "two tiled windows share the output");
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let first = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, first), Ok(()));
    c.send(first.id, "destroy", args![]);
    let mark = c.mark();
    let second = cap.frame(&mut c, session, &target, (800, 600));
    recolor(&mut c, &g, &right, 0xff0000ff);
    assert_eq!(outcome(&mut c, second), Ok(()));
    assert_eq!(target.pixel((10, 10)), 0xff0000);
    assert_eq!(target.pixel((790, 10)), 0x0000ff);
    let damage: Vec<(i32, i32, i32, i32)> =
        since(&c, mark, second.id, "damage").iter().map(|e| (e.int(0), e.int(1), e.int(2), e.int(3))).collect();
    let covers = |(x, y, w, h): &(i32, i32, i32, i32)| *x <= 10 && *y <= 10 && x + w > 10 && y + h > 10;
    assert!(!damage.is_empty());
    assert!(!damage.iter().any(covers), "only the right window changed, damage was {damage:?}");
}

#[test]
fn output_capture_damage_is_limited_to_the_damaged_part_of_a_window() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, 0xffff0000);
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let first = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, first), Ok(()));
    c.send(first.id, "destroy", args![]);
    let mark = c.mark();
    let second = cap.frame(&mut c, session, &target, (800, 600));
    let buffer = g.shm.buffer(&mut c, w.size, 0xff0000ff);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![100, 100, 20, 20]);
    c.send(w.surface, "commit", args![]);
    assert_eq!(outcome(&mut c, second), Ok(()));
    let damage: Vec<(i32, i32, i32, i32)> =
        since(&c, mark, second.id, "damage").iter().map(|e| (e.int(0), e.int(1), e.int(2), e.int(3))).collect();
    let inside = |&(x, y, dw, dh): &(i32, i32, i32, i32)| x >= 100 && y >= 100 && x + dw <= 120 && y + dh <= 120;
    assert!(!damage.is_empty() && damage.iter().all(inside), "damage was {damage:?}");
}

#[test]
fn output_capture_damage_keeps_distant_changes_apart() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let mut left = Window::new(&mut c, &g, 0xffff0000);
    let mark = c.mark();
    let mut right = Window::new(&mut c, &g, 0xff00ff00);
    let after = c.mark();
    settle(&mut c, &g, &mut left, mark, 0xffff0000);
    settle(&mut c, &g, &mut right, after, 0xff00ff00);
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let first = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, first), Ok(()));
    c.send(first.id, "destroy", args![]);
    for (w, at) in [(&left, (10, 10)), (&right, (right.size.0 - 20, right.size.1 - 20))] {
        let buffer = g.shm.buffer(&mut c, w.size, 0xff0000ff);
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        c.send(w.surface, "damage_buffer", args![at.0, at.1, 10, 10]);
        let frame = c.send(w.surface, "frame", args![]);
        c.send(w.surface, "commit", args![]);
        c.wait(|e| e.is(frame, "done"));
    }
    let mark = c.mark();
    let second = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, second), Ok(()));
    let damage: Vec<(i32, i32, i32, i32)> =
        since(&c, mark, second.id, "damage").iter().map(|e| (e.int(0), e.int(1), e.int(2), e.int(3))).collect();
    let covers = |&(x, y, dw, dh): &(i32, i32, i32, i32)| x <= 400 && y <= 300 && x + dw > 400 && y + dh > 300;
    assert!(damage.len() > 1 && !damage.iter().any(covers), "damage was {damage:?}");
}

#[test]
fn output_capture_without_cursor_option_omits_the_cursor() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, 0xffff0000);
    comp.input(motion(1, 200.0, 200.0));
    c.roundtrip();
    set_green_cursor(&mut c, &g, &seat);
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let plain = cap.session(&mut c, source, 0);
    let painted = cap.session(&mut c, source, 1);
    let a = Target::new(&mut c, &cap.shm, (800, 600));
    let b = Target::new(&mut c, &cap.shm, (800, 600));
    let fa = cap.frame(&mut c, plain, &a, (800, 600));
    let fb = cap.frame(&mut c, painted, &b, (800, 600));
    assert_eq!(outcome(&mut c, fa), Ok(()));
    assert_eq!(outcome(&mut c, fb), Ok(()));
    assert_eq!(a.pixel((202, 202)), 0xff0000);
    assert_eq!(b.pixel((202, 202)), 0x00ff00);
    let _ = w;
}

fn set_green_cursor(c: &mut Client, g: &Globals, seat: &Seat) {
    let serial = seat.enter_serial(c).expect("pointer entered");
    let cursor = g.surface(c);
    let buffer = g.shm.buffer(c, (8, 8), 0xff00ff00);
    c.send(cursor, "attach", args![buffer, 0, 0]);
    c.send(cursor, "damage_buffer", args![0, 0, 8, 8]);
    c.send(cursor, "commit", args![]);
    c.send(seat.pointer, "set_cursor", args![serial, cursor, 0, 0]);
    c.ok();
}

#[test]
fn toplevel_capture_with_paint_cursors_includes_the_cursor() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let list = c.bind("ext_foreign_toplevel_list_v1", 1);
    let _w = Window::new(&mut c, &g, 0xffff0000);
    let handle = ext_handles(&mut c, list, 1)[0];
    comp.input(motion(1, 200.0, 200.0));
    c.roundtrip();
    set_green_cursor(&mut c, &g, &seat);
    let cap = Capture::new(&mut c);
    let toplevels = c.bind("ext_foreign_toplevel_image_capture_source_manager_v1", 1);
    let source = c.send(toplevels, "create_source", args![handle]);
    let mark = c.mark();
    let session = cap.session(&mut c, source, 1);
    let size = buffer_size(&c, mark, session);
    let target = Target::new(&mut c, &cap.shm, size);
    let frame = cap.frame(&mut c, session, &target, size);
    assert_eq!(outcome(&mut c, frame), Ok(()));
    assert_eq!(target.pixel((10, 10)), 0xff0000);
    assert_eq!(target.pixel((202, 202)), 0x00ff00, "paint_cursors must draw the cursor over the toplevel");
}

#[test]
fn toplevel_capture_copies_the_window() {
    let mut comp = Compositor::new();
    comp.add_output(2, (640, 480));
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let list = c.bind("ext_foreign_toplevel_list_v1", 1);
    let w = Window::new(&mut c, &g, 0xff00ff00);
    let handle = ext_handles(&mut c, list, 1)[0];
    let cap = Capture::new(&mut c);
    let toplevels = c.bind("ext_foreign_toplevel_image_capture_source_manager_v1", 1);
    let source = c.send(toplevels, "create_source", args![handle]);
    let mark = c.mark();
    let session = cap.session(&mut c, source, 0);
    let size = buffer_size(&c, mark, session);
    assert_eq!(size, w.size);
    let target = Target::new(&mut c, &cap.shm, size);
    let frame = cap.frame(&mut c, session, &target, size);
    assert_eq!(outcome(&mut c, frame), Ok(()));
    assert_eq!(target.pixel((0, 0)), 0x00ff00);
    assert_eq!(target.pixel((size.0 - 1, size.1 - 1)), 0x00ff00);
    c.send(frame.id, "destroy", args![]);
    let second = cap.frame(&mut c, session, &target, size);
    recolor(&mut c, &g, &w, 0xff0000ff);
    assert_eq!(outcome(&mut c, second), Ok(()));
    assert_eq!(target.pixel((5, 5)), 0x0000ff);
}

#[test]
fn toplevel_capture_into_memory_follows_a_resized_window() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let list = c.bind("ext_foreign_toplevel_list_v1", 1);
    let mut w = Window::new(&mut c, &g, 0xff00ff00);
    let handle = ext_handles(&mut c, list, 1)[0];
    let cap = Capture::new(&mut c);
    let toplevels = c.bind("ext_foreign_toplevel_image_capture_source_manager_v1", 1);
    let source = c.send(toplevels, "create_source", args![handle]);
    let mark = c.mark();
    let session = cap.session(&mut c, source, 0);
    let size = buffer_size(&c, mark, session);
    let target = Target::new(&mut c, &cap.shm, size);
    let first = cap.frame(&mut c, session, &target, size);
    assert_eq!(outcome(&mut c, first), Ok(()));
    c.send(first.id, "destroy", args![]);
    let mark = c.mark();
    let _other = Window::new(&mut c, &g, 0xffff0000);
    settle(&mut c, &g, &mut w, mark, 0xff0000ff);
    assert_ne!(w.size, size);
    let stale = cap.frame(&mut c, session, &target, size);
    assert_eq!(outcome(&mut c, stale), Err(reason(&c, "buffer_constraints")));
    c.send(stale.id, "destroy", args![]);
    let resized = buffer_size(&c, mark, session);
    assert_eq!(resized, w.size);
    let target = Target::new(&mut c, &cap.shm, resized);
    let frame = cap.frame(&mut c, session, &target, resized);
    assert_eq!(outcome(&mut c, frame), Ok(()));
    assert_eq!(target.pixel((0, 0)), 0x0000ff);
    assert_eq!(target.pixel((resized.0 - 1, resized.1 - 1)), 0x0000ff);
}

#[test]
fn toplevel_capture_session_stops_when_the_window_closes() {
    let comp = Compositor::with(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let list = c.bind("ext_foreign_toplevel_list_v1", 1);
    let w = Window::new(&mut c, &g, 0xff00ff00);
    let handle = ext_handles(&mut c, list, 1)[0];
    let cap = Capture::new(&mut c);
    let toplevels = c.bind("ext_foreign_toplevel_image_capture_source_manager_v1", 1);
    let source = c.send(toplevels, "create_source", args![handle]);
    let mark = c.mark();
    let session = cap.session(&mut c, source, 0);
    let size = buffer_size(&c, mark, session);
    let target = Target::new(&mut c, &cap.shm, size);
    let first = cap.frame(&mut c, session, &target, size);
    assert_eq!(outcome(&mut c, first), Ok(()));
    c.send(first.id, "destroy", args![]);
    let pending = cap.frame(&mut c, session, &target, size);
    c.send(w.toplevel, "destroy", args![]);
    c.send(w.xdg_surface, "destroy", args![]);
    c.send(w.surface, "destroy", args![]);
    c.wait(|e| e.is(session, "stopped"));
    assert_eq!(outcome(&mut c, pending), Err(reason(&c, "stopped")));
    let again = cap.session(&mut c, source, 0);
    assert!(c.last(again, "stopped").is_some(), "a source for a closed toplevel must stop new sessions");
}

#[test]
fn toplevel_capture_session_stops_when_the_window_closes_while_locked() {
    let comp = Compositor::with(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let list = c.bind("ext_foreign_toplevel_list_v1", 1);
    let w = Window::new(&mut c, &g, 0xff00ff00);
    let handle = ext_handles(&mut c, list, 1)[0];
    let cap = Capture::new(&mut c);
    let toplevels = c.bind("ext_foreign_toplevel_image_capture_source_manager_v1", 1);
    let source = c.send(toplevels, "create_source", args![handle]);
    let session = cap.session(&mut c, source, 0);
    let mut locker = comp.connect();
    let manager = locker.bind("ext_session_lock_manager_v1", 1);
    let lock = locker.send(manager, "lock", args![]);
    locker.wait(|e| e.is(lock, "locked"));
    let mark = c.mark();
    c.send(w.toplevel, "destroy", args![]);
    c.send(w.xdg_surface, "destroy", args![]);
    c.send(w.surface, "destroy", args![]);
    c.ok();
    let stopped = within(&mut c, mark, Duration::from_secs(1), |e| e.is(session, "stopped"));
    assert!(stopped.is_some(), "the session must stop when its toplevel closes, even while the session is locked");
}

#[test]
fn output_capture_session_stops_when_the_output_is_unplugged() {
    let mut comp =
        Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], manual_vblank: true, ..Default::default() });
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = bind_output(&mut c, "HEADLESS-2");
    let source = cap.output_source(&mut c, output);
    let mark = c.mark();
    let session = cap.session(&mut c, source, 0);
    assert_eq!(buffer_size(&c, mark, session), (640, 480));
    let target = Target::new(&mut c, &cap.shm, (640, 480));
    let first = cap.frame(&mut c, session, &target, (640, 480));
    comp.vblank(2);
    assert_eq!(outcome(&mut c, first), Ok(()));
    c.send(first.id, "destroy", args![]);
    let pending = cap.frame(&mut c, session, &target, (640, 480));
    c.ok();
    comp.remove_output(2);
    c.wait(|e| e.is(session, "stopped"));
    assert_eq!(outcome(&mut c, pending), Err(reason(&c, "stopped")));
    let late = cap.session(&mut c, source, 0);
    assert!(c.last(late, "stopped").is_some());
    comp.alive_and_serving();
}

#[test]
fn capture_source_for_a_removed_output_stops_immediately() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let name = *output_globals(&c).iter().max().unwrap();
    comp.remove_output(2);
    let output = bind_global(&mut c, name, "wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let mark = c.mark();
    let session = cap.session(&mut c, source, 0);
    assert_eq!(since(&c, mark, session, "stopped").len(), 1);
    let target = Target::new(&mut c, &cap.shm, (640, 480));
    let frame = cap.frame(&mut c, session, &target, (640, 480));
    assert_eq!(outcome(&mut c, frame), Err(reason(&c, "stopped")));
}

#[test]
fn capture_into_a_wrongly_sized_buffer_fails_with_buffer_constraints() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let small = Target::new(&mut c, &cap.shm, (640, 480));
    let frame = cap.frame(&mut c, session, &small, (640, 480));
    assert_eq!(outcome(&mut c, frame), Err(reason(&c, "buffer_constraints")));
    c.send(frame.id, "destroy", args![]);
    let padded = Target::with_stride(&mut c, &cap.shm, (800, 600), 800 * 4 + 64);
    let frame = cap.frame(&mut c, session, &padded, (800, 600));
    let result = outcome(&mut c, frame);
    assert!(result == Ok(()) || result == Err(reason(&c, "buffer_constraints")));
    c.send(frame.id, "destroy", args![]);
    let good = Target::new(&mut c, &cap.shm, (800, 600));
    let frame = cap.frame(&mut c, session, &good, (800, 600));
    assert_eq!(outcome(&mut c, frame), Ok(()));
}

#[test]
fn capture_session_rejects_unknown_options() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    c.send(cap.manager, "create_session", args![source, 2u32]);
    expect_err(&mut c, cap.manager, "ext_image_copy_capture_manager_v1", "error.invalid_option");
    comp.alive_and_serving();
}

#[test]
fn capture_without_a_buffer_is_a_protocol_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let frame = c.send(session, "create_frame", args![]);
    c.send(frame, "capture", args![]);
    expect_err(&mut c, frame, "ext_image_copy_capture_frame_v1", "error.no_buffer");
    comp.alive_and_serving();
}

#[test]
fn capturing_a_frame_twice_is_a_protocol_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let frame = cap.frame(&mut c, session, &target, (800, 600));
    c.send(frame.id, "capture", args![]);
    expect_err(&mut c, frame.id, "ext_image_copy_capture_frame_v1", "error.already_captured");
    comp.alive_and_serving();
}

#[test]
fn attaching_after_capture_is_a_protocol_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let frame = cap.frame(&mut c, session, &target, (800, 600));
    c.send(frame.id, "attach_buffer", args![target.buffer]);
    expect_err(&mut c, frame.id, "ext_image_copy_capture_frame_v1", "error.already_captured");
    comp.alive_and_serving();
}

#[test]
fn invalid_buffer_damage_is_a_protocol_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let frame = c.send(session, "create_frame", args![]);
    c.send(frame, "damage_buffer", args![0, 0, 0, 10]);
    expect_err(&mut c, frame, "ext_image_copy_capture_frame_v1", "error.invalid_buffer_damage");
    comp.alive_and_serving();
}

#[test]
fn a_second_frame_while_one_exists_is_a_protocol_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    c.send(session, "create_frame", args![]);
    c.send(session, "create_frame", args![]);
    expect_err(&mut c, session, "ext_image_copy_capture_session_v1", "error.duplicate_frame");
    comp.alive_and_serving();
}

#[test]
fn destroying_a_finished_frame_allows_a_new_one() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let frame = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, frame), Ok(()));
    c.send(frame.id, "destroy", args![]);
    c.send(session, "create_frame", args![]);
    c.ok();
}

#[test]
fn client_dying_mid_capture_leaves_capture_working_for_others() {
    let comp = Compositor::new();
    {
        let mut c = comp.connect();
        let cap = Capture::new(&mut c);
        let output = c.bind("wl_output", 4);
        let source = cap.output_source(&mut c, output);
        let session = cap.session(&mut c, source, 1);
        let target = Target::new(&mut c, &cap.shm, (800, 600));
        let first = cap.frame(&mut c, session, &target, (800, 600));
        assert_eq!(outcome(&mut c, first), Ok(()));
        c.send(first.id, "destroy", args![]);
        cap.frame(&mut c, session, &target, (800, 600));
        c.ok();
    }
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _w = Window::new(&mut c, &g, 0xff00ffff);
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let frame = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, frame), Ok(()));
    assert_eq!(target.pixel((20, 20)), 0x00ffff);
    comp.alive_and_serving();
}

#[test]
fn destroying_the_session_fails_its_pending_frame() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let first = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, first), Ok(()));
    c.send(first.id, "destroy", args![]);
    let pending = cap.frame(&mut c, session, &target, (800, 600));
    c.send(session, "destroy", args![]);
    assert_eq!(outcome(&mut c, pending), Err(reason(&c, "stopped")));
    comp.alive_and_serving();
}

#[test]
fn cursor_capture_session_reports_the_cursor() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let _w = Window::new(&mut c, &g, 0xffff0000);
    comp.input(motion(1, 200.0, 200.0));
    c.roundtrip();
    set_green_cursor(&mut c, &g, &seat);
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let mark = c.mark();
    let cursor = c.send(cap.manager, "create_pointer_cursor_session", args![source, seat.pointer]);
    let session = c.send(cursor, "get_capture_session", args![]);
    c.roundtrip();
    comp.input(motion(1, 210.0, 210.0));
    c.roundtrip();
    assert!(
        since(&c, mark, session, "stopped").is_empty(),
        "the cursor session must not stop while the cursor is shown"
    );
    assert_eq!(since(&c, mark, session, "buffer_size").len(), 1, "cursor session must advertise buffer constraints");
    assert!(!since(&c, mark, cursor, "enter").is_empty(), "cursor over the captured output must enter");
    assert!(!since(&c, mark, cursor, "position").is_empty());
}

#[test]
fn a_cursor_session_may_only_create_one_capture_session() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let seat = Seat::new(&mut c);
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let cursor = c.send(cap.manager, "create_pointer_cursor_session", args![source, seat.pointer]);
    c.send(cursor, "get_capture_session", args![]);
    c.send(cursor, "get_capture_session", args![]);
    expect_err(&mut c, cursor, "ext_image_copy_capture_cursor_session_v1", "error.duplicate_session");
    comp.alive_and_serving();
}

#[test]
fn output_power_reports_and_switches_the_mode() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, 0xffff0000);
    let manager = c.bind("zwlr_output_power_manager_v1", 1);
    let output = c.bind("wl_output", 4);
    let control = c.send(manager, "get_output_power", args![output]);
    let other = c.send(manager, "get_output_power", args![output]);
    assert_eq!(c.wait(|e| e.is(control, "mode")).uint(0), mode(&c, "on"));
    let mark = c.mark();
    let off = mode(&c, "off");
    c.send(control, "set_mode", args![off]);
    c.wait(|e| e.is(control, "mode") && e.uint(0) == off);
    c.roundtrip();
    assert_eq!(since(&c, mark, other, "mode").last().map(|e| e.uint(0)), Some(off));
    let presented = comp.presented();
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    c.roundtrip();
    let mark = c.mark();
    assert!(within(&mut c, mark, Duration::from_millis(100), |e| e.is(frame, "done")).is_none());
    assert_eq!(comp.presented(), presented, "a powered-off output must not present");
    let on = mode(&c, "on");
    c.send(other, "set_mode", args![on]);
    c.wait(|e| e.is(control, "mode") && e.uint(0) == on);
    c.wait(|e| e.is(frame, "done"));
}

#[test]
fn output_power_rejects_unknown_modes() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let manager = c.bind("zwlr_output_power_manager_v1", 1);
    let output = c.bind("wl_output", 4);
    let control = c.send(manager, "get_output_power", args![output]);
    c.send(control, "set_mode", args![7u32]);
    expect_err(&mut c, control, "zwlr_output_power_v1", "error.invalid_mode");
    comp.alive_and_serving();
}

#[test]
fn output_power_fails_when_the_output_goes_away() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let manager = c.bind("zwlr_output_power_manager_v1", 1);
    let name = *output_globals(&c).iter().max().unwrap();
    let output = bind_global(&mut c, name, "wl_output", 4);
    let control = c.send(manager, "get_output_power", args![output]);
    c.wait(|e| e.is(control, "mode"));
    comp.remove_output(2);
    c.wait(|e| e.is(control, "failed"));
    let late = c.send(manager, "get_output_power", args![output]);
    c.wait(|e| e.is(late, "failed"));
    c.send(control, "set_mode", args![0u32]);
    c.ok();
}

#[test]
fn capture_of_a_powered_off_output_keeps_delivering_frames() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, 0xffff0000);
    let manager = c.bind("zwlr_output_power_manager_v1", 1);
    let output = c.bind("wl_output", 4);
    let control = c.send(manager, "get_output_power", args![output]);
    c.send(control, "set_mode", args![0u32]);
    c.wait(|e| e.is(control, "mode") && e.uint(0) == 0);
    let cap = Capture::new(&mut c);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let first = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, first), Ok(()));
    assert_eq!(target.pixel((10, 10)), 0xff0000);
    c.send(first.id, "destroy", args![]);
    let mark = c.mark();
    let second = cap.frame(&mut c, session, &target, (800, 600));
    let buffer = g.shm.buffer(&mut c, w.size, 0xff0000ff);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, w.size.0, w.size.1]);
    c.send(w.surface, "commit", args![]);
    c.ok();
    let done = within(&mut c, mark, Duration::from_secs(2), |e| {
        e.obj == second.id && (e.name == "ready" || e.name == "failed")
    });
    assert!(done.is_some(), "second capture of a powered-off output never completed");
    assert_eq!(outcome(&mut c, second), Ok(()));
    assert_eq!(target.pixel((10, 10)), 0x0000ff);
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

#[test]
fn gamma_control_is_exclusive_and_released_on_destroy() {
    let comp = Compositor::new();
    let mut a = comp.connect();
    let manager = a.bind("zwlr_gamma_control_manager_v1", 1);
    let output = a.bind("wl_output", 4);
    let control = a.send(manager, "get_gamma_control", args![output]);
    assert_eq!(a.wait(|e| e.is(control, "gamma_size") || e.is(control, "failed")).name, "gamma_size");
    assert_eq!(a.last(control, "gamma_size").unwrap().uint(0), 256);
    a.send(control, "set_gamma", args![memfd(256 * 6, |_| 0x8000_8000)]);
    a.ok();
    let mut b = comp.connect();
    let manager_b = b.bind("zwlr_gamma_control_manager_v1", 1);
    let output_b = b.bind("wl_output", 4);
    let denied = b.send(manager_b, "get_gamma_control", args![output_b]);
    assert_eq!(b.wait(|e| e.is(denied, "gamma_size") || e.is(denied, "failed")).name, "failed");
    a.send(control, "destroy", args![]);
    a.ok();
    let granted = b.send(manager_b, "get_gamma_control", args![output_b]);
    assert_eq!(b.wait(|e| e.is(granted, "gamma_size") || e.is(granted, "failed")).name, "gamma_size");
}

#[test]
fn gamma_control_is_released_when_its_client_dies() {
    let comp = Compositor::new();
    {
        let mut a = comp.connect();
        let manager = a.bind("zwlr_gamma_control_manager_v1", 1);
        let output = a.bind("wl_output", 4);
        let control = a.send(manager, "get_gamma_control", args![output]);
        a.wait(|e| e.is(control, "gamma_size"));
        a.send(control, "set_gamma", args![memfd(256 * 6, |_| 0)]);
        a.ok();
    }
    let mut b = comp.connect();
    let manager = b.bind("zwlr_gamma_control_manager_v1", 1);
    let output = b.bind("wl_output", 4);
    acquire_gamma(&mut b, manager, output);
    comp.alive_and_serving();
}

#[test]
fn gamma_control_fails_when_the_output_goes_away() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let manager = c.bind("zwlr_gamma_control_manager_v1", 1);
    let output = bind_output(&mut c, "HEADLESS-2");
    let control = c.send(manager, "get_gamma_control", args![output]);
    c.wait(|e| e.is(control, "gamma_size"));
    comp.remove_output(2);
    c.wait(|e| e.is(control, "failed"));
    c.send(control, "set_gamma", args![memfd(256 * 6, |_| 0)]);
    c.ok();
    let late = c.send(manager, "get_gamma_control", args![output]);
    c.wait(|e| e.is(late, "failed"));
}

#[test]
fn gamma_table_that_is_too_small_is_a_protocol_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let manager = c.bind("zwlr_gamma_control_manager_v1", 1);
    let output = c.bind("wl_output", 4);
    let control = c.send(manager, "get_gamma_control", args![output]);
    c.wait(|e| e.is(control, "gamma_size"));
    c.send(control, "set_gamma", args![memfd(256 * 2, |_| 0)]);
    expect_err(&mut c, control, "zwlr_gamma_control_v1", "error.invalid_gamma");
    let mut d = comp.connect();
    let manager = d.bind("zwlr_gamma_control_manager_v1", 1);
    let output = d.bind("wl_output", 4);
    acquire_gamma(&mut d, manager, output);
    comp.alive_and_serving();
}

#[test]
fn gamma_table_size_must_match_exactly_and_pipes_are_not_fatal() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let manager = c.bind("zwlr_gamma_control_manager_v1", 1);
    let output = c.bind("wl_output", 4);
    let control = c.send(manager, "get_gamma_control", args![output]);
    c.wait(|e| e.is(control, "gamma_size"));
    let (read, mut write) = std::io::pipe().unwrap();
    std::io::Write::write_all(&mut write, &[0x80u8; 256 * 6]).unwrap();
    drop(write);
    c.send(control, "set_gamma", args![OwnedFd::from(read)]);
    assert!(c.try_roundtrip(), "a pipe holding a valid gamma table caused {:?}", c.error);
    c.send(control, "destroy", args![]);
    c.ok();
    let mut d = comp.connect();
    let manager = d.bind("zwlr_gamma_control_manager_v1", 1);
    let output = d.bind("wl_output", 4);
    let control = d.send(manager, "get_gamma_control", args![output]);
    d.wait(|e| e.is(control, "gamma_size"));
    d.send(control, "set_gamma", args![memfd(256 * 6 + 4096, |_| 0)]);
    expect_err(&mut d, control, "zwlr_gamma_control_v1", "error.invalid_gamma");
    comp.alive_and_serving();
}

#[test]
fn output_manager_describes_heads_and_modes() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let list = heads.heads(&c);
    assert_eq!(list.len(), 1);
    let head = list[0];
    assert_eq!(c.last(head, "name").unwrap().str(0), Some("HEADLESS-1"));
    assert!(c.last(head, "description").is_some());
    assert_eq!(c.last(head, "enabled").unwrap().int(0), 1);
    let modes = heads.modes(&c, head);
    assert_eq!(modes.len(), 1);
    let (m, size) = modes[0];
    assert_eq!(size, (800, 600));
    assert_eq!(c.last(m, "refresh").unwrap().int(0), 60_000);
    assert_eq!(c.count(m, "preferred"), 1);
    assert_eq!(c.last(head, "current_mode").unwrap().obj(0), Some(m));
    let position = c.last(head, "position").unwrap();
    assert_eq!((position.int(0), position.int(1)), (0, 0));
    assert_eq!(c.last(head, "transform").unwrap().int(0), 0);
    assert_eq!(c.last(head, "scale").unwrap().fixed(0), 1.0);
    assert_eq!(c.last(head, "make").unwrap().str(0), Some("getaway"));
    assert_eq!(c.last(head, "model").unwrap().str(0), Some("headless"));
    assert!(c.last(head, "adaptive_sync").is_some());
}

#[test]
fn output_manager_announces_new_heads_with_a_new_serial() {
    let mut comp = Compositor::new();
    let mut c = comp.connect();
    let mut heads = Heads::bind(&mut c);
    let old = heads.serial;
    comp.add_output(2, (640, 480));
    assert_ne!(heads.next(&mut c), old);
    assert_eq!(heads.heads(&c).len(), 2);
    let head = heads.head(&c, "HEADLESS-2");
    let position = c.last(head, "position").unwrap();
    assert_eq!((position.int(0), position.int(1)), (800, 0));
}

#[test]
fn removed_output_finishes_its_head_and_modes() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let mut heads = Heads::bind(&mut c);
    let head = heads.head(&c, "HEADLESS-2");
    let modes = heads.modes(&c, head);
    comp.remove_output(2);
    heads.next(&mut c);
    assert_eq!(c.count(head, "finished"), 1);
    for (m, _) in modes {
        assert_eq!(c.count(m, "finished"), 1);
    }
    assert_eq!(heads.heads(&c).len(), 1);
}

#[test]
fn configuration_with_a_stale_serial_is_cancelled() {
    let mut comp = Compositor::new();
    let mut c = comp.connect();
    let mut heads = Heads::bind(&mut c);
    let config = heads.config(&mut c);
    heads.enable_all(&mut c, config);
    comp.add_output(2, (640, 480));
    heads.next(&mut c);
    c.send(config, "apply", args![]);
    assert_eq!(Heads::result(&mut c, config), "cancelled");
    let config = heads.config(&mut c);
    heads.enable_all(&mut c, config);
    c.send(config, "apply", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
}

#[test]
fn test_validates_without_applying_and_apply_changes_the_layout() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let output = c.bind("wl_output", 4);
    let mut heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let config = heads.config(&mut c);
    let configured = c.send(config, "enable_head", args![head]);
    c.send(configured, "set_position", args![100, 50]);
    c.send(config, "test", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
    let mark = c.mark();
    c.roundtrip();
    assert!(since(&c, mark, head, "position").is_empty(), "test must not change the head");
    let config = heads.config(&mut c);
    let configured = c.send(config, "enable_head", args![head]);
    c.send(configured, "set_position", args![100, 50]);
    let mark = c.mark();
    c.send(config, "apply", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
    heads.next(&mut c);
    let position = c.last(head, "position").unwrap();
    assert_eq!((position.int(0), position.int(1)), (100, 50));
    expect_since(&mut c, mark, "moved geometry", |e| e.is(output, "geometry") && e.int(0) == 100 && e.int(1) == 50);
}

#[test]
fn apply_sets_scale_and_transform_and_wl_output_follows() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let output = c.bind("wl_output", 4);
    let xdg = c.bind("zxdg_output_manager_v1", 3);
    let xdg_output = c.send(xdg, "get_xdg_output", args![output]);
    let mut heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let config = heads.config(&mut c);
    let configured = c.send(config, "enable_head", args![head]);
    c.send(configured, "set_scale", args![2.0]);
    c.send(configured, "set_transform", args![1]);
    let mark = c.mark();
    c.send(config, "apply", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
    heads.next(&mut c);
    assert_eq!(c.last(head, "scale").unwrap().fixed(0), 2.0);
    assert_eq!(c.last(head, "transform").unwrap().int(0), 1);
    expect_since(&mut c, mark, "wl_output.scale 2", |e| e.is(output, "scale") && e.int(0) == 2);
    expect_since(&mut c, mark, "wl_output.done", |e| e.is(output, "done"));
    assert_eq!(c.last(output, "geometry").unwrap().int(7), 1);
    let size = c.last(xdg_output, "logical_size").unwrap();
    assert_eq!((size.int(0), size.int(1)), (300, 400));
}

#[test]
fn apply_accepts_flipped_transforms() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let output = c.bind("wl_output", 4);
    let mut heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    for t in 4..8 {
        let config = heads.config(&mut c);
        let configured = c.send(config, "enable_head", args![head]);
        c.send(configured, "set_transform", args![t]);
        c.send(config, "apply", args![]);
        assert_eq!(Heads::result(&mut c, config), "succeeded", "transform {t}");
        heads.next(&mut c);
        assert_eq!(c.last(head, "transform").unwrap().int(0), t);
        assert_eq!(c.last(output, "geometry").unwrap().int(7), t);
    }
}

#[test]
fn apply_switches_to_another_listed_mode() {
    let comp = Compositor::new();
    change(&comp, two_mode_info());
    let mut c = comp.connect();
    let output = c.bind("wl_output", 4);
    let mut heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let modes = heads.modes(&c, head);
    assert_eq!(modes.len(), 2);
    let (big, _) = *modes.iter().find(|m| m.1 == (1024, 768)).unwrap();
    let config = heads.config(&mut c);
    let configured = c.send(config, "enable_head", args![head]);
    c.send(configured, "set_mode", args![big]);
    let mark = c.mark();
    c.send(config, "apply", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
    expect_since(&mut c, mark, "current_mode", |e| e.is(head, "current_mode") && e.obj(0) == Some(big));
    heads.next(&mut c);
    expect_since(&mut c, mark, "1024x768 mode", |e| e.is(output, "mode") && e.int(1) == 1024 && e.int(2) == 768);
}

#[test]
fn modes_that_disappear_are_finished() {
    let comp = Compositor::new();
    change(&comp, two_mode_info());
    let mut c = comp.connect();
    let mut heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let modes = heads.modes(&c, head);
    let (big, _) = *modes.iter().find(|m| m.1 == (1024, 768)).unwrap();
    let (small, _) = *modes.iter().find(|m| m.1 == (800, 600)).unwrap();
    change(&comp, output_info(1, (800, 600)));
    heads.next(&mut c);
    assert_eq!(c.count(big, "finished"), 1);
    assert_eq!(c.count(small, "finished"), 0);
    assert_eq!(c.count(head, "finished"), 0);
}

#[test]
fn set_mode_with_a_just_finished_mode_leads_to_cancelled() {
    let comp = Compositor::new();
    change(&comp, two_mode_info());
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let (big, _) = *heads.modes(&c, head).iter().find(|m| m.1 == (1024, 768)).unwrap();
    let config = heads.config(&mut c);
    let configured = c.send(config, "enable_head", args![head]);
    c.ok();
    change(&comp, output_info(1, (800, 600)));
    c.send(configured, "set_mode", args![big]);
    c.send(config, "apply", args![]);
    let result = c.try_wait(|e| e.is(config, "succeeded") || e.is(config, "failed") || e.is(config, "cancelled"));
    assert!(result.is_some(), "racing a mode removal must not be fatal: {:?}", c.error);
    assert_eq!(c.events[result.unwrap()].name, "cancelled");
}

#[test]
fn custom_modes_are_accepted_by_a_backend_that_supports_them() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let config = heads.config(&mut c);
    let configured = c.send(config, "enable_head", args![head]);
    c.send(configured, "set_custom_mode", args![1024, 768, 0]);
    c.send(config, "test", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded", "the headless backend accepts any mode");
}

#[test]
fn configuration_requests_after_apply_are_already_used_errors() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let config = heads.config(&mut c);
    heads.enable_all(&mut c, config);
    c.send(config, "apply", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
    c.send(config, "enable_head", args![head]);
    expect_err(&mut c, config, "zwlr_output_configuration_v1", "error.already_used");
    comp.alive_and_serving();
}

#[test]
fn applying_twice_is_an_already_used_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let config = heads.config(&mut c);
    heads.enable_all(&mut c, config);
    c.send(config, "apply", args![]);
    c.send(config, "apply", args![]);
    expect_err(&mut c, config, "zwlr_output_configuration_v1", "error.already_used");
    comp.alive_and_serving();
}

#[test]
fn applying_with_an_unconfigured_head_is_an_error() {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let head = heads.head(&c, "HEADLESS-1");
    let config = heads.config(&mut c);
    c.send(config, "enable_head", args![head]);
    c.send(config, "apply", args![]);
    expect_err(&mut c, config, "zwlr_output_configuration_v1", "error.unconfigured_head");
    comp.alive_and_serving();
}

#[test]
fn configuring_a_head_twice_is_an_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let config = heads.config(&mut c);
    c.send(config, "enable_head", args![head]);
    c.send(config, "disable_head", args![head]);
    expect_err(&mut c, config, "zwlr_output_configuration_v1", "error.already_configured_head");
    comp.alive_and_serving();
}

fn head_error(request: &str, args: Vec<Value>, twice: bool, code: &str) {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let head = heads.head(&c, "HEADLESS-1");
    let other = heads.head(&c, "HEADLESS-2");
    let foreign_mode = heads.modes(&c, other)[0].0;
    let config = heads.config(&mut c);
    let configured = c.send(config, "enable_head", args![head]);
    let args = if request == "set_mode" { args![foreign_mode] } else { args };
    if twice {
        let again: Vec<Value> = args.iter().map(clone_value).collect();
        c.send(configured, request, again);
    }
    c.send(configured, request, args);
    expect_err(&mut c, configured, "zwlr_output_configuration_head_v1", code);
    comp.alive_and_serving();
}

fn clone_value(v: &Value) -> Value {
    match v {
        Value::Int(i) => Value::Int(*i),
        Value::Uint(u) => Value::Uint(*u),
        Value::Fixed(f) => Value::Fixed(*f),
        Value::Obj(o) => Value::Obj(*o),
        other => panic!("cannot clone {other:?}"),
    }
}

#[test]
fn head_configuration_rejects_invalid_values() {
    head_error("set_mode", args![], false, "error.invalid_mode");
    head_error("set_custom_mode", args![0, 600, 0], false, "error.invalid_custom_mode");
    head_error("set_transform", args![8], false, "error.invalid_transform");
    head_error("set_scale", args![0.0], false, "error.invalid_scale");
    head_error("set_scale", args![0.01], false, "error.invalid_scale");
    head_error("set_scale", args![1000.0], false, "error.invalid_scale");
    head_error("set_adaptive_sync", args![2u32], false, "error.invalid_adaptive_sync_state");
}

#[test]
fn head_configuration_rejects_properties_set_twice() {
    head_error("set_position", args![1, 2], true, "error.already_set");
    head_error("set_scale", args![1.5], true, "error.already_set");
    head_error("set_transform", args![1], true, "error.already_set");
    head_error("set_custom_mode", args![800, 600, 0], true, "error.already_set");
}

#[test]
fn disabling_a_head_removes_its_wl_output_and_stops_capture() {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = bind_output(&mut c, "HEADLESS-2");
    let name = output_globals(&c).into_iter().max().unwrap();
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let mut heads = Heads::bind(&mut c);
    let first = heads.head(&c, "HEADLESS-1");
    let second = heads.head(&c, "HEADLESS-2");
    let config = heads.config(&mut c);
    c.send(config, "enable_head", args![first]);
    c.send(config, "disable_head", args![second]);
    let mark = c.mark();
    c.send(config, "apply", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
    heads.next(&mut c);
    assert_eq!(c.last(second, "enabled").unwrap().int(0), 0);
    let registry = c.registry;
    expect_since(&mut c, mark, "global_remove", |e| e.is(registry, "global_remove") && e.uint(0) == name);
    expect_since(&mut c, mark, "stopped", |e| e.is(session, "stopped"));
    let config = heads.config(&mut c);
    heads.enable_all(&mut c, config);
    let mark = c.mark();
    c.send(config, "apply", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
    heads.next(&mut c);
    assert_eq!(c.last(second, "enabled").unwrap().int(0), 1);
    expect_since(&mut c, mark, "wl_output global", |e| e.is(registry, "global") && e.str(1) == Some("wl_output"));
}

#[test]
fn client_dying_mid_configuration_leaves_no_stale_state() {
    let comp = Compositor::new();
    {
        let mut c = comp.connect();
        let heads = Heads::bind(&mut c);
        let head = heads.heads(&c)[0];
        let config = heads.config(&mut c);
        let configured = c.send(config, "enable_head", args![head]);
        c.send(configured, "set_position", args![500, 500]);
        c.send(configured, "set_scale", args![3.0]);
        c.ok();
    }
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let position = c.last(head, "position").unwrap();
    assert_eq!((position.int(0), position.int(1)), (0, 0));
    assert_eq!(c.last(head, "scale").unwrap().fixed(0), 1.0);
    let config = heads.config(&mut c);
    heads.enable_all(&mut c, config);
    c.send(config, "apply", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
    comp.alive_and_serving();
}

#[test]
fn destroying_a_configuration_mid_way_keeps_its_heads_usable() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    let head = heads.heads(&c)[0];
    let config = heads.config(&mut c);
    let configured = c.send(config, "enable_head", args![head]);
    c.send(config, "destroy", args![]);
    c.send(configured, "set_position", args![10, 10]);
    c.ok();
    let config = heads.config(&mut c);
    heads.enable_all(&mut c, config);
    c.send(config, "test", args![]);
    assert_eq!(Heads::result(&mut c, config), "succeeded");
}

#[test]
fn output_manager_stop_finishes_the_manager() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let heads = Heads::bind(&mut c);
    c.send(heads.manager, "stop", args![]);
    c.wait(|e| e.is(heads.manager, "finished"));
    c.ok();
}

#[test]
fn ext_foreign_toplevel_list_tracks_windows() {
    let comp = Compositor::with(Options::default());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let list = c.bind("ext_foreign_toplevel_list_v1", 1);
    let w = titled_window(&mut c, &g, "first", 0xff000000);
    let handle = ext_handles(&mut c, list, 1)[0];
    assert_eq!(c.last(handle, "title").unwrap().str(0), Some("first"));
    assert_eq!(c.last(handle, "app_id").unwrap().str(0), Some("org.example.test"));
    let identifier = c.last(handle, "identifier").unwrap().str(0).unwrap().to_owned();
    assert!(!identifier.is_empty());
    c.send(w.toplevel, "set_title", args!["second"]);
    c.send(w.surface, "commit", args![]);
    c.wait(|e| e.is(handle, "title") && e.str(0) == Some("second"));
    c.wait(|e| e.is(handle, "done"));
    c.send(w.toplevel, "destroy", args![]);
    c.wait(|e| e.is(handle, "closed"));
    let other = titled_window(&mut c, &g, "other", 0xff000000);
    let handles = ext_handles(&mut c, list, 2);
    let new = *handles.iter().find(|&&h| h != handle).unwrap();
    assert_ne!(c.last(new, "identifier").unwrap().str(0), Some(identifier.as_str()), "identifiers must not be reused");
    let _ = other;
}

#[test]
fn ext_foreign_toplevel_list_announces_existing_windows_to_late_binders() {
    let comp = Compositor::new();
    let mut a = comp.connect();
    let g = Globals::new(&mut a);
    let _w = titled_window(&mut a, &g, "existing", 0xff000000);
    let mut b = comp.connect();
    let list = b.bind("ext_foreign_toplevel_list_v1", 1);
    let handle = ext_handles(&mut b, list, 1)[0];
    assert_eq!(b.last(handle, "title").unwrap().str(0), Some("existing"));
}

#[test]
fn ext_foreign_toplevel_list_stop_sends_finished_and_nothing_more() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let list = c.bind("ext_foreign_toplevel_list_v1", 1);
    c.send(list, "stop", args![]);
    c.wait(|e| e.is(list, "finished"));
    let mark = c.mark();
    let _w = titled_window(&mut c, &g, "late", 0xff000000);
    c.roundtrip();
    assert!(since(&c, mark, list, "toplevel").is_empty());
}

fn workspaces(c: &Client, manager: Id) -> Vec<(Id, String)> {
    let all = c.find(manager, "workspace").into_iter().filter_map(|e| e.obj(0));
    let live = all.filter(|&w| c.count(w, "removed") == 0);
    live.map(|w| (w, c.last(w, "name").and_then(|e| e.str(0)).unwrap_or_default().to_owned())).collect()
}

fn workspace_state(c: &Client, workspace: Id) -> u32 {
    c.last(workspace, "state").map_or(0, |e| e.uint(0))
}

#[test]
fn ext_workspace_describes_groups_and_workspaces() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let output = c.bind("wl_output", 4);
    c.roundtrip();
    let manager = c.bind("ext_workspace_manager_v1", 1);
    c.wait(|e| e.is(manager, "done"));
    let groups: Vec<Id> = c.find(manager, "workspace_group").iter().filter_map(|e| e.obj(0)).collect();
    assert_eq!(groups.len(), 1);
    assert_eq!(c.last(groups[0], "output_enter").unwrap().obj(0), Some(output));
    let list = workspaces(&c, manager);
    assert!(!list.is_empty());
    let active = c.value("ext_workspace_handle_v1", "state.active");
    let shown: Vec<&(Id, String)> = list.iter().filter(|w| workspace_state(&c, w.0) & active != 0).collect();
    assert_eq!(shown.len(), 1, "exactly one workspace is active on the only output");
    let entered = c.find(groups[0], "workspace_enter").iter().filter_map(|e| e.obj(0)).collect::<Vec<_>>();
    assert!(entered.contains(&shown[0].0));
    for (w, name) in &list {
        assert!(c.last(*w, "id").is_some());
        assert!(!name.is_empty());
    }
}

#[test]
fn ext_workspace_gives_each_output_a_group_with_an_active_workspace() {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let manager = c.bind("ext_workspace_manager_v1", 1);
    c.wait(|e| e.is(manager, "done"));
    let active = c.value("ext_workspace_handle_v1", "state.active");
    let groups: Vec<Id> = c.find(manager, "workspace_group").iter().filter_map(|e| e.obj(0)).collect();
    assert_eq!(groups.len(), 2);
    let mut seen = vec![];
    for group in groups {
        let entered: Vec<Id> = c.find(group, "workspace_enter").iter().filter_map(|e| e.obj(0)).collect();
        let shown: Vec<Id> = entered.into_iter().filter(|&w| workspace_state(&c, w) & active != 0).collect();
        assert_eq!(shown.len(), 1, "group {group:?} must show exactly one active workspace");
        seen.push(shown[0]);
    }
    assert_ne!(seen[0], seen[1]);
    c.send(seen[0], "activate", args![]);
    c.send(manager, "commit", args![]);
    c.ok();
    assert_ne!(workspace_state(&c, seen[0]) & active, 0);
}

#[test]
fn ext_workspace_sends_done_even_without_any_group_or_workspace() {
    let comp = Compositor::with(Options { outputs: vec![], ..Default::default() });
    let mut c = comp.connect();
    let mark = c.mark();
    let manager = c.bind("ext_workspace_manager_v1", 1);
    c.roundtrip();
    let found = since(&c, mark, manager, "workspace_group").len() + since(&c, mark, manager, "workspace").len();
    assert_eq!(found, 0, "precondition: no groups or workspaces without outputs");
    assert_eq!(since(&c, mark, manager, "done").len(), 1, "the initial state must end with done");
}

#[test]
fn ext_workspace_group_follows_output_hotplug() {
    let mut comp = Compositor::new();
    let mut c = comp.connect();
    let manager = c.bind("ext_workspace_manager_v1", 1);
    c.wait(|e| e.is(manager, "done"));
    let mark = c.mark();
    comp.add_output(2, (640, 480));
    c.wait(|e| e.is(manager, "done"));
    let added: Vec<Id> = since(&c, mark, manager, "workspace_group").iter().filter_map(|e| e.obj(0)).collect();
    assert_eq!(added.len(), 1);
    comp.remove_output(2);
    c.wait(|e| e.is(added[0], "removed"));
    c.wait(|e| e.is(manager, "done"));
}

#[test]
fn ext_workspace_stop_sends_finished() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let manager = c.bind("ext_workspace_manager_v1", 1);
    c.send(manager, "stop", args![]);
    c.wait(|e| e.is(manager, "finished"));
    c.ok();
}

fn workspace_named(c: &mut Client, manager: Id, name: &str) -> Id {
    loop {
        if let Some((workspace, _)) = workspaces(c, manager).into_iter().find(|w| w.1 == name) {
            return workspace;
        }
        c.wait(|e| e.is(manager, "done"));
    }
}

fn workspace_source(c: &mut Client, name: &str) -> Id {
    let manager = c.bind("ext_workspace_manager_v1", 1);
    let workspace = workspace_named(c, manager, name);
    let sources = c.bind("blit_workspace_image_capture_source_manager_v1", 1);
    c.send(sources, "create_source", args![workspace])
}

fn logo_digit(comp: &Compositor, digit: u32) {
    let code = digit + 1;
    comp.inputs(vec![key(125, true), key(code, true), key(code, false), key(125, false)]);
}

#[test]
fn a_workspace_freezes_while_hidden_and_resumes_when_shown() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, 0xffff0000);
    let source = workspace_source(&mut c, "1");
    let cap = Capture::new(&mut c);
    let mark = c.mark();
    let session = cap.session(&mut c, source, 0);
    let size = buffer_size(&c, mark, session);
    assert_eq!(size, (800, 600));
    let target = Target::new(&mut c, &cap.shm, size);
    let first = cap.frame(&mut c, session, &target, size);
    assert_eq!(outcome(&mut c, first), Ok(()));
    assert_eq!(target.pixel((10, 10)), 0xff0000);
    c.send(first.id, "destroy", args![]);
    logo_digit(&comp, 2);
    c.roundtrip();
    let mark = c.mark();
    let second = cap.frame(&mut c, session, &target, size);
    assert!(within(&mut c, mark, Duration::from_millis(300), |e| e.obj == second.id).is_none(), "frozen while hidden");
    logo_digit(&comp, 1);
    recolor(&mut c, &g, &w, 0xff0000ff);
    assert_eq!(outcome(&mut c, second), Ok(()));
    assert_eq!(target.pixel((10, 10)), 0x0000ff);
}

#[test]
fn an_empty_workspace_stays_capturable_while_hidden_and_can_be_filled() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _w = Window::new(&mut c, &g, 0xffff0000);
    logo_digit(&comp, 2);
    let source = workspace_source(&mut c, "2");
    let cap = Capture::new(&mut c);
    let mark = c.mark();
    let session = cap.session(&mut c, source, 0);
    let size = buffer_size(&c, mark, session);
    let target = Target::new(&mut c, &cap.shm, size);
    let first = cap.frame(&mut c, session, &target, size);
    assert_eq!(outcome(&mut c, first), Ok(()));
    assert_ne!(target.pixel((10, 10)), 0xff0000);
    c.send(first.id, "destroy", args![]);
    logo_digit(&comp, 1);
    c.roundtrip();
    let mark = c.mark();
    let second = cap.frame(&mut c, session, &target, size);
    let idle = within(&mut c, mark, Duration::from_millis(300), |e| e.obj == second.id || e.is(session, "stopped"));
    assert!(idle.is_none(), "an empty hidden workspace freezes instead of stopping");
    logo_digit(&comp, 2);
    let _filled = Window::new(&mut c, &g, 0xff00ff00);
    assert_eq!(outcome(&mut c, second), Ok(()));
    assert_eq!(target.pixel((10, 10)), 0x00ff00);
}

#[test]
fn the_window_list_only_lists_windows() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let list = c.bind("ext_foreign_toplevel_list_v1", 1);
    let _w = Window::new(&mut c, &g, 0xffff0000);
    ext_handles(&mut c, list, 1);
    c.roundtrip();
    assert_eq!(c.find(list, "toplevel").len(), 1);
}

#[test]
fn capture_sessions_survive_a_gpu_reset() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let cap = Capture::new(&mut c);
    let output = c.bind("wl_output", 4);
    let source = cap.output_source(&mut c, output);
    let session = cap.session(&mut c, source, 0);
    let target = Target::new(&mut c, &cap.shm, (800, 600));
    let g = Globals::new(&mut c);
    for _ in 0..3 {
        let _w = Window::new(&mut c, &g, 0xff0000ff);
        let frame = cap.frame(&mut c, session, &target, (800, 600));
        comp.inject(kms::Event::GpuLost);
        let _ = outcome(&mut c, frame);
        c.send(frame.id, "destroy", args![]);
        let _w = Window::new(&mut c, &g, 0xffff0000);
        let frame = cap.frame(&mut c, session, &target, (800, 600));
        assert_eq!(outcome(&mut c, frame), Ok(()));
        c.send(frame.id, "destroy", args![]);
    }
    assert_eq!(target.pixel((790, 590)), 0xff0000);
    comp.inject(kms::Event::GpuLost);
    let frame = cap.frame(&mut c, session, &target, (800, 600));
    assert_eq!(outcome(&mut c, frame), Ok(()), "a retry does not wait for the content to change");
}
