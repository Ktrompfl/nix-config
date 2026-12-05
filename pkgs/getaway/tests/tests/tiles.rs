use getaway_tests::*;
use std::time::{Duration, Instant};

const RED: u32 = 0xffff0000;
const BLUE: u32 = 0xff0000ff;

mod k {
    pub const META: u32 = 125;
    pub const CTRL: u32 = 29;
    pub const SHIFT: u32 = 42;
    pub const LEFT: u32 = 105;
    pub const RIGHT: u32 = 106;
    pub const UP: u32 = 103;
    pub const R: u32 = 19;
}

fn chord(comp: &Compositor, mods: &[u32], code: u32) {
    let mut events: Vec<InputEvent> = mods.iter().map(|&m| key(m, true)).collect();
    events.extend([key(code, true), key(code, false)]);
    events.extend(mods.iter().rev().map(|&m| key(m, false)));
    comp.inputs(events);
}

struct App {
    c: Client,
    g: Globals,
    seat: Seat,
    wins: Vec<(Window, u32, u32)>,
}

impl App {
    fn open(&mut self, color: u32) {
        let w = Window::new(&mut self.c, &self.g, color);
        let acked = self.c.last(w.xdg_surface, "configure").unwrap().uint(0);
        self.wins.push((w, color, acked));
    }

    fn serve(&mut self) {
        self.c.ok();
        for (w, color, acked) in &mut self.wins {
            let Some(serial) = self.c.last(w.xdg_surface, "configure").map(|e| e.uint(0)) else { continue };
            if serial == *acked {
                continue;
            }
            let size = self.c.last(w.toplevel, "configure").map_or((100, 100), |e| (e.int(0), e.int(1)));
            self.c.send(w.xdg_surface, "ack_configure", args![serial]);
            let buffer = self.g.shm.buffer(&mut self.c, size, *color);
            self.c.send(w.surface, "attach", args![buffer, 0, 0]);
            self.c.send(w.surface, "damage_buffer", args![0, 0, size.0, size.1]);
            self.c.send(w.surface, "commit", args![]);
            *acked = serial;
        }
        self.c.ok();
    }

    fn size(&self, i: usize) -> (i32, i32) {
        let e = self.c.last(self.wins[i].0.toplevel, "configure").unwrap();
        (e.int(0), e.int(1))
    }

    fn wait_sizes(&mut self, sizes: &[(i32, i32)]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.serve();
            let now: Vec<_> = (0..self.wins.len()).map(|i| self.size(i)).collect();
            if now == sizes {
                return;
            }
            assert!(Instant::now() < deadline, "sizes {now:?}, expected {sizes:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn two_windows(comp: &Compositor) -> App {
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let mut a = App { c, g, seat, wins: vec![] };
    a.open(RED);
    a.open(BLUE);
    a.wait_sizes(&[(400, 600), (400, 600)]);
    a
}

fn frame(comp: &Compositor) {
    std::thread::sleep(Duration::from_millis(50));
    let mut probe = comp.connect();
    let compositor = probe.bind_latest("wl_compositor");
    let surface = probe.send(compositor, "create_surface", args![]);
    for _ in 0..2 {
        let callback = probe.send(surface, "frame", args![]);
        probe.send(surface, "commit", args![]);
        probe.wait(|e| e.is(callback, "done"));
    }
}

fn rgb(comp: &Compositor, at: (i32, i32)) -> u32 {
    comp.pixel(1, at) & 0xffffff
}

#[test]
fn an_edge_selected_with_the_user_bindings_resizes_rotates_and_hands_focus_back() {
    let comp = Compositor::with(headless::user_config());
    let mut a = two_windows(&comp);
    chord(&comp, &[k::META, k::CTRL], k::LEFT);
    chord(&comp, &[k::META, k::SHIFT], k::RIGHT);
    a.wait_sizes(&[(410, 600), (390, 600)]);
    chord(&comp, &[k::META], k::R);
    a.wait_sizes(&[(800, 307), (800, 293)]);
    chord(&comp, &[k::META, k::CTRL], k::UP);
    let deadline = Instant::now() + Duration::from_secs(5);
    while a.seat.keyboard_focus(&a.c) != Some(a.wins[0].0.surface) {
        assert!(Instant::now() < deadline, "focus stayed on {:?}", a.seat.keyboard_focus(&a.c));
        a.serve();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn keys_reach_no_client_while_an_edge_is_selected() {
    let comp = Compositor::with(headless::user_config());
    let mut a = two_windows(&comp);
    chord(&comp, &[k::META, k::CTRL], k::LEFT);
    let keyboard = a.seat.keyboard;
    chord(&comp, &[k::SHIFT], k::RIGHT);
    chord(&comp, &[k::META, k::CTRL], k::LEFT);
    chord(&comp, &[], k::LEFT);
    a.c.wait(|e| e.is(keyboard, "key") && e.uint(2) == k::LEFT);
    a.serve();
    let right = a.c.events.iter().filter(|e| e.is(keyboard, "key") && e.uint(2) == k::RIGHT).count();
    assert_eq!(right, 0, "the key pressed on the edge went nowhere");
    assert_eq!((a.size(0), a.size(1)), ((400, 600), (400, 600)));
}

#[test]
fn the_selected_edge_is_drawn_until_focus_returns_to_a_window() {
    let comp = Compositor::with(headless::user_config());
    let mut a = two_windows(&comp);
    frame(&comp);
    assert_eq!(rgb(&comp, (400, 100)), BLUE & 0xffffff);
    chord(&comp, &[k::META, k::CTRL], k::LEFT);
    a.serve();
    frame(&comp);
    assert_eq!(rgb(&comp, (400, 100)), headless::theme().selection & 0xffffff);
    assert_eq!(rgb(&comp, (396, 100)), RED & 0xffffff);
    chord(&comp, &[k::META, k::CTRL], k::LEFT);
    a.serve();
    frame(&comp);
    assert_eq!(rgb(&comp, (400, 100)), BLUE & 0xffffff);
}

#[test]
fn holding_the_modifier_frames_the_focused_window() {
    let comp = Compositor::with(headless::user_config());
    let mut a = two_windows(&comp);
    frame(&comp);
    assert_eq!(rgb(&comp, (600, 1)), BLUE & 0xffffff);
    comp.input(key(k::META, true));
    a.serve();
    frame(&comp);
    assert_eq!(rgb(&comp, (600, 1)), headless::theme().border_focused & 0xffffff, "the frame over the window");
    assert_eq!(rgb(&comp, (600, 300)), BLUE & 0xffffff, "inside it the window");
    assert_eq!(rgb(&comp, (200, 1)), RED & 0xffffff, "only the focused window");
    assert_eq!((a.size(0), a.size(1)), ((400, 600), (400, 600)), "nothing resized");
    comp.input(key(k::META, false));
    a.serve();
    frame(&comp);
    assert_eq!(rgb(&comp, (600, 1)), BLUE & 0xffffff);
}

#[test]
fn moving_the_pointer_inside_the_window_the_edge_was_taken_from_hands_focus_back() {
    let comp = Compositor::with(headless::user_config());
    let mut a = two_windows(&comp);
    let blue = a.wins[1].0.surface;
    assert_eq!(a.seat.keyboard_focus(&a.c), Some(blue));
    chord(&comp, &[k::META, k::CTRL], k::LEFT);
    a.serve();
    frame(&comp);
    assert_eq!(rgb(&comp, (400, 100)), headless::theme().selection & 0xffffff);
    comp.input(motion(1, 600.0, 300.0));
    let deadline = Instant::now() + Duration::from_secs(5);
    while a.seat.keyboard_focus(&a.c) != Some(blue) {
        assert!(Instant::now() < deadline, "focus stayed on {:?}", a.seat.keyboard_focus(&a.c));
        a.serve();
        std::thread::sleep(Duration::from_millis(5));
    }
    frame(&comp);
    assert_eq!(rgb(&comp, (400, 100)), BLUE & 0xffffff);
}
