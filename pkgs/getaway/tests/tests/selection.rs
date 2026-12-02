use getaway_tests::*;
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

const LEFT: (f64, f64) = (200.0, 300.0);
const RIGHT: (f64, f64) = (600.0, 300.0);
const KEY_ESC: u32 = 1;
const COPY: u32 = 1;
const MOVE: u32 = 2;
const ASK: u32 = 4;
const TEXT: &str = "text/plain;charset=utf-8";

struct App {
    c: Client,
    seat: Seat,
    w: Window,
    dm: Id,
    dev: Id,
    pm: Id,
    pdev: Id,
}

impl App {
    fn new(comp: &Compositor, color: u32) -> App {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let seat = Seat::new(&mut c);
        let dm = c.bind_latest("wl_data_device_manager");
        let dev = c.send(dm, "get_data_device", args![seat.seat]);
        let pm = c.bind_latest("zwp_primary_selection_device_manager_v1");
        let pdev = c.send(pm, "get_device", args![seat.seat]);
        let w = Window::new(&mut c, &g, color);
        c.ok();
        App { c, seat, w, dm, dev, pm, pdev }
    }

    fn source(&mut self, mimes: &[&str]) -> Id {
        let s = self.c.send(self.dm, "create_data_source", args![]);
        for m in mimes {
            self.c.send(s, "offer", args![*m]);
        }
        s
    }

    fn primary_source(&mut self, mimes: &[&str]) -> Id {
        let s = self.c.send(self.pm, "create_source", args![]);
        for m in mimes {
            self.c.send(s, "offer", args![*m]);
        }
        s
    }
}

struct Control {
    c: Client,
    m: Id,
    dev: Id,
    mark: usize,
}

impl Control {
    fn new(comp: &Compositor) -> Control {
        let mut c = comp.connect();
        let seat = c.bind_latest("wl_seat");
        let m = c.bind("ext_data_control_manager_v1", 1);
        c.ok();
        let mark = c.mark();
        let dev = c.send(m, "get_data_device", args![seat]);
        c.ok();
        Control { c, m, dev, mark }
    }

    fn source(&mut self, mimes: &[&str]) -> Id {
        let s = self.c.send(self.m, "create_data_source", args![]);
        for m in mimes {
            self.c.send(s, "offer", args![*m]);
        }
        s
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

fn sync(clients: &mut [&mut Client]) {
    for c in clients {
        c.ok();
    }
}

fn of(c: &Client, obj: Id, from: usize) -> Vec<&Event> {
    c.since(from).iter().filter(|e| e.obj == obj).collect()
}

fn names(events: &[&Event]) -> Vec<&'static str> {
    events.iter().map(|e| e.name).collect()
}

fn focus(comp: &Compositor, app: &mut App, to: (f64, f64)) -> u32 {
    at(comp, to);
    comp.tap_key(KEY_A);
    app.c.ok();
    assert_eq!(app.seat.keyboard_focus(&app.c), Some(app.w.surface));
    app.c.last(app.seat.keyboard, "key").expect("key event").uint(0)
}

fn last_selection(c: &Client, device: Id, event: &str) -> Option<Option<Id>> {
    c.last(device, event).map(|e| e.obj(0))
}

fn mimes(c: &Client, offer: Id) -> Vec<String> {
    c.find(offer, "offer").iter().map(|e| e.str(0).unwrap().to_owned()).collect()
}

fn pipe() -> (OwnedFd, OwnedFd) {
    let (r, w) = std::io::pipe().unwrap();
    (r.into(), w.into())
}

fn read_all(fd: OwnedFd) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut file = File::from(fd);
    let mut out = vec![];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "pipe never reached EOF; got {:?}", String::from_utf8_lossy(&out));
        let timeout = rustix::event::Timespec::try_from(left).unwrap();
        let mut pfd = [rustix::event::PollFd::new(&file, rustix::event::PollFlags::IN)];
        if rustix::event::poll(&mut pfd, Some(&timeout)).unwrap() == 0 {
            continue;
        }
        let mut buf = [0u8; 4096];
        match file.read(&mut buf).unwrap() {
            0 => return out,
            n => out.extend_from_slice(&buf[..n]),
        }
    }
}

fn serve(c: &mut Client, source: Id, data: &[u8]) -> String {
    c.ok();
    let i = c.events.iter().rposition(|e| e.is(source, "send")).expect("source got no send request");
    let mime = c.events[i].str(0).unwrap().to_owned();
    let Value::Fd(fd) = std::mem::replace(&mut c.events[i].args[1], Value::Int(-1)) else { panic!("send without fd") };
    File::from(fd).write_all(data).unwrap();
    mime
}

fn transfer(rc: &mut Client, offer: Id, mime: &str, sc: &mut Client, source: Id, data: &[u8]) -> Vec<u8> {
    let (r, w) = pipe();
    rc.send(offer, "receive", args![mime, w]);
    rc.ok();
    assert_eq!(serve(sc, source, data), mime);
    read_all(r)
}

#[test]
fn clipboard_transfers_data_from_the_source_to_the_focused_client() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut a, LEFT);
    let source = a.source(&[TEXT, "text/html"]);
    a.c.send(a.dev, "set_selection", args![source, serial]);
    a.c.ok();
    let own = last_selection(&a.c, a.dev, "selection").flatten().expect("the setter sees its own selection");
    assert_eq!(mimes(&a.c, own), [TEXT, "text/html"]);
    let mb = b.c.mark();
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    let events = of(&b.c, b.dev, mb);
    assert_eq!(names(&events), ["data_offer", "selection"]);
    let offer = events[0].obj(0).unwrap();
    assert_eq!(events[1].obj(0), Some(offer));
    assert_eq!(mimes(&b.c, offer), [TEXT, "text/html"]);
    let data = transfer(&mut b.c, offer, TEXT, &mut a.c, source, b"hello clipboard");
    assert_eq!(data, b"hello clipboard");
    let data = transfer(&mut b.c, offer, "text/html", &mut a.c, source, b"<b>hi</b>");
    assert_eq!(data, b"<b>hi</b>");
}

#[test]
fn selection_reaches_a_client_only_when_it_gains_keyboard_focus() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut a, LEFT);
    b.c.ok();
    let mb = b.c.mark();
    let source = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![source, serial]);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(names(&of(&b.c, b.dev, mb)), Vec::<&str>::new(), "unfocused client was told about the selection");
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    assert!(matches!(last_selection(&b.c, b.dev, "selection"), Some(Some(_))));
    let mb = b.c.mark();
    at(&comp, LEFT);
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    let again = of(&b.c, b.dev, mb);
    assert_eq!(names(&again), ["data_offer", "selection"], "a fresh offer on every focus gain");
}

#[test]
fn replacing_the_selection_cancels_the_previous_source() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut a, LEFT);
    let first = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![first, serial]);
    a.c.ok();
    let serial = focus(&comp, &mut b, RIGHT);
    let second = b.source(&["text/uri-list"]);
    b.c.send(b.dev, "set_selection", args![second, serial]);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(a.c.count(first, "cancelled"), 1);
    at(&comp, LEFT);
    sync(&mut [&mut a.c, &mut b.c]);
    let offer = last_selection(&a.c, a.dev, "selection").flatten().unwrap();
    assert_eq!(mimes(&a.c, offer), ["text/uri-list"]);
    assert_eq!(b.c.count(second, "cancelled"), 0);
}

#[test]
fn destroying_the_source_or_setting_null_clears_the_selection() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut b, RIGHT);
    let s = b.source(&[TEXT]);
    b.c.send(b.dev, "set_selection", args![s, serial]);
    b.c.ok();
    assert!(matches!(last_selection(&b.c, b.dev, "selection"), Some(Some(_))));
    b.c.send(s, "destroy", args![]);
    b.c.ok();
    assert_eq!(last_selection(&b.c, b.dev, "selection"), Some(None));
    let s = b.source(&[TEXT]);
    b.c.send(b.dev, "set_selection", args![s, serial]);
    b.c.ok();
    b.c.send(b.dev, "set_selection", args![None::<Id>, serial]);
    b.c.ok();
    assert_eq!(last_selection(&b.c, b.dev, "selection"), Some(None));
    assert_eq!(b.c.count(s, "cancelled"), 1);
    at(&comp, LEFT);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(last_selection(&a.c, a.dev, "selection"), Some(None));
}

#[test]
fn offers_of_a_destroyed_source_stay_harmless() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut a, LEFT);
    let s = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![s, serial]);
    a.c.ok();
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    let offer = last_selection(&b.c, b.dev, "selection").flatten().unwrap();
    drop(a);
    b.c.ok();
    let (r, w) = pipe();
    b.c.send(offer, "receive", args![TEXT, w]);
    b.c.ok();
    assert_eq!(read_all(r), b"");
    b.c.send(offer, "destroy", args![]);
    b.c.ok();
    comp.alive_and_serving();
}

#[test]
fn set_selection_from_an_unfocused_client_is_ignored() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut a, LEFT);
    let s = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![s, serial]);
    a.c.ok();
    focus(&comp, &mut b, RIGHT);
    let mb = b.c.mark();
    let s2 = a.source(&["text/html"]);
    a.c.send(a.dev, "set_selection", args![s2, serial]);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(names(&of(&b.c, b.dev, mb)), Vec::<&str>::new());
    assert_eq!(a.c.count(s, "cancelled"), 0, "the valid selection was replaced");
}

#[test]
fn set_selection_with_an_invalid_serial_is_ignored() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut a, LEFT);
    let mut ctl = Control::new(&comp);
    let m = ctl.c.mark();
    let s = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![s, serial.wrapping_add(10_000)]);
    sync(&mut [&mut a.c, &mut b.c, &mut ctl.c]);
    assert_eq!(names(&of(&ctl.c, ctl.dev, m)), Vec::<&str>::new(), "selection changed with a bogus serial");
}

#[test]
fn reusing_a_source_is_ignored_since_firefox_does_it_on_every_copy() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let serial = focus(&comp, &mut a, LEFT);
    let mut ctl = Control::new(&comp);
    let s = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![s, serial]);
    sync(&mut [&mut a.c, &mut ctl.c]);
    let m = ctl.c.mark();
    a.c.send(a.dev, "set_selection", args![s, serial]);
    sync(&mut [&mut a.c, &mut ctl.c]);
    assert_eq!(names(&of(&ctl.c, ctl.dev, m)), Vec::<&str>::new(), "the reused source changed nothing");
    assert_eq!(a.c.count(s, "cancelled"), 0, "the selection is still the source");
    let ignored = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![ignored, serial.wrapping_add(10_000)]);
    a.c.send(a.dev, "set_selection", args![ignored, serial]);
    a.c.ok();
}

#[test]
fn a_drag_source_cannot_become_the_selection() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let serial = focus(&comp, &mut a, LEFT);
    let s = a.source(&[TEXT]);
    a.c.send(s, "set_actions", args![COPY]);
    a.c.send(a.dev, "set_selection", args![s, serial]);
    a.c.expect_error(s, "wl_data_source", "error.invalid_source");
    comp.alive_and_serving();
}

#[test]
fn set_selection_with_a_source_of_another_protocol_does_not_clear_the_selection() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut a, LEFT);
    let s = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![s, serial]);
    a.c.ok();
    let mut ctl = Control::new(&comp);
    let m = ctl.c.mark();
    let foreign = a.primary_source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![foreign, serial]);
    let ok = a.c.try_roundtrip();
    ctl.c.ok();
    b.c.ok();
    if !ok {
        let error = a.c.error.clone().expect("connection ended without an error");
        assert_eq!((error.object, error.code), (DISPLAY, a.c.value("wl_display", "error.invalid_object")), "{error:?}");
        return comp.alive_and_serving();
    }
    assert_eq!(names(&of(&ctl.c, ctl.dev, m)), Vec::<&str>::new(), "the selection was cleared by a foreign source");
}

#[test]
fn primary_selection_transfers_data_independently_of_the_clipboard() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut a, LEFT);
    let s = a.primary_source(&[TEXT]);
    a.c.send(a.pdev, "set_selection", args![s, serial]);
    a.c.ok();
    let mb = b.c.mark();
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    let p = of(&b.c, b.pdev, mb);
    assert_eq!(names(&p), ["data_offer", "selection"]);
    let offer = p[1].obj(0).unwrap();
    assert_eq!(mimes(&b.c, offer), [TEXT]);
    assert_eq!(last_selection(&b.c, b.dev, "selection"), Some(None), "primary leaked into the clipboard");
    assert_eq!(transfer(&mut b.c, offer, TEXT, &mut a.c, s, b"primary"), b"primary");
    let serial = focus(&comp, &mut b, RIGHT);
    let s2 = b.primary_source(&["text/html"]);
    b.c.send(b.pdev, "set_selection", args![s2, serial]);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(a.c.count(s, "cancelled"), 1);
}

#[test]
fn data_control_device_starts_with_empty_selections() {
    let comp = Compositor::new();
    let ctl = Control::new(&comp);
    let events = of(&ctl.c, ctl.dev, ctl.mark);
    let summary: Vec<(&str, Option<Id>)> = events.iter().map(|e| (e.name, e.obj(0))).collect();
    assert_eq!(summary, [("selection", None), ("primary_selection", None)]);
}

#[test]
fn data_control_sees_both_selections_without_focus_and_reads_them() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    let serial = focus(&comp, &mut a, LEFT);
    let mut ctl = Control::new(&comp);
    let m = ctl.c.mark();
    let s = a.source(&[TEXT]);
    a.c.send(a.dev, "set_selection", args![s, serial]);
    let p = a.primary_source(&["text/html"]);
    a.c.send(a.pdev, "set_selection", args![p, serial]);
    sync(&mut [&mut a.c, &mut ctl.c]);
    let events = of(&ctl.c, ctl.dev, m);
    assert_eq!(names(&events), ["data_offer", "selection", "data_offer", "primary_selection"]);
    let clip = events[1].obj(0).unwrap();
    let primary = events[3].obj(0).unwrap();
    assert_eq!(events[0].obj(0), Some(clip));
    assert_eq!(mimes(&ctl.c, clip), [TEXT]);
    assert_eq!(mimes(&ctl.c, primary), ["text/html"]);
    assert_eq!(transfer(&mut ctl.c, clip, TEXT, &mut a.c, s, b"clip"), b"clip");
    assert_eq!(transfer(&mut ctl.c, primary, "text/html", &mut a.c, p, b"prim"), b"prim");
}

#[test]
fn data_control_sets_the_clipboard_and_primary_for_the_focused_client() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    focus(&comp, &mut a, LEFT);
    let mut ctl = Control::new(&comp);
    let s = ctl.source(&[TEXT]);
    ctl.c.send(ctl.dev, "set_selection", args![s]);
    let p = ctl.source(&["text/html"]);
    ctl.c.send(ctl.dev, "set_primary_selection", args![p]);
    sync(&mut [&mut ctl.c, &mut a.c]);
    let offer = last_selection(&a.c, a.dev, "selection").flatten().expect("clipboard offer");
    assert_eq!(mimes(&a.c, offer), [TEXT]);
    assert_eq!(transfer(&mut a.c, offer, TEXT, &mut ctl.c, s, b"from control"), b"from control");
    let poffer = last_selection(&a.c, a.pdev, "selection").flatten().expect("primary offer");
    assert_eq!(mimes(&a.c, poffer), ["text/html"]);
    assert_eq!(transfer(&mut a.c, poffer, "text/html", &mut ctl.c, p, b"primary"), b"primary");
}

#[test]
fn data_control_replacing_or_clearing_cancels_its_sources() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    focus(&comp, &mut a, LEFT);
    let mut ctl = Control::new(&comp);
    let first = ctl.source(&[TEXT]);
    ctl.c.send(ctl.dev, "set_selection", args![first]);
    let second = ctl.source(&[TEXT]);
    ctl.c.send(ctl.dev, "set_selection", args![second]);
    ctl.c.ok();
    assert_eq!((ctl.c.count(first, "cancelled"), ctl.c.count(second, "cancelled")), (1, 0));
    ctl.c.send(ctl.dev, "set_selection", args![None::<Id>]);
    sync(&mut [&mut ctl.c, &mut a.c]);
    assert_eq!(ctl.c.count(second, "cancelled"), 1);
    assert_eq!(last_selection(&a.c, a.dev, "selection"), Some(None));
    let third = ctl.source(&[TEXT]);
    ctl.c.send(ctl.dev, "set_selection", args![third]);
    sync(&mut [&mut ctl.c, &mut a.c]);
    assert!(matches!(last_selection(&a.c, a.dev, "selection"), Some(Some(_))));
    ctl.c.send(third, "destroy", args![]);
    sync(&mut [&mut ctl.c, &mut a.c]);
    assert_eq!(last_selection(&a.c, a.dev, "selection"), Some(None), "destroyed control source still selected");
    assert_eq!(last_selection(&ctl.c, ctl.dev, "selection"), Some(None));
}

#[test]
fn data_control_offer_after_set_selection_is_invalid_offer() {
    let comp = Compositor::new();
    let mut ctl = Control::new(&comp);
    let s = ctl.source(&[TEXT]);
    ctl.c.send(ctl.dev, "set_selection", args![s]);
    ctl.c.send(s, "offer", args!["text/html"]);
    ctl.c.expect_error(s, "ext_data_control_source_v1", "error.invalid_offer");
    comp.alive_and_serving();
}

#[test]
fn data_control_reused_source_is_used_source() {
    for request in ["set_selection", "set_primary_selection"] {
        let comp = Compositor::new();
        let mut ctl = Control::new(&comp);
        let s = ctl.source(&[TEXT]);
        ctl.c.send(ctl.dev, "set_selection", args![s]);
        ctl.c.send(ctl.dev, request, args![s]);
        ctl.c.expect_error(ctl.dev, "ext_data_control_device_v1", "error.used_source");
        comp.alive_and_serving();
    }
}

#[test]
fn data_control_rejects_a_source_of_another_protocol_without_clearing() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    focus(&comp, &mut a, LEFT);
    let mut ctl = Control::new(&comp);
    let s = ctl.source(&[TEXT]);
    ctl.c.send(ctl.dev, "set_selection", args![s]);
    sync(&mut [&mut ctl.c, &mut a.c]);
    let m = a.c.mark();
    let dm = ctl.c.bind_latest("wl_data_device_manager");
    let foreign = ctl.c.send(dm, "create_data_source", args![]);
    ctl.c.send(ctl.dev, "set_selection", args![foreign]);
    let ok = ctl.c.try_roundtrip();
    a.c.ok();
    if !ok {
        let error = ctl.c.error.clone().expect("connection ended without an error");
        assert_eq!(
            (error.object, error.code),
            (DISPLAY, ctl.c.value("wl_display", "error.invalid_object")),
            "{error:?}"
        );
        return comp.alive_and_serving();
    }
    assert_eq!(names(&of(&a.c, a.dev, m)), Vec::<&str>::new(), "the selection was cleared by a foreign source");
}

#[test]
fn data_control_client_dying_clears_its_selection() {
    let comp = Compositor::new();
    let mut a = App::new(&comp, 0xff0000ff);
    focus(&comp, &mut a, LEFT);
    let mut ctl = Control::new(&comp);
    let s = ctl.source(&[TEXT]);
    ctl.c.send(ctl.dev, "set_selection", args![s]);
    sync(&mut [&mut ctl.c, &mut a.c]);
    drop(ctl);
    a.c.ok();
    assert_eq!(last_selection(&a.c, a.dev, "selection"), Some(None));
    comp.alive_and_serving();
}

struct Drag {
    a: App,
    b: App,
    source: Id,
}

fn drag(comp: &Compositor, actions: Option<u32>, mimes: &[&str]) -> Drag {
    let (mut a, mut b) = two(comp);
    at(comp, LEFT);
    comp.input(button(BTN_LEFT, true));
    a.c.ok();
    let serial = a.c.last(a.seat.pointer, "button").unwrap().uint(0);
    let source = a.source(mimes);
    if let Some(actions) = actions {
        a.c.send(source, "set_actions", args![actions]);
    }
    a.c.send(a.dev, "start_drag", args![source, a.w.surface, None::<Id>, serial]);
    a.c.ok();
    at(comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    Drag { a, b, source }
}

fn drag_offer(d: &Drag) -> (Id, u32) {
    let e = d.b.c.last(d.b.dev, "enter").expect("drag entered B");
    (e.obj(4).expect("enter carries an offer"), e.uint(0))
}

#[test]
fn drag_and_drop_negotiates_an_action_and_transfers_data() {
    let comp = Compositor::new();
    let mut d = drag(&comp, Some(COPY | MOVE), &[TEXT]);
    let enter = d.b.c.last(d.b.dev, "enter").unwrap();
    assert_eq!((enter.obj(1), enter.fixed(2), enter.fixed(3)), (Some(d.b.w.surface), 200.0, 300.0));
    let (offer, serial) = drag_offer(&d);
    assert_eq!(mimes(&d.b.c, offer), [TEXT]);
    assert_eq!(d.b.c.last(offer, "source_actions").map(|e| e.uint(0)), Some(COPY | MOVE));
    let ma = d.a.c.mark();
    d.b.c.send(offer, "accept", args![serial, TEXT]);
    d.b.c.send(offer, "set_actions", args![COPY | MOVE, MOVE]);
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    assert_eq!(d.b.c.last(offer, "action").map(|e| e.uint(0)), Some(MOVE));
    let src: Vec<(&str, String)> = of(&d.a.c, d.source, ma)
        .iter()
        .map(|e| match e.name {
            "target" => ("target", e.str(0).unwrap_or("").to_owned()),
            "action" => ("action", e.uint(0).to_string()),
            n => (n, String::new()),
        })
        .collect();
    assert_eq!(src, [("target", TEXT.to_owned()), ("action", MOVE.to_string())]);
    at(&comp, (610.0, 310.0));
    d.b.c.ok();
    assert_eq!(d.b.c.last(d.b.dev, "motion").map(|e| (e.fixed(1), e.fixed(2))), Some((210.0, 310.0)));
    let mb = d.b.c.mark();
    comp.input(button(BTN_LEFT, false));
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    assert_eq!(names(&of(&d.b.c, d.b.dev, mb)), ["drop", "leave"]);
    assert_eq!(d.a.c.count(d.source, "dnd_drop_performed"), 1);
    assert_eq!(transfer(&mut d.b.c, offer, TEXT, &mut d.a.c, d.source, b"dropped"), b"dropped");
    d.b.c.send(offer, "finish", args![]);
    d.b.c.send(offer, "destroy", args![]);
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    assert_eq!(d.a.c.count(d.source, "dnd_finished"), 1);
    assert_eq!(d.a.c.count(d.source, "cancelled"), 0);
}

#[test]
fn ask_is_resolved_by_the_target_after_the_drop() {
    let comp = Compositor::new();
    let mut d = drag(&comp, Some(COPY | ASK), &[TEXT]);
    let (offer, serial) = drag_offer(&d);
    d.b.c.send(offer, "accept", args![serial, TEXT]);
    d.b.c.send(offer, "set_actions", args![COPY | ASK, ASK]);
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    assert_eq!(d.b.c.last(offer, "action").map(|e| e.uint(0)), Some(ASK));
    comp.input(button(BTN_LEFT, false));
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    let ma = d.a.c.mark();
    d.b.c.send(offer, "set_actions", args![COPY, COPY]);
    d.b.c.send(offer, "finish", args![]);
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    let src: Vec<(&str, u32)> =
        of(&d.a.c, d.source, ma).iter().map(|e| (e.name, if e.name == "action" { e.uint(0) } else { 0 })).collect();
    assert_eq!(src, [("action", COPY), ("dnd_finished", 0)]);
}

#[test]
fn dropping_without_an_accepted_mime_cancels_the_source() {
    let comp = Compositor::new();
    let mut d = drag(&comp, Some(COPY), &[TEXT]);
    let (offer, serial) = drag_offer(&d);
    d.b.c.send(offer, "accept", args![serial, None::<&str>]);
    d.b.c.send(offer, "set_actions", args![COPY, COPY]);
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    let mb = d.b.c.mark();
    comp.input(button(BTN_LEFT, false));
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    assert_eq!(names(&of(&d.b.c, d.b.dev, mb)), ["leave"]);
    assert_eq!(d.a.c.count(d.source, "cancelled"), 1);
    assert_eq!(d.a.c.count(d.source, "dnd_drop_performed"), 0);
}

#[test]
fn destroying_a_dropped_offer_without_finish_cancels_the_source() {
    let comp = Compositor::new();
    let mut d = drag(&comp, Some(COPY), &[TEXT]);
    let (offer, serial) = drag_offer(&d);
    d.b.c.send(offer, "accept", args![serial, TEXT]);
    d.b.c.send(offer, "set_actions", args![COPY, COPY]);
    d.b.c.ok();
    comp.input(button(BTN_LEFT, false));
    d.b.c.ok();
    d.b.c.send(offer, "destroy", args![]);
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    assert_eq!(d.a.c.count(d.source, "dnd_drop_performed"), 1);
    assert_eq!(d.a.c.count(d.source, "cancelled"), 1);
}

#[test]
fn drag_pauses_pointer_events_and_restores_focus_afterwards() {
    let comp = Compositor::new();
    let mut d = drag(&comp, Some(COPY), &[TEXT]);
    assert_eq!(d.a.seat.pointer_focus(&d.a.c), None, "the origin keeps pointer focus during a drag");
    assert_eq!(d.b.seat.pointer_focus(&d.b.c), None, "the target got wl_pointer focus during a drag");
    let mb = d.b.c.mark();
    comp.input(wheel());
    d.b.c.ok();
    assert_eq!(of(&d.b.c, d.b.seat.pointer, mb).len(), 0, "scroll during a drag reached the target");
    comp.input(button(BTN_LEFT, false));
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    assert_eq!(d.b.seat.pointer_focus(&d.b.c), Some(d.b.w.surface));
}

fn wheel() -> InputEvent {
    InputEvent::Scroll(backend::Scroll {
        source: backend::Scroll::WHEEL,
        axes: [Some(backend::ScrollAxis { value: 10.0, value120: 120, inverted: false }), None],
    })
}

#[test]
fn escape_cancels_a_drag() {
    let comp = Compositor::new();
    let mut d = drag(&comp, Some(COPY), &[TEXT]);
    let mb = d.b.c.mark();
    comp.tap_key(KEY_ESC);
    sync(&mut [&mut d.b.c, &mut d.a.c]);
    assert_eq!(names(&of(&d.b.c, d.b.dev, mb)), ["leave"]);
    assert_eq!(d.a.c.count(d.source, "cancelled"), 1);
    let keys = of(&d.b.c, d.b.seat.keyboard, mb)
        .iter()
        .chain(of(&d.a.c, d.a.seat.keyboard, 0).iter())
        .filter(|e| e.name == "key" && e.uint(2) == KEY_ESC)
        .count();
    assert_eq!(keys, 0, "the escape press leaked to a client");
    comp.input(button(BTN_LEFT, false));
    d.b.c.ok();
    assert_eq!(d.b.c.count(d.b.dev, "drop"), 0);
}

#[test]
fn anonymous_drag_stays_within_the_origin_client() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    at(&comp, LEFT);
    comp.input(button(BTN_LEFT, true));
    a.c.ok();
    let serial = a.c.last(a.seat.pointer, "button").unwrap().uint(0);
    a.c.send(a.dev, "start_drag", args![None::<Id>, a.w.surface, None::<Id>, serial]);
    a.c.ok();
    let enter = a.c.last(a.dev, "enter").expect("origin entered");
    assert_eq!(enter.obj(4), None);
    let mb = b.c.mark();
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(names(&of(&b.c, b.dev, mb)), Vec::<&str>::new(), "an anonymous drag entered another client");
    assert_eq!(a.c.count(a.dev, "leave"), 1);
    comp.input(button(BTN_LEFT, false));
    sync(&mut [&mut a.c, &mut b.c]);
}

#[test]
fn start_drag_without_a_held_button_cancels_the_source() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    let serial = focus(&comp, &mut a, LEFT);
    let s = a.source(&[TEXT]);
    a.c.send(a.dev, "start_drag", args![s, a.w.surface, None::<Id>, serial]);
    a.c.ok();
    assert_eq!(a.c.count(s, "cancelled"), 1);
    assert_eq!(a.c.count(a.dev, "enter"), 0);
    let mb = b.c.mark();
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(names(&of(&b.c, b.dev, mb)).iter().filter(|n| **n == "enter").count(), 0);
    assert_eq!(b.seat.pointer_focus(&b.c), Some(b.w.surface));
}

#[test]
fn start_drag_with_a_wrong_serial_is_rejected() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    at(&comp, LEFT);
    comp.input(button(BTN_LEFT, true));
    a.c.ok();
    let serial = a.c.last(a.seat.pointer, "button").unwrap().uint(0);
    let s = a.source(&[TEXT]);
    a.c.send(a.dev, "start_drag", args![s, a.w.surface, None::<Id>, serial.wrapping_add(10_000)]);
    a.c.ok();
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(b.c.count(b.dev, "enter"), 0, "drag started with a bogus serial");
}

#[test]
fn start_drag_from_a_surface_without_the_grab_is_rejected() {
    let comp = Compositor::new();
    let (mut a, mut b) = two(&comp);
    at(&comp, LEFT);
    comp.input(button(BTN_LEFT, true));
    a.c.ok();
    let serial = a.c.last(a.seat.pointer, "button").unwrap().uint(0);
    let g = Globals::new(&mut a.c);
    let other = g.surface(&mut a.c);
    let s = a.source(&[TEXT]);
    a.c.send(a.dev, "start_drag", args![s, other, None::<Id>, serial]);
    a.c.ok();
    at(&comp, RIGHT);
    sync(&mut [&mut a.c, &mut b.c]);
    assert_eq!(b.c.count(b.dev, "enter"), 0, "drag started from a surface without the implicit grab");
}

#[test]
fn finish_before_drop_is_invalid_finish() {
    let comp = Compositor::new();
    let mut d = drag(&comp, Some(COPY), &[TEXT]);
    let (offer, serial) = drag_offer(&d);
    d.b.c.send(offer, "accept", args![serial, TEXT]);
    d.b.c.send(offer, "finish", args![]);
    d.b.c.expect_error(offer, "wl_data_offer", "error.invalid_finish");
    comp.input(button(BTN_LEFT, false));
    d.a.c.ok();
    assert_eq!(d.a.c.count(d.source, "cancelled"), 1, "drag to a dead client was not cancelled");
    comp.alive_and_serving();
}

#[test]
fn offer_set_actions_rejects_bad_masks_and_preferences() {
    for (actions, preferred, code) in
        [(8u32, 0u32, "error.invalid_action_mask"), (COPY | MOVE, COPY | MOVE, "error.invalid_action")]
    {
        let comp = Compositor::new();
        let mut d = drag(&comp, Some(COPY | MOVE), &[TEXT]);
        let (offer, _) = drag_offer(&d);
        d.b.c.send(offer, "set_actions", args![actions, preferred]);
        d.b.c.expect_error(offer, "wl_data_offer", code);
        comp.input(button(BTN_LEFT, false));
        comp.alive_and_serving();
    }
}

#[test]
fn source_set_actions_twice_or_with_unknown_bits_is_an_error() {
    for (second, code) in [(Some(COPY), "error.invalid_source"), (None, "error.invalid_action_mask")] {
        let comp = Compositor::new();
        let mut a = App::new(&comp, 0xff0000ff);
        let s = a.source(&[TEXT]);
        match second {
            Some(actions) => {
                a.c.send(s, "set_actions", args![COPY]);
                a.c.send(s, "set_actions", args![actions]);
            }
            None => {
                a.c.send(s, "set_actions", args![16u32]);
            }
        }
        a.c.expect_error(s, "wl_data_source", code);
        comp.alive_and_serving();
    }
}

#[test]
fn source_client_dying_mid_drag_ends_the_drag_for_the_target() {
    let comp = Compositor::new();
    let d = drag(&comp, Some(COPY), &[TEXT]);
    let Drag { a, mut b, .. } = d;
    let mb = b.c.mark();
    drop(a);
    b.c.ok();
    let dnd: Vec<&str> = names(&of(&b.c, b.dev, mb))
        .into_iter()
        .filter(|n| matches!(*n, "enter" | "leave" | "motion" | "drop"))
        .collect();
    assert_eq!(dnd, ["leave"]);
    comp.input(button(BTN_LEFT, false));
    at(&comp, (700.0, 300.0));
    b.c.ok();
    assert_eq!(b.seat.pointer_focus(&b.c), Some(b.w.surface));
    assert_eq!(b.c.count(b.dev, "drop"), 0);
    comp.alive_and_serving();
}

#[test]
fn destroying_the_source_mid_drag_ends_the_drag() {
    let comp = Compositor::new();
    let mut d = drag(&comp, Some(COPY), &[TEXT]);
    let mb = d.b.c.mark();
    d.a.c.send(d.source, "destroy", args![]);
    sync(&mut [&mut d.a.c, &mut d.b.c]);
    assert_eq!(names(&of(&d.b.c, d.b.dev, mb)), ["leave"]);
    comp.input(button(BTN_LEFT, false));
    sync(&mut [&mut d.a.c, &mut d.b.c]);
    assert_eq!(d.b.c.count(d.b.dev, "drop"), 0);
    comp.alive_and_serving();
}

#[test]
fn target_client_dying_mid_drag_cancels_the_source_on_release() {
    let comp = Compositor::new();
    let d = drag(&comp, Some(COPY), &[TEXT]);
    let Drag { mut a, b, source } = d;
    let (offer, serial) = {
        let e = b.c.last(b.dev, "enter").unwrap();
        (e.obj(4).unwrap(), e.uint(0))
    };
    let mut b = b;
    b.c.send(offer, "accept", args![serial, TEXT]);
    b.c.send(offer, "set_actions", args![COPY, COPY]);
    b.c.ok();
    drop(b);
    a.c.ok();
    comp.input(button(BTN_LEFT, false));
    a.c.ok();
    assert_eq!(a.c.count(source, "dnd_drop_performed"), 0);
    assert_eq!(a.c.count(source, "cancelled"), 1);
    comp.alive_and_serving();
}
