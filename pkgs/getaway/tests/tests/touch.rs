use backend::Touch;
use getaway_tests::*;
use std::time::Duration;

const PANEL: &str = "eDP-1";

struct App {
    c: Client,
    touch: Id,
    keyboard: Seat,
    w: Window,
}

fn touch(event: Touch) -> InputEvent {
    InputEvent::Touch(event)
}

fn down(slot: u32, x: f64, y: f64) -> InputEvent {
    touch(Touch::Down { slot, x, y, output: None })
}

fn open(comp: &Compositor, color: u32) -> App {
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let keyboard = Seat::new(&mut c);
    let touch = c.send(keyboard.seat, "get_touch", args![]);
    let w = Window::new(&mut c, &g, color);
    c.ok();
    App { c, touch, keyboard, w }
}

fn with_touchscreen(options: Options) -> Compositor {
    let comp = Compositor::with(options);
    comp.input(InputEvent::Touchscreen(true));
    comp
}

fn names(app: &App) -> Vec<&str> {
    app.c.events.iter().filter(|e| e.obj == app.touch).map(|e| e.name).collect()
}

#[test]
fn the_seat_has_touch_only_while_a_touchscreen_is_present() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let seat = c.bind_latest("wl_seat");
    c.ok();
    let capabilities = |c: &mut Client| {
        c.ok();
        c.last(seat, "capabilities").unwrap().uint(0)
    };
    assert_eq!(capabilities(&mut c), 3);
    comp.input(InputEvent::Touchscreen(false));
    assert_eq!(c.count(seat, "capabilities"), 1);
    comp.input(InputEvent::Touchscreen(true));
    assert_eq!(capabilities(&mut c), 7);
    comp.input(InputEvent::Touchscreen(false));
    assert_eq!(capabilities(&mut c), 3);
    c.send(seat, "get_touch", args![]);
    c.ok();
}

#[test]
fn touches_focus_the_window_and_follow_the_finger_beyond_it() {
    let comp = with_touchscreen(Options::default());
    let mut a = open(&comp, 0xffff0000);
    let mut b = open(&comp, 0xff0000ff);
    a.c.ok();
    b.c.ok();
    assert_eq!(b.keyboard.keyboard_focus(&b.c), Some(b.w.surface));
    comp.inputs(vec![
        down(3, 0.25, 0.5),
        touch(Touch::Frame),
        touch(Touch::Motion { slot: 3, x: 0.75, y: 0.5 }),
        touch(Touch::Frame),
        touch(Touch::Up { slot: 3 }),
        touch(Touch::Frame),
        touch(Touch::Motion { slot: 3, x: 0.1, y: 0.1 }),
    ]);
    a.c.ok();
    b.c.ok();
    assert_eq!(names(&a), ["down", "frame", "motion", "frame", "up", "frame"]);
    assert!(names(&b).is_empty());
    let e = a.c.last(a.touch, "down").unwrap();
    assert_eq!((e.obj(2), e.int(3), e.fixed(4), e.fixed(5)), (Some(a.w.surface), 3, 200.0, 300.0));
    let e = a.c.last(a.touch, "motion").unwrap();
    assert_eq!((e.fixed(2), e.fixed(3)), (600.0, 300.0));
    assert_eq!(a.keyboard.keyboard_focus(&a.c), Some(a.w.surface));
}

#[test]
fn touches_land_on_the_laptop_panel_or_the_configured_output() {
    let mut comp = with_touchscreen(Options { outputs: vec![(800, 600)], ..Default::default() });
    let mut info = headless::output_info(2, (400, 400));
    info.name = PANEL.into();
    comp.add_output_info(info);
    let mut a = open(&comp, 0xffff0000);
    comp.command(&["workspace", "2"]).unwrap();
    let mut b = open(&comp, 0xff0000ff);
    comp.input(down(0, 0.5, 0.5));
    a.c.ok();
    b.c.ok();
    let (on_panel, other) = if names(&a).is_empty() { (&mut b, &mut a) } else { (&mut a, &mut b) };
    assert_eq!(on_panel.w.size, (400, 400));
    let e = on_panel.c.last(on_panel.touch, "down").unwrap();
    assert_eq!((e.fixed(4), e.fixed(5)), (200.0, 200.0));
    comp.input(touch(Touch::Down { slot: 1, x: 0.5, y: 0.5, output: Some("HEADLESS-1".into()) }));
    other.c.ok();
    let e = other.c.last(other.touch, "down").unwrap();
    assert_eq!((e.fixed(4), e.fixed(5)), (400.0, 300.0));
}

#[test]
fn touches_follow_the_output_transform() {
    for (transform, expected) in
        [("90", (600.0 * 0.75, 200.0)), ("180", (600.0, 450.0)), ("270", (150.0, 600.0)), ("flipped", (600.0, 150.0))]
    {
        let comp = with_touchscreen(Options::default());
        comp.configure(&format!("{}\noutputs.\"*\".transform = \"{transform}\"", headless::SETTINGS)).unwrap();
        let mut a = open(&comp, 0xffff0000);
        comp.input(down(0, 0.25, 0.25));
        a.c.ok();
        let e = a.c.last(a.touch, "down").unwrap();
        assert_eq!((e.fixed(4), e.fixed(5)), expected, "{transform}");
    }
}

#[test]
fn touches_end_with_the_session_and_with_their_surface() {
    let comp = with_touchscreen(Options::default());
    let mut a = open(&comp, 0xffff0000);
    comp.inputs(vec![down(0, 0.5, 0.5), touch(Touch::Frame)]);
    comp.session(false);
    a.c.ok();
    assert_eq!(names(&a), ["down", "frame", "cancel"]);
    comp.session(true);
    comp.input(touch(Touch::Up { slot: 0 }));
    comp.input(down(0, 0.5, 0.5));
    a.c.send(a.w.toplevel, "destroy", args![]);
    a.c.send(a.w.xdg_surface, "destroy", args![]);
    a.c.send(a.w.surface, "destroy", args![]);
    a.c.ok();
    let mark = names(&a).len();
    comp.input(touch(Touch::Motion { slot: 0, x: 0.2, y: 0.2 }));
    comp.input(touch(Touch::Up { slot: 0 }));
    a.c.ok();
    assert_eq!(names(&a).len(), mark);
    comp.alive_and_serving();
}

#[test]
fn touches_do_not_reach_windows_behind_the_lock() {
    let comp = with_touchscreen(Options::default());
    let mut a = open(&comp, 0xffff0000);
    let mut locker = comp.connect();
    let manager = locker.bind("ext_session_lock_manager_v1", 1);
    let lock = locker.send(manager, "lock", args![]);
    locker.wait(|e| e.is(lock, "locked"));
    comp.inputs(vec![down(0, 0.5, 0.5), touch(Touch::Frame)]);
    a.c.ok();
    assert!(names(&a).is_empty());
}

#[test]
fn touch_wakes_an_idle_session() {
    let comp = with_touchscreen(Options::default());
    let mut a = open(&comp, 0xffff0000);
    let notifier = a.c.bind("ext_idle_notifier_v1", 2);
    let idle = a.c.send(notifier, "get_idle_notification", args![30, a.keyboard.seat]);
    a.c.wait(|e| e.is(idle, "idled"));
    comp.input(down(0, 0.5, 0.5));
    a.c.wait(|e| e.is(idle, "resumed"));
    std::thread::sleep(Duration::from_millis(1));
}
