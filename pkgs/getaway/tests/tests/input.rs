use backend::{Gesture, GestureKind, Leds, Scroll, ScrollAxis};
use getaway_tests::*;
use std::{fs::File, os::unix::fs::FileExt, time::Duration};

const LEFT: (f64, f64) = (200.0, 300.0);
const RIGHT: (f64, f64) = (600.0, 300.0);
const KEY_B: u32 = 48;

struct App {
    c: Client,
    g: Globals,
    seat: Seat,
    w: Window,
}

impl App {
    fn new(comp: &Compositor, color: u32) -> App {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let seat = Seat::new(&mut c);
        let w = Window::new(&mut c, &g, color);
        c.ok();
        App { c, g, seat, w }
    }
}

fn two(comp: &Compositor) -> (App, App) {
    let mut a = App::new(comp, 0xff0000ff);
    let mut b = App::new(comp, 0xff00ff00);
    a.c.ok();
    b.c.ok();
    (a, b)
}

fn at(comp: &Compositor, (x, y): (f64, f64)) {
    comp.input(motion(1, x, y));
}

fn sync(apps: &mut [&mut Client]) {
    for c in apps {
        c.ok();
    }
}

fn of(c: &Client, obj: Id, from: usize) -> Vec<&Event> {
    c.since(from).iter().filter(|e| e.obj == obj).collect()
}

fn names(events: &[&Event]) -> Vec<&'static str> {
    events.iter().map(|e| e.name).collect()
}

fn assert_framed(c: &Client, pointer: Id, from: usize) {
    let events = of(c, pointer, from);
    let mut group: Vec<&str> = vec![];
    for e in &events {
        if e.name == "frame" {
            let warp = group.contains(&"warp");
            assert!(
                !(warp && (group.contains(&"enter") || group.contains(&"motion"))),
                "warp grouped with motion: {events:?}"
            );
            group.clear();
        } else {
            group.push(e.name);
        }
    }
    assert!(group.is_empty(), "pointer events without a closing frame: {group:?} in {events:?}");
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

fn local(e: &Event) -> (f64, f64) {
    match e.name {
        "enter" => (e.fixed(2), e.fixed(3)),
        "motion" => (e.fixed(1), e.fixed(2)),
        "warp" => (e.fixed(0), e.fixed(1)),
        _ => panic!("{e:?} has no position"),
    }
}

fn last_position(c: &Client, pointer: Id) -> (f64, f64) {
    let e = c.events.iter().rev().find(|e| e.obj == pointer && matches!(e.name, "enter" | "motion" | "warp"));
    local(e.expect("pointer has a position"))
}

fn region(c: &mut Client, g: &Globals, rects: &[(i32, i32, i32, i32)]) -> Id {
    let r = c.send(g.compositor, "create_region", args![]);
    for &(x, y, w, h) in rects {
        c.send(r, "add", args![x, y, w, h]);
    }
    r
}

fn wheel(value: f64, value120: i32) -> InputEvent {
    InputEvent::Scroll(Scroll {
        source: Scroll::WHEEL,
        axes: [Some(ScrollAxis { value, value120, inverted: false }), None],
    })
}

fn read_fd(fd: std::os::fd::BorrowedFd, size: usize) -> Vec<u8> {
    let mut text = vec![0; size];
    File::from(fd.try_clone_to_owned().unwrap()).read_exact_at(&mut text, 0).unwrap();
    text
}

fn wait_for(c: &mut Client, obj: Id, name: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while c.count(obj, name) == 0 {
        assert!(std::time::Instant::now() < deadline, "no {name} on {obj:?}");
        c.read(Some(Duration::from_millis(20)));
        c.ok();
    }
}

#[test]
fn pointer_enter_motion_and_leave_follow_the_hovered_surface() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let (ma, mb) = (a.c.mark(), b.c.mark());
    at(&comp, (100.0, 120.0));
    at(&comp, (110.0, 130.0));
    at(&comp, (700.0, 50.0));
    sync(&mut [&mut a.c, &mut b.c]);
    let ea = of(&a.c, a.seat.pointer, ma);
    let enter = ea.iter().find(|e| e.name == "enter").expect("A entered");
    assert_eq!(enter.obj(1), Some(a.w.surface));
    assert_eq!(local(enter), (100.0, 120.0));
    let motions: Vec<_> = ea.iter().filter(|e| e.name == "motion").map(|e| local(e)).collect();
    assert_eq!(motions.last(), Some(&(110.0, 130.0)));
    let leave = ea.iter().find(|e| e.name == "leave").expect("A left");
    assert_eq!(leave.obj(1), Some(a.w.surface));
    let eb = of(&b.c, b.seat.pointer, mb);
    let enter_b = eb.iter().find(|e| e.name == "enter").expect("B entered");
    assert_eq!(local(enter_b), (300.0, 50.0));
    assert_ne!(enter.uint(0), enter_b.uint(0));
    assert_eq!(a.seat.pointer_focus(&a.c), None);
    assert_eq!(b.seat.pointer_focus(&b.c), Some(b.w.surface));
    assert_framed(&a.c, a.seat.pointer, ma);
    assert_framed(&b.c, b.seat.pointer, mb);
}

#[test]
fn every_pointer_event_group_ends_with_a_frame() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let (ma, mb) = (a.c.mark(), b.c.mark());
    at(&comp, LEFT);
    comp.inputs(vec![button(BTN_LEFT, true), button(BTN_LEFT, false)]);
    comp.input(wheel(10.0, 120));
    comp.input(InputEvent::RelativeMotion { delta: [1.0, 1.0, 1.0, 1.0], usec: 1 });
    at(&comp, RIGHT);
    comp.input(InputEvent::PointerLeft);
    sync(&mut [&mut a.c, &mut b.c]);
    let ea = names(&of(&a.c, a.seat.pointer, ma));
    for name in ["enter", "button", "axis", "leave"] {
        assert!(ea.contains(&name), "A got no {name}: {ea:?}");
    }
    assert_framed(&a.c, a.seat.pointer, ma);
    assert_framed(&b.c, b.seat.pointer, mb);
    assert_eq!(b.seat.pointer_focus(&b.c), None);
}

#[test]
fn implicit_grab_keeps_pointer_focus_while_a_button_is_held() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    at(&comp, LEFT);
    comp.input(button(BTN_LEFT, true));
    sync(&mut [&mut a.c, &mut b.c]);
    let (ma, mb) = (a.c.mark(), b.c.mark());
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(names(&of(&b.c, b.seat.pointer, mb)), Vec::<&str>::new(), "B saw pointer events during A's grab");
    let ea = of(&a.c, a.seat.pointer, ma);
    assert_eq!(names(&ea), ["motion", "frame"]);
    assert_eq!(local(ea[0]), (600.0, 300.0), "grabbed motion is relative to the grabbing surface");
    comp.input(button(BTN_LEFT, false));
    sync(&mut [&mut a.c, &mut b.c]);
    let ea = of(&a.c, a.seat.pointer, ma);
    let release = ea.iter().position(|e| e.name == "button").expect("A got the release");
    let leave = ea.iter().position(|e| e.name == "leave").expect("A left after the release");
    assert!(release < leave);
    assert_eq!(ea[release].uint(3), 0);
    assert_eq!(b.seat.pointer_focus(&b.c), Some(b.w.surface));
    assert_framed(&a.c, a.seat.pointer, ma);
}

#[test]
fn button_events_carry_the_code_state_and_fresh_serials() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    let m = a.c.mark();
    comp.inputs(vec![
        button(BTN_LEFT, true),
        button(BTN_RIGHT, true),
        button(BTN_RIGHT, false),
        button(BTN_LEFT, false),
    ]);
    a.c.ok();
    let buttons: Vec<(u32, u32, u32)> = of(&a.c, a.seat.pointer, m)
        .iter()
        .filter(|e| e.name == "button")
        .map(|e| (e.uint(0), e.uint(2), e.uint(3)))
        .collect();
    let codes: Vec<(u32, u32)> = buttons.iter().map(|b| (b.1, b.2)).collect();
    assert_eq!(codes, [(BTN_LEFT, 1), (BTN_RIGHT, 1), (BTN_RIGHT, 0), (BTN_LEFT, 0)]);
    let mut serials: Vec<u32> = buttons.iter().map(|b| b.0).collect();
    serials.dedup();
    assert_eq!(serials.len(), 4, "serials are reused: {buttons:?}");
    assert_framed(&a.c, a.seat.pointer, m);
}

#[test]
fn axis_events_match_each_pointer_version() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let pointers: Vec<(u32, Id)> = [1, 5, 8, 9]
        .into_iter()
        .map(|v| {
            let seat = a.c.bind("wl_seat", v);
            (v, a.c.send(seat, "get_pointer", args![]))
        })
        .chain([(11, a.seat.pointer)])
        .collect();
    a.c.ok();
    at(&comp, LEFT);
    a.c.ok();
    let m = a.c.mark();
    comp.input(wheel(15.0, 120));
    a.c.ok();
    for (v, p) in pointers {
        let events = of(&a.c, p, m);
        let expected: &[&str] = match v {
            1 => &["axis"],
            5 => &["axis_source", "axis_discrete", "axis", "frame"],
            8 => &["axis_source", "axis_value120", "axis", "frame"],
            _ => &["axis_source", "axis_relative_direction", "axis_value120", "axis", "frame"],
        };
        assert_eq!(names(&events), expected, "version {v}");
        let axis = events.iter().find(|e| e.name == "axis").unwrap();
        assert_eq!((axis.uint(1), axis.fixed(2)), (0, 15.0), "version {v}");
        if let Some(d) = events.iter().find(|e| e.name == "axis_discrete") {
            assert_eq!((d.uint(0), d.int(1)), (0, 1));
        }
        if let Some(d) = events.iter().find(|e| e.name == "axis_value120") {
            assert_eq!((d.uint(0), d.int(1)), (0, 120));
        }
        if let Some(d) = events.iter().find(|e| e.name == "axis_relative_direction") {
            assert_eq!((d.uint(0), d.uint(1)), (0, 0));
        }
    }
}

#[test]
fn high_resolution_scroll_accumulates_discrete_steps_for_old_pointers() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let seat5 = a.c.bind("wl_seat", 5);
    let p5 = a.c.send(seat5, "get_pointer", args![]);
    at(&comp, LEFT);
    a.c.ok();
    let m = a.c.mark();
    comp.input(wheel(5.0, 60));
    a.c.ok();
    assert_eq!(a.c.since(m).iter().filter(|e| e.is(p5, "axis_discrete")).count(), 0);
    let v120: Vec<i32> =
        of(&a.c, a.seat.pointer, m).iter().filter(|e| e.name == "axis_value120").map(|e| e.int(1)).collect();
    assert_eq!(v120, [60]);
    let m = a.c.mark();
    comp.input(wheel(5.0, 60));
    a.c.ok();
    let discrete: Vec<i32> = of(&a.c, p5, m).iter().filter(|e| e.name == "axis_discrete").map(|e| e.int(1)).collect();
    assert_eq!(discrete, [1]);
    let m = a.c.mark();
    comp.input(wheel(-10.0, -120));
    a.c.ok();
    let discrete: Vec<i32> = of(&a.c, p5, m).iter().filter(|e| e.name == "axis_discrete").map(|e| e.int(1)).collect();
    assert_eq!(discrete, [-1]);
}

#[test]
fn finger_scroll_end_sends_axis_stop_and_tilt_falls_back_to_wheel_before_v6() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let seat5 = a.c.bind("wl_seat", 5);
    let p5 = a.c.send(seat5, "get_pointer", args![]);
    at(&comp, LEFT);
    a.c.ok();
    let m = a.c.mark();
    let stop = Scroll { source: Scroll::FINGER, axes: [None, Some(ScrollAxis::default())] };
    comp.input(InputEvent::Scroll(stop));
    a.c.ok();
    let events = of(&a.c, a.seat.pointer, m);
    assert_eq!(names(&events), ["axis_source", "axis_stop", "frame"]);
    assert_eq!((events[0].uint(0), events[1].uint(1)), (Scroll::FINGER, 1));
    let m = a.c.mark();
    let tilt = Scroll {
        source: Scroll::WHEEL_TILT,
        axes: [None, Some(ScrollAxis { value: 3.0, value120: 120, inverted: true })],
    };
    comp.input(InputEvent::Scroll(tilt));
    a.c.ok();
    let source = |p: Id| of(&a.c, p, m).iter().find(|e| e.name == "axis_source").map(|e| e.uint(0));
    assert_eq!(source(a.seat.pointer), Some(Scroll::WHEEL_TILT));
    assert_eq!(source(p5), Some(Scroll::WHEEL));
    let dir = of(&a.c, a.seat.pointer, m)
        .iter()
        .find(|e| e.name == "axis_relative_direction")
        .map(|e| (e.uint(0), e.uint(1)));
    assert_eq!(dir, Some((1, 1)));
}

fn cursor_surface(c: &mut Client, g: &Globals, color: u32) -> Id {
    let s = g.surface(c);
    let buffer = g.shm.buffer(c, (8, 8), color);
    c.send(s, "attach", args![buffer, 0, 0]);
    c.send(s, "damage_buffer", args![0, 0, 8, 8]);
    c.send(s, "commit", args![]);
    s
}

fn settle(comp: &Compositor) {
    let mut last = comp.presented();
    loop {
        std::thread::sleep(Duration::from_millis(60));
        comp.inject_all(vec![]);
        let now = comp.presented();
        if now == last {
            return;
        }
        last = now;
    }
}

#[test]
fn set_cursor_shows_the_surface_at_the_hotspot_and_ignores_stale_serials() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.ok();
    let red = cursor_surface(&mut a.c, &a.g, 0xffff0000);
    let serial = a.seat.enter_serial(&a.c).unwrap();
    a.c.send(a.seat.pointer, "set_cursor", args![serial.wrapping_add(1000), red, 0, 0]);
    a.c.ok();
    settle(&comp);
    assert_ne!(comp.pixel(1, (202, 302)) & 0xffffff, 0xff0000, "set_cursor with a wrong serial took effect");
    a.c.send(a.seat.pointer, "set_cursor", args![serial, red, 0, 0]);
    a.c.ok();
    settle(&comp);
    assert_eq!(comp.pixel(1, (202, 302)) & 0xffffff, 0xff0000);
    assert_eq!(comp.pixel(1, (198, 298)) & 0xffffff, 0x0000ff);
    a.c.send(a.seat.pointer, "set_cursor", args![serial, red, 4, 4]);
    a.c.ok();
    settle(&comp);
    assert_eq!(comp.pixel(1, (198, 298)) & 0xffffff, 0xff0000, "hotspot update");
}

#[test]
fn set_cursor_on_a_surface_with_another_role_is_a_role_error() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.ok();
    let serial = a.seat.enter_serial(&a.c).unwrap();
    a.c.send(a.seat.pointer, "set_cursor", args![serial, a.w.surface, 0, 0]);
    a.c.expect_error(a.seat.pointer, "wl_pointer", "error.role");
    comp.alive_and_serving();
}

#[test]
fn set_cursor_hotspot_update_applies_to_the_current_cursor_surface_without_focus() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, RIGHT);
    a.c.ok();
    let red = cursor_surface(&mut a.c, &a.g, 0xffff0000);
    let serial = a.seat.enter_serial(&a.c).unwrap();
    a.c.send(a.seat.pointer, "set_cursor", args![serial, red, 0, 0]);
    a.c.send(a.w.toplevel, "destroy", args![]);
    a.c.send(a.w.xdg_surface, "destroy", args![]);
    a.c.send(a.w.surface, "destroy", args![]);
    a.c.ok();
    settle(&comp);
    if comp.pixel(1, (602, 302)) & 0xffffff != 0xff0000 {
        eprintln!("the cursor surface is no longer the current cursor; nothing to update");
        return;
    }
    a.c.send(a.seat.pointer, "set_cursor", args![serial, red, 4, 4]);
    a.c.ok();
    settle(&comp);
    assert_eq!(comp.pixel(1, (598, 298)) & 0xffffff, 0xff0000, "hotspot of the current cursor surface was not updated");
}

#[test]
fn cursor_shape_validates_shapes_per_version() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.ok();
    let serial = a.seat.enter_serial(&a.c).unwrap();
    let manager = a.c.bind("wp_cursor_shape_manager_v1", 2);
    let device = a.c.send(manager, "get_pointer", args![a.seat.pointer]);
    a.c.send(device, "set_shape", args![serial, 35u32]);
    a.c.send(device, "set_shape", args![serial, 36u32]);
    a.c.send(device, "set_shape", args![serial.wrapping_add(7), 2u32]);
    a.c.ok();
    a.c.send(device, "set_shape", args![serial, 37u32]);
    a.c.expect_error(device, "wp_cursor_shape_device_v1", "error.invalid_shape");

    let mut b = comp.connect();
    let seat = Seat::new(&mut b);
    let manager = b.bind("wp_cursor_shape_manager_v1", 1);
    let device = b.send(manager, "get_pointer", args![seat.pointer]);
    b.send(device, "set_shape", args![0u32, 34u32]);
    b.ok();
    b.send(device, "set_shape", args![0u32, 35u32]);
    b.expect_error(device, "wp_cursor_shape_device_v1", "error.invalid_shape");

    let mut d = comp.connect();
    let seat = Seat::new(&mut d);
    let manager = d.bind("wp_cursor_shape_manager_v1", 2);
    let device = d.send(manager, "get_pointer", args![seat.pointer]);
    d.send(device, "set_shape", args![0u32, 0u32]);
    d.expect_error(device, "wp_cursor_shape_device_v1", "error.invalid_shape");
    comp.alive_and_serving();
}

#[test]
fn relative_motion_reaches_the_focused_client_followed_by_a_frame() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let ra = {
        let m = a.c.bind("zwp_relative_pointer_manager_v1", 1);
        a.c.send(m, "get_relative_pointer", args![a.seat.pointer])
    };
    let rb = {
        let m = b.c.bind("zwp_relative_pointer_manager_v1", 1);
        b.c.send(m, "get_relative_pointer", args![b.seat.pointer])
    };
    let other = a.c.send(a.seat.seat, "get_pointer", args![]);
    at(&comp, LEFT);
    sync(&mut [&mut a.c, &mut b.c]);
    let (ma, mb) = (a.c.mark(), b.c.mark());
    comp.input(InputEvent::RelativeMotion { delta: [3.0, -4.0, 6.0, -8.0], usec: (5u64 << 32) | 7 });
    sync(&mut [&mut a.c, &mut b.c]);
    let e = a.c.since(ma).iter().find(|e| e.is(ra, "relative_motion")).expect("relative motion");
    assert_eq!((e.uint(0), e.uint(1)), (5, 7));
    assert_eq!((e.fixed(2), e.fixed(3), e.fixed(4), e.fixed(5)), (3.0, -4.0, 6.0, -8.0));
    let i = a.c.since(ma).iter().position(|e| e.is(ra, "relative_motion")).unwrap();
    assert!(a.c.since(ma)[i..].iter().any(|e| e.is(a.seat.pointer, "frame")), "no frame after relative motion");
    assert_framed(&a.c, a.seat.pointer, ma);
    assert_eq!(b.c.since(mb).iter().filter(|e| e.is(rb, "relative_motion")).count(), 0);
    let other = names(&of(&a.c, other, ma));
    assert_eq!(other, ["motion", "frame"], "a pointer without relative events only frames its motion");
}

#[test]
fn get_pointer_and_get_keyboard_on_a_focused_client_enter_immediately() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    comp.input(key(KEY_A, true));
    a.c.ok();
    let m = a.c.mark();
    let pointer = a.c.send(a.seat.seat, "get_pointer", args![]);
    let keyboard = a.c.send(a.seat.seat, "get_keyboard", args![]);
    a.c.ok();
    let p = of(&a.c, pointer, m);
    assert_eq!(names(&p), ["enter", "frame"]);
    assert_eq!(p[0].obj(1), Some(a.w.surface));
    assert_eq!(local(p[0]), LEFT);
    let k = of(&a.c, keyboard, m);
    assert_eq!(names(&k), ["keymap", "repeat_info", "enter", "modifiers"]);
    assert_eq!(k[2].words(2), [KEY_A]);
    assert_eq!(k[2].uint(0), k[3].uint(0), "modifiers after enter carry the enter serial");
    comp.input(key(KEY_A, false));
}

#[test]
fn seat_advertises_pointer_and_keyboard_only() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let seat = c.bind_latest("wl_seat");
    c.ok();
    assert_eq!(c.last(seat, "capabilities").map(|e| e.uint(0)), Some(3));
    assert_eq!(c.last(seat, "name").and_then(|e| e.str(0).map(str::to_owned)).as_deref(), Some("seat0"));
    let pointer = c.send(seat, "get_pointer", args![]);
    c.send(pointer, "release", args![]);
    c.send(seat, "release", args![]);
    c.ok();
}

#[test]
fn seat_name_is_sent_before_capabilities() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let m = c.mark();
    let seat = c.bind_latest("wl_seat");
    c.ok();
    let order = names(&of(&c, seat, m));
    assert_eq!(order, ["name", "capabilities"]);
}

#[test]
fn get_touch_without_touch_capability_is_missing_capability() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let seat = c.bind_latest("wl_seat");
    c.ok();
    c.send(seat, "get_touch", args![]);
    c.expect_error(seat, "wl_seat", "error.missing_capability");
    comp.alive_and_serving();
}

#[test]
fn keyboard_gets_a_sealed_xkb_keymap_and_repeat_info() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let seat = Seat::new(&mut c);
    let e = c.last(seat.keyboard, "keymap").expect("keymap");
    assert_eq!(e.uint(0), 1, "xkb_v1");
    let size = e.uint(2) as usize;
    let text = read_fd(e.fd(1), size);
    assert!(text.starts_with(b"xkb_keymap"), "keymap text: {:?}", String::from_utf8_lossy(&text[..32.min(size)]));
    assert_eq!(text.last(), Some(&0), "keymap is NUL-terminated");
    let seals = rustix::fs::fcntl_get_seals(e.fd(1)).unwrap();
    assert!(seals.contains(rustix::fs::SealFlags::WRITE), "keymap fd is writable: {seals:?}");
    let ri = c.last(seat.keyboard, "repeat_info").expect("repeat_info");
    assert_eq!((ri.int(0), ri.int(1)), (25, 600), "the default repeat");
    let ki = c.events.iter().position(|e| e.is(seat.keyboard, "keymap")).unwrap();
    let ri = c.events.iter().position(|e| e.is(seat.keyboard, "repeat_info")).unwrap();
    assert!(ki < ri);
}

#[test]
fn keyboard_enter_lists_held_keys_and_is_followed_by_modifiers() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    at(&comp, LEFT);
    comp.input(key(KEY_A, true));
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(pressed(&a.c, a.seat.keyboard), [KEY_A]);
    let (ma, mb) = (a.c.mark(), b.c.mark());
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    let ka = of(&a.c, a.seat.keyboard, ma);
    assert_eq!(names(&ka), ["leave"]);
    assert_eq!(ka[0].obj(1), Some(a.w.surface));
    let kb = of(&b.c, b.seat.keyboard, mb);
    assert_eq!(names(&kb), ["enter", "modifiers"]);
    assert_eq!(kb[0].obj(1), Some(b.w.surface));
    assert_eq!(kb[0].words(2), [KEY_A]);
    assert_eq!(kb[0].uint(0), kb[1].uint(0));
    comp.input(key(KEY_A, false));
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(pressed(&b.c, b.seat.keyboard), Vec::<u32>::new());
    assert_eq!(a.c.since(ma).iter().filter(|e| e.is(a.seat.keyboard, "key")).count(), 0);
}

#[test]
fn modifiers_follow_the_key_that_changed_them() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.ok();
    let m = a.c.mark();
    comp.input(key(KEY_LEFTSHIFT, true));
    comp.tap_key(KEY_A);
    comp.input(key(KEY_LEFTSHIFT, false));
    a.c.ok();
    let k = of(&a.c, a.seat.keyboard, m);
    let summary: Vec<(&str, u32, u32)> = k
        .iter()
        .map(|e| match e.name {
            "key" => ("key", e.uint(2), e.uint(3)),
            "modifiers" => ("modifiers", e.uint(1), e.uint(4)),
            n => (n, 0, 0),
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("key", KEY_LEFTSHIFT, 1),
            ("modifiers", 1, 0),
            ("key", KEY_A, 1),
            ("key", KEY_A, 0),
            ("key", KEY_LEFTSHIFT, 0),
            ("modifiers", 0, 0),
        ]
    );
    let serials: Vec<u32> = k.iter().map(|e| e.uint(0)).collect();
    assert!(serials.windows(2).all(|w| w[0] < w[1]), "serials not increasing: {serials:?}");
}

#[test]
fn lock_keys_light_the_keyboard_leds_from_the_keymap_indicators() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.ok();
    assert_eq!(comp.leds(), Leds::default());
    comp.tap_key(KEY_CAPSLOCK);
    a.c.ok();
    assert_eq!(comp.leds(), Leds { caps: true, ..Default::default() });
    comp.tap_key(KEY_NUMLOCK);
    a.c.ok();
    assert_eq!(comp.leds(), Leds { caps: true, num: true, ..Default::default() });
    comp.tap_key(KEY_CAPSLOCK);
    a.c.ok();
    assert_eq!(comp.leds(), Leds { num: true, ..Default::default() });
}

#[test]
fn absolute_motion_spans_the_whole_layout() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    at(&comp, LEFT);
    sync(&mut [&mut a.c, &mut b.c]);
    comp.input(InputEvent::AbsoluteMotion { x: 0.75, y: 0.5 });
    sync(&mut [&mut a.c, &mut b.c]);
    let absolute = last_position(&b.c, b.seat.pointer);
    at(&comp, LEFT);
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(absolute, last_position(&b.c, b.seat.pointer));
}

#[test]
fn keys_go_only_to_the_focused_client() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    let (ma, mb) = (a.c.mark(), b.c.mark());
    comp.tap_key(KEY_B);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(a.c.since(ma).iter().filter(|e| e.is(a.seat.keyboard, "key")).count(), 0);
    let keys: Vec<(u32, u32)> =
        of(&b.c, b.seat.keyboard, mb).iter().filter(|e| e.name == "key").map(|e| (e.uint(2), e.uint(3))).collect();
    assert_eq!(keys, [(KEY_B, 1), (KEY_B, 0)]);
}

#[test]
fn destroying_the_focused_surface_sends_keyboard_leave() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    at(&comp, LEFT);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(a.seat.keyboard_focus(&a.c), Some(a.w.surface));
    let m = a.c.mark();
    a.c.send(a.w.toplevel, "destroy", args![]);
    a.c.send(a.w.xdg_surface, "destroy", args![]);
    a.c.send(a.w.surface, "destroy", args![]);
    sync(&mut [&mut a.c, &mut b.c]);
    let leaves: Vec<Option<Id>> =
        of(&a.c, a.seat.keyboard, m).iter().filter(|e| e.name == "leave").map(|e| e.obj(1)).collect();
    assert_eq!(leaves, [Some(a.w.surface)], "keyboard focus was dropped without leave");
}

#[test]
fn locked_pointer_stops_motion_but_not_relative_motion() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.ok();
    let constraints = a.c.bind("zwp_pointer_constraints_v1", 1);
    let rel = a.c.bind("zwp_relative_pointer_manager_v1", 1);
    let rel = a.c.send(rel, "get_relative_pointer", args![a.seat.pointer]);
    let lock = a.c.send(constraints, "lock_pointer", args![a.w.surface, a.seat.pointer, None::<Id>, 1u32]);
    a.c.ok();
    assert_eq!(a.c.count(lock, "locked"), 1);
    let m = a.c.mark();
    at(&comp, (250.0, 350.0));
    comp.input(InputEvent::RelativeMotion { delta: [2.0, 2.0, 2.0, 2.0], usec: 9 });
    a.c.ok();
    assert_eq!(a.c.since(m).iter().filter(|e| e.is(a.seat.pointer, "motion")).count(), 0);
    assert_eq!(a.c.since(m).iter().filter(|e| e.is(rel, "relative_motion")).count(), 1);
    a.c.send(lock, "destroy", args![]);
    a.c.ok();
    let m = a.c.mark();
    at(&comp, (260.0, 360.0));
    a.c.ok();
    let motions: Vec<_> = of(&a.c, a.seat.pointer, m).iter().filter(|e| e.name == "motion").map(|e| local(e)).collect();
    assert_eq!(motions, [(260.0, 360.0)]);
}

#[test]
fn locked_pointer_warps_to_the_cursor_hint_on_unlock() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.ok();
    let constraints = a.c.bind("zwp_pointer_constraints_v1", 1);
    let lock = a.c.send(constraints, "lock_pointer", args![a.w.surface, a.seat.pointer, None::<Id>, 1u32]);
    a.c.send(lock, "set_cursor_position_hint", args![30.0, 40.0]);
    a.c.send(a.w.surface, "commit", args![]);
    a.c.ok();
    let m = a.c.mark();
    a.c.send(lock, "destroy", args![]);
    a.c.ok();
    let p = of(&a.c, a.seat.pointer, m);
    assert_eq!(names(&p), ["warp", "frame"]);
    assert_eq!(local(p[0]), (30.0, 40.0));
}

#[test]
fn oneshot_constraints_die_on_focus_loss_and_persistent_ones_come_back() {
    for (lifetime, relocks) in [(1u32, false), (2u32, true)] {
        let comp = Compositor::new();
        let (mut a, mut b) = two(&comp);
        at(&comp, LEFT);
        sync(&mut [&mut a.c, &mut b.c]);
        let constraints = a.c.bind("zwp_pointer_constraints_v1", 1);
        let cm = a.c.mark();
        let confine =
            a.c.send(constraints, "confine_pointer", args![a.w.surface, a.seat.pointer, None::<Id>, lifetime]);
        a.c.ok();
        assert_eq!(names(&of(&a.c, confine, cm)), ["confined"]);
        comp.input(InputEvent::PointerLeft);
        a.c.ok();
        assert_eq!(names(&of(&a.c, confine, cm)), ["confined", "unconfined"]);
        at(&comp, RIGHT);
        at(&comp, LEFT);
        sync(&mut [&mut a.c, &mut b.c]);
        assert_eq!(a.seat.keyboard_focus(&a.c), Some(a.w.surface));
        let expected: &[&str] =
            if relocks { &["confined", "unconfined", "confined"] } else { &["confined", "unconfined"] };
        assert_eq!(names(&of(&a.c, confine, cm)), expected, "lifetime {lifetime}");
    }
}

#[test]
fn constraining_an_already_constrained_surface_is_an_error() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let constraints = a.c.bind("zwp_pointer_constraints_v1", 1);
    a.c.send(constraints, "lock_pointer", args![a.w.surface, a.seat.pointer, None::<Id>, 2u32]);
    a.c.send(constraints, "confine_pointer", args![a.w.surface, a.seat.pointer, None::<Id>, 2u32]);
    a.c.expect_error(constraints, "zwp_pointer_constraints_v1", "error.already_constrained");
    comp.alive_and_serving();
}

fn confined(comp: &Compositor, a: &mut App, start: (f64, f64), region: Option<Id>) -> (Id, usize) {
    at(comp, start);
    a.c.ok();
    let constraints = a.c.bind("zwp_pointer_constraints_v1", 1);
    let cm = a.c.mark();
    let confine = a.c.send(constraints, "confine_pointer", args![a.w.surface, a.seat.pointer, region, 2u32]);
    a.c.ok();
    assert_eq!(names(&of(&a.c, confine, cm)), ["confined"]);
    (confine, cm)
}

#[test]
fn confined_pointer_stays_inside_a_rectangular_region() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let r = region(&mut a.c, &a.g, &[(50, 50, 100, 100)]);
    let (confine, cm) = confined(&comp, &mut a, (100.0, 100.0), Some(r));
    at(&comp, (300.0, 400.0));
    a.c.ok();
    let (x, y) = last_position(&a.c, a.seat.pointer);
    assert!((50.0..150.0).contains(&x) && (50.0..150.0).contains(&y), "escaped to {x},{y}");
    at(&comp, (10.0, 10.0));
    a.c.ok();
    let (x, y) = last_position(&a.c, a.seat.pointer);
    assert!((50.0..150.0).contains(&x) && (50.0..150.0).contains(&y), "escaped to {x},{y}");
    assert_eq!(names(&of(&a.c, confine, cm)), ["confined"]);
    let r2 = region(&mut a.c, &a.g, &[(0, 0, 400, 400)]);
    a.c.send(confine, "set_region", args![r2]);
    at(&comp, (300.0, 300.0));
    a.c.ok();
    let (x, y) = last_position(&a.c, a.seat.pointer);
    assert!(x < 150.0 && y < 150.0, "set_region applied before commit: {x},{y}");
    a.c.send(a.w.surface, "commit", args![]);
    a.c.ok();
    at(&comp, (300.0, 300.0));
    a.c.ok();
    assert_eq!(last_position(&a.c, a.seat.pointer), (300.0, 300.0));
}

#[test]
fn confinement_uses_the_exact_region_not_its_bounding_box() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let r = region(&mut a.c, &a.g, &[(0, 0, 100, 100), (200, 200, 100, 100)]);
    confined(&comp, &mut a, (50.0, 50.0), Some(r));
    at(&comp, (150.0, 150.0));
    a.c.ok();
    let (x, y) = last_position(&a.c, a.seat.pointer);
    let inside = |x: f64, y: f64| {
        ((0.0..100.0).contains(&x) && (0.0..100.0).contains(&y))
            || ((200.0..300.0).contains(&x) && (200.0..300.0).contains(&y))
    };
    assert!(inside(x, y), "pointer at {x},{y} is outside the confinement region");
}

#[test]
fn confinement_is_limited_to_the_input_region() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let input = region(&mut a.c, &a.g, &[(0, 0, 100, 100)]);
    a.c.send(a.w.surface, "set_input_region", args![input]);
    a.c.send(a.w.surface, "commit", args![]);
    let (confine, cm) = confined(&comp, &mut a, (50.0, 50.0), None);
    at(&comp, (300.0, 300.0));
    a.c.ok();
    assert_eq!(names(&of(&a.c, confine, cm)), ["confined"], "confinement ended");
    let (x, y) = last_position(&a.c, a.seat.pointer);
    assert!(x < 100.0 && y < 100.0, "pointer at {x},{y} left the input region");
}

#[test]
fn constraining_a_nonexistent_surface_is_an_error() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let constraints = a.c.bind("zwp_pointer_constraints_v1", 1);
    a.c.send(constraints, "lock_pointer", args![Id(900), a.seat.pointer, None::<Id>, 1u32]);
    a.c.expect_display_error("error.invalid_object");
    comp.alive_and_serving();
}

#[test]
fn pointer_warp_moves_the_pointer_within_the_focused_surface() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.ok();
    let warp = a.c.bind("wp_pointer_warp_v1", 1);
    let serial = a.seat.enter_serial(&a.c).unwrap();
    let m = a.c.mark();
    a.c.send(warp, "warp_pointer", args![a.w.surface, a.seat.pointer, 20.0, 30.0, serial.wrapping_add(99)]);
    a.c.send(warp, "warp_pointer", args![a.w.surface, a.seat.pointer, 5000.0, 30.0, serial]);
    a.c.ok();
    assert_eq!(names(&of(&a.c, a.seat.pointer, m)), Vec::<&str>::new());
    a.c.send(warp, "warp_pointer", args![a.w.surface, a.seat.pointer, 20.0, 30.0, serial]);
    a.c.ok();
    let p = of(&a.c, a.seat.pointer, m);
    assert_eq!(names(&p), ["warp", "frame"]);
    assert_eq!(local(p[0]), (20.0, 30.0));
    let m = a.c.mark();
    comp.input(InputEvent::RelativeMotion { delta: [1.0, 1.0, 1.0, 1.0], usec: 0 });
    a.c.ok();
    let motion = of(&a.c, a.seat.pointer, m).into_iter().find(|e| e.name == "motion").map(local);
    assert_eq!(motion, Some((21.0, 31.0)));
}

#[test]
fn pointer_warp_to_a_surface_without_pointer_focus_is_rejected() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let w2 = Window::new(&mut a.c, &a.g, 0xff00ff00);
    at(&comp, LEFT);
    a.c.ok();
    assert_eq!(a.seat.pointer_focus(&a.c), Some(a.w.surface));
    let warp = a.c.bind("wp_pointer_warp_v1", 1);
    let serial = a.seat.enter_serial(&a.c).unwrap();
    a.c.send(warp, "warp_pointer", args![w2.surface, a.seat.pointer, 20.0, 30.0, serial]);
    a.c.ok();
    assert_eq!(a.seat.pointer_focus(&a.c), Some(a.w.surface), "warp moved the pointer onto an unfocused surface");
}

#[test]
fn pointer_warp_cannot_escape_a_confinement() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let r = region(&mut a.c, &a.g, &[(0, 0, 100, 100)]);
    let (confine, cm) = confined(&comp, &mut a, (50.0, 50.0), Some(r));
    let warp = a.c.bind("wp_pointer_warp_v1", 1);
    let serial = a.seat.enter_serial(&a.c).unwrap();
    a.c.send(warp, "warp_pointer", args![a.w.surface, a.seat.pointer, 300.0, 300.0, serial]);
    a.c.ok();
    let (x, y) = last_position(&a.c, a.seat.pointer);
    assert!(x < 100.0 && y < 100.0, "warp moved a confined pointer to {x},{y}");
    assert_eq!(names(&of(&a.c, confine, cm)), ["confined"]);
}

fn gestures(c: &mut Client, pointer: Id) -> (Id, Id, Id) {
    c.ok();
    let g = c.bind("zwp_pointer_gestures_v1", 3);
    let swipe = c.send(g, "get_swipe_gesture", args![pointer]);
    let pinch = c.send(g, "get_pinch_gesture", args![pointer]);
    let hold = c.send(g, "get_hold_gesture", args![pointer]);
    c.ok();
    (swipe, pinch, hold)
}

#[test]
fn swipe_pinch_and_hold_gestures_reach_the_hovered_surface() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let gm = a.c.mark();
    let (swipe, pinch, hold) = gestures(&mut a.c, a.seat.pointer);
    let (bswipe, ..) = gestures(&mut b.c, b.seat.pointer);
    at(&comp, LEFT);
    sync(&mut [&mut a.c, &mut b.c]);
    let mb = b.c.mark();
    let update = |dx, dy, scale, rotation| InputEvent::Gesture(Gesture::Update { dx, dy, scale, rotation });
    comp.inputs(vec![
        InputEvent::Gesture(Gesture::Begin(GestureKind::Swipe, 4)),
        update(1.0, 2.0, 1.0, 0.0),
        InputEvent::Gesture(Gesture::End(false)),
        InputEvent::Gesture(Gesture::Begin(GestureKind::Pinch, 2)),
        update(0.5, 0.0, 1.5, 10.0),
        InputEvent::Gesture(Gesture::End(true)),
        InputEvent::Gesture(Gesture::Begin(GestureKind::Hold, 4)),
        InputEvent::Gesture(Gesture::End(true)),
    ]);
    sync(&mut [&mut a.c, &mut b.c]);
    let s = of(&a.c, swipe, gm);
    assert_eq!(names(&s), ["begin", "update", "end"]);
    assert_eq!((s[0].obj(2), s[0].uint(3)), (Some(a.w.surface), 4));
    assert_eq!((s[1].fixed(1), s[1].fixed(2)), (1.0, 2.0));
    assert_eq!(s[2].int(2), 0);
    let p = of(&a.c, pinch, gm);
    assert_eq!(names(&p), ["begin", "update", "end"]);
    assert_eq!(p[0].uint(3), 2);
    assert_eq!((p[1].fixed(1), p[1].fixed(3), p[1].fixed(4)), (0.5, 1.5, 10.0));
    assert_eq!(p[2].int(2), 1);
    let h = of(&a.c, hold, gm);
    assert_eq!(names(&h), ["begin", "end"]);
    assert_eq!((h[0].uint(3), h[1].int(2)), (4, 1));
    assert_eq!(b.c.since(mb).iter().filter(|e| e.is(bswipe, "begin")).count(), 0);
}

fn notifier(c: &mut Client, seat: Id, timeout: u32, input_only: bool) -> Id {
    c.ok();
    let n = c.bind("ext_idle_notifier_v1", 2);
    let request = if input_only { "get_input_idle_notification" } else { "get_idle_notification" };
    let id = c.send(n, request, args![timeout, seat]);
    c.ok();
    id
}

#[test]
fn idle_notification_fires_after_the_timeout_and_resumes_on_input() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let nm = a.c.mark();
    let n = notifier(&mut a.c, a.seat.seat, 50, false);
    wait_for(&mut a.c, n, "idled");
    assert_eq!(a.c.count(n, "resumed"), 0);
    comp.tap_key(KEY_A);
    a.c.ok();
    assert_eq!(names(&of(&a.c, n, nm)), ["idled", "resumed"]);
    std::thread::sleep(Duration::from_millis(150));
    a.c.ok();
    wait_for(&mut a.c, n, "idled");
    assert_eq!(a.c.count(n, "idled"), 2);
    at(&comp, (10.0, 10.0));
    a.c.ok();
    assert_eq!(a.c.count(n, "resumed"), 2, "pointer motion is activity");
}

#[test]
fn idle_inhibitor_on_a_visible_surface_holds_off_only_non_input_notifications() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let inhibit = a.c.bind("zwp_idle_inhibit_manager_v1", 1);
    let inhibitor = a.c.send(inhibit, "create_inhibitor", args![a.w.surface]);
    a.c.ok();
    let n = notifier(&mut a.c, a.seat.seat, 50, false);
    let input = notifier(&mut a.c, a.seat.seat, 50, true);
    wait_for(&mut a.c, input, "idled");
    std::thread::sleep(Duration::from_millis(200));
    a.c.ok();
    assert_eq!(a.c.count(n, "idled"), 0, "inhibited notification fired");
    a.c.send(inhibitor, "destroy", args![]);
    a.c.ok();
    wait_for(&mut a.c, n, "idled");
}

#[test]
fn idle_inhibitor_on_an_occluded_surface_is_not_honoured() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let inhibit = a.c.bind("zwp_idle_inhibit_manager_v1", 1);
    a.c.send(inhibit, "create_inhibitor", args![a.w.surface]);
    a.c.ok();
    let mut o = comp.connect();
    let g = Globals::new(&mut o);
    let shell = o.bind_latest("zwlr_layer_shell_v1");
    let s = g.surface(&mut o);
    let layer = o.send(shell, "get_layer_surface", args![s, None::<Id>, 3u32, "cover"]);
    o.send(layer, "set_anchor", args![15u32]);
    o.send(s, "commit", args![]);
    let serial = o.wait(|e| e.is(layer, "configure")).uint(0);
    o.send(layer, "ack_configure", args![serial]);
    let buffer = g.shm.buffer(&mut o, (800, 600), 0xff101010);
    o.send(s, "attach", args![buffer, 0, 0]);
    o.send(s, "commit", args![]);
    o.ok();
    settle(&comp);
    assert_eq!(comp.pixel(1, (200, 300)) & 0xffffff, 0x101010, "the window is covered");
    let n = notifier(&mut a.c, a.seat.seat, 50, false);
    wait_for(&mut a.c, n, "idled");
}

#[test]
fn gestures_count_as_idle_activity() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    gestures(&mut a.c, a.seat.pointer);
    at(&comp, LEFT);
    let n = notifier(&mut a.c, a.seat.seat, 50, true);
    wait_for(&mut a.c, n, "idled");
    comp.inputs(vec![
        InputEvent::Gesture(Gesture::Begin(GestureKind::Hold, 1)),
        InputEvent::Gesture(Gesture::End(false)),
    ]);
    a.c.ok();
    assert_eq!(a.c.count(n, "resumed"), 1, "a gesture did not count as activity");
}

#[test]
fn client_dying_with_a_button_held_releases_the_grab() {
    let comp = Compositor::new();
    let (a, mut b) = two(&comp);
    at(&comp, LEFT);
    comp.input(button(BTN_LEFT, true));
    b.c.ok();
    drop(a);
    b.c.ok();
    at(&comp, (700.0, 300.0));
    b.c.ok();
    assert_eq!(b.seat.pointer_focus(&b.c), Some(b.w.surface));
    let m = b.c.mark();
    comp.input(button(BTN_LEFT, false));
    comp.inputs(vec![button(BTN_RIGHT, true), button(BTN_RIGHT, false)]);
    b.c.ok();
    let buttons: Vec<(u32, u32)> =
        of(&b.c, b.seat.pointer, m).iter().filter(|e| e.name == "button").map(|e| (e.uint(2), e.uint(3))).collect();
    assert!(buttons.ends_with(&[(BTN_RIGHT, 1), (BTN_RIGHT, 0)]), "{buttons:?}");
    comp.alive_and_serving();
}

#[test]
fn client_dying_with_keys_held_leaves_a_consistent_keyboard_state() {
    let comp = Compositor::new();
    let (mut a, b) = two(&comp);
    at(&comp, RIGHT);
    comp.input(key(KEY_B, true));
    a.c.ok();
    drop(b);
    a.c.ok();
    at(&comp, (100.0, 300.0));
    a.c.ok();
    assert_eq!(a.seat.keyboard_focus(&a.c), Some(a.w.surface));
    comp.input(key(KEY_B, false));
    comp.tap_key(KEY_A);
    a.c.ok();
    assert_eq!(pressed(&a.c, a.seat.keyboard), Vec::<u32>::new());
    let keys: Vec<(u32, u32)> = a.c.find(a.seat.keyboard, "key").iter().map(|e| (e.uint(2), e.uint(3))).collect();
    assert!(keys.ends_with(&[(KEY_A, 1), (KEY_A, 0)]), "{keys:?}");
    comp.alive_and_serving();
}

const KEY_LEFTMETA: u32 = 125;
const BTN_LEFT: u32 = 0x110;

#[test]
fn holding_the_modifier_takes_the_pointer_and_lifts_its_lock_until_released() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    at(&comp, LEFT);
    sync(&mut [&mut a.c, &mut b.c]);
    let constraints = a.c.bind("zwp_pointer_constraints_v1", 1);
    let lock = a.c.send(constraints, "lock_pointer", args![a.w.surface, a.seat.pointer, None::<Id>, 2u32]);
    a.c.ok();
    assert_eq!(a.c.count(lock, "locked"), 1);
    let m = a.c.mark();
    comp.input(key(KEY_LEFTMETA, true));
    a.c.ok();
    assert_eq!(names(&of(&a.c, lock, m)), ["unlocked"]);
    assert!(of(&a.c, a.seat.pointer, m).iter().any(|e| e.name == "leave"));
    let m = a.c.mark();
    at(&comp, (250.0, 320.0));
    comp.input(InputEvent::Button { button: BTN_LEFT, pressed: true });
    comp.input(InputEvent::Button { button: BTN_LEFT, pressed: false });
    a.c.ok();
    assert_eq!(names(&of(&a.c, a.seat.pointer, m)), Vec::<&str>::new(), "no pointer events while held");
    let m = a.c.mark();
    comp.input(key(KEY_LEFTMETA, false));
    a.c.ok();
    assert!(of(&a.c, a.seat.pointer, m).iter().any(|e| e.name == "enter"));
    assert_eq!(names(&of(&a.c, lock, m)), ["locked"], "a persistent lock comes back");
}

#[test]
fn an_opaque_region_makes_an_argb_surface_occlude_like_an_opaque_format() {
    for (opaque_region, occluded) in [(false, false), (true, true)] {
        let comp = Compositor::new();
        let mut a = App::new(&comp, 0xff0000ff);
        let inhibit = a.c.bind("zwp_idle_inhibit_manager_v1", 1);
        a.c.send(inhibit, "create_inhibitor", args![a.w.surface]);
        a.c.ok();
        let mut o = comp.connect();
        let g = Globals::new(&mut o);
        let shell = o.bind_latest("zwlr_layer_shell_v1");
        let s = g.surface(&mut o);
        let layer = o.send(shell, "get_layer_surface", args![s, None::<Id>, 3u32, "cover"]);
        o.send(layer, "set_anchor", args![15u32]);
        o.send(s, "commit", args![]);
        let serial = o.wait(|e| e.is(layer, "configure")).uint(0);
        o.send(layer, "ack_configure", args![serial]);
        let size = 800 * 600 * 4;
        let pool = o.send(g.shm.shm, "create_pool", args![memfd(size, |_| 0xff101010), size as i32]);
        let argb8888 = 0u32;
        let buffer = o.send(pool, "create_buffer", args![0, 800, 600, 800 * 4, argb8888]);
        if opaque_region {
            let r = region(&mut o, &g, &[(0, 0, 400, 600), (400, 0, 400, 600)]);
            o.send(s, "set_opaque_region", args![r]);
        }
        o.send(s, "attach", args![buffer, 0, 0]);
        o.send(s, "commit", args![]);
        o.ok();
        settle(&comp);
        let n = notifier(&mut a.c, a.seat.seat, 50, false);
        std::thread::sleep(Duration::from_millis(200));
        a.c.ok();
        assert_eq!(a.c.count(n, "idled") > 0, occluded, "opaque region {opaque_region}");
    }
}

#[test]
fn key_repeat_comes_from_the_configuration() {
    let comp = Compositor::with(Options {
        settings: "xwayland = false\nrepeat = { rate = 40, delay = 250 }",
        ..Default::default()
    });
    let mut c = comp.connect();
    let seat = Seat::new(&mut c);
    let ri = c.last(seat.keyboard, "repeat_info").expect("repeat_info");
    assert_eq!((ri.int(0), ri.int(1)), (40, 250));
}

#[test]
fn active_keymap_switches_the_clients_keymap_and_clears_modifiers() {
    const KEY_LEFTSHIFT: u32 = 42;
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.roundtrip();
    let kb = a.seat.keyboard;
    let keymap = |c: &Client, m: usize| {
        let e = of(c, kb, m).into_iter().rfind(|e| e.is(kb, "keymap")).expect("keymap");
        read_fd(e.fd(1), e.uint(2) as usize)
    };
    let us = keymap(&a.c, 0);
    comp.input(key(KEY_LEFTSHIFT, true));
    a.c.roundtrip();
    let m = a.c.mark();
    let de = server::KeymapNames { layout: "de".into(), ..Default::default() };
    comp.input(InputEvent::ActiveKeymap(Some(de)));
    a.c.roundtrip();
    let events = of(&a.c, a.seat.keyboard, m);
    assert_eq!(names(&events), ["keymap", "repeat_info", "modifiers"]);
    assert_eq!(events[2].uint(1), 0, "shift is no longer depressed");
    assert_ne!(keymap(&a.c, m), us);
    let m = a.c.mark();
    comp.input(InputEvent::ActiveKeymap(None));
    a.c.roundtrip();
    assert_eq!(keymap(&a.c, m), us, "None falls back to the configured keymap");
}

fn workspace(comp: &Compositor) -> String {
    comp.command(&["focused", "workspace", "--id"]).unwrap()
}

fn swipe(comp: &Compositor, fingers: u32, (dx, dy): (f64, f64), steps: usize) {
    comp.input(InputEvent::Gesture(Gesture::Begin(GestureKind::Swipe, fingers)));
    for _ in 0..steps {
        comp.input(InputEvent::Gesture(Gesture::Update { dx, dy, scale: 1.0, rotation: 0.0 }));
    }
    comp.input(InputEvent::Gesture(Gesture::End(false)));
}

#[test]
fn bound_swipes_fire_once_and_stay_from_clients() {
    let settings = "xwayland = false\nbinds.Swipe3Left = \"last-workspace\"";
    let comp = Compositor::with(Options { settings, ..Default::default() });
    let mut a = App::new(&comp, 0xff0000ff);
    let (id, ..) = gestures(&mut a.c, a.seat.pointer);
    at(&comp, LEFT);
    a.c.ok();
    comp.command(&["workspace", "2"]).unwrap();
    comp.command(&["workspace", "1"]).unwrap();
    swipe(&comp, 3, (-30.0, 10.0), 3);
    assert_eq!(workspace(&comp), "workspace:1\n", "too short");
    swipe(&comp, 3, (-30.0, 10.0), 12);
    assert_eq!(workspace(&comp), "workspace:2\n", "once, however long");
    swipe(&comp, 3, (0.0, 30.0), 12);
    assert_eq!(workspace(&comp), "workspace:2\n", "nothing is bound to swiping down");
    swipe(&comp, 3, (-30.0, 0.0), 12);
    assert_eq!(workspace(&comp), "workspace:1\n");
    a.c.ok();
    assert_eq!(a.c.count(id, "begin"), 0);
    swipe(&comp, 4, (-30.0, 0.0), 12);
    a.c.ok();
    assert_eq!((a.c.count(id, "begin"), a.c.count(id, "update"), a.c.count(id, "end")), (1, 12, 1));
}

#[test]
fn bound_mouse_buttons_stay_from_clients_and_others_keep_working() {
    let settings = "xwayland = false\nbinds.MouseSide = \"workspace 3\"\nbinds.\"Mod+MouseLeft\" = \"workspace 4\"";
    let comp = Compositor::with(Options { settings, ..Default::default() });
    let mut a = App::new(&comp, 0xff0000ff);
    at(&comp, LEFT);
    a.c.ok();
    comp.inputs(vec![button(BTN_LEFT, true), button(0x113, true), button(BTN_LEFT, false), button(0x113, false)]);
    assert_eq!(workspace(&comp), "workspace:3\n");
    comp.command(&["workspace", "1"]).unwrap();
    at(&comp, LEFT);
    comp.inputs(vec![button(0x114, true), button(0x114, false)]);
    a.c.ok();
    let buttons: Vec<(u32, u32)> = a.c.find(a.seat.pointer, "button").iter().map(|e| (e.uint(2), e.uint(3))).collect();
    assert_eq!(buttons, [(BTN_LEFT, 1), (BTN_LEFT, 0), (0x114, 1), (0x114, 0)]);
}
