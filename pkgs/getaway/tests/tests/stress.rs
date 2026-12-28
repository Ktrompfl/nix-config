use getaway_tests::{headless::output_info, *};
use std::{
    io::{ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    sync::{
        RwLock, RwLockReadGuard, RwLockWriteGuard,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

const RED: u32 = 0xffff0000;
const GREEN: u32 = 0xff00ff00;
const BLUE: u32 = 0xff0000ff;
const YELLOW: u32 = 0xffffff00;
const KEY_S: u32 = 31;

static GATE: RwLock<()> = RwLock::new(());

fn shared() -> RwLockReadGuard<'static, ()> {
    GATE.read().unwrap_or_else(|e| e.into_inner())
}

fn exclusive() -> RwLockWriteGuard<'static, ()> {
    GATE.write().unwrap_or_else(|e| e.into_inner())
}

fn open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().count()
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn rgb(comp: &Compositor, at: (i32, i32)) -> u32 {
    comp.pixel(1, at) & 0xffffff
}

fn fired(c: &Client, since: usize, obj: Id, name: &str) -> usize {
    c.since(since).iter().filter(|e| e.is(obj, name)).count()
}

fn message(id: u32, opcode: u16, words: &[u32]) -> Vec<u8> {
    let mut bytes = id.to_ne_bytes().to_vec();
    bytes.extend(((((words.len() * 4 + 8) as u32) << 16) | u32::from(opcode)).to_ne_bytes());
    words.iter().for_each(|w| bytes.extend(w.to_ne_bytes()));
    bytes
}

fn latest_cfg(c: &Client, w: &Window) -> Option<(u32, (i32, i32))> {
    let i = c.events.iter().rposition(|e| e.is(w.xdg_surface, "configure"))?;
    let previous = c.events[..i].iter().rev().take_while(|e| !e.is(w.xdg_surface, "configure"));
    let size = previous.into_iter().find(|e| e.is(w.toplevel, "configure")).map_or((0, 0), |e| (e.int(0), e.int(1)));
    Some((c.events[i].uint(0), size))
}

struct App {
    c: Client,
    g: Globals,
    w: Window,
    color: u32,
    acked: u32,
}

impl App {
    fn new(comp: &Compositor, color: u32) -> App {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let w = Window::new(&mut c, &g, color);
        let acked = c.find(w.xdg_surface, "configure")[0].uint(0);
        App { c, g, w, color, acked }
    }

    fn pump(&mut self) {
        self.c.ok();
        let Some((serial, size)) = latest_cfg(&self.c, &self.w) else { return };
        if serial == self.acked {
            return;
        }
        self.acked = serial;
        self.c.send(self.w.xdg_surface, "ack_configure", args![serial]);
        if size.0 > 0 && size.1 > 0 {
            self.w.size = size;
        }
        let buffer = self.g.shm.buffer(&mut self.c, self.w.size, self.color);
        self.c.send(self.w.surface, "attach", args![buffer, 0, 0]);
        self.c.send(self.w.surface, "damage_buffer", args![0, 0, self.w.size.0, self.w.size.1]);
        self.c.send(self.w.surface, "commit", args![]);
    }

    fn present(&mut self) {
        let frame = self.c.send(self.w.surface, "frame", args![]);
        self.c.send(self.w.surface, "commit", args![]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.c.count(frame, "done") == 0 {
            assert!(Instant::now() < deadline, "the window is never presented");
            self.pump();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn manual() -> Compositor {
    Compositor::with(Options { manual_vblank: true, ..Default::default() })
}

fn next_frame(comp: &Compositor, c: &mut Client) {
    let n = comp.presented();
    comp.vblank(1);
    c.roundtrip();
    comp.wait_presented(n);
}

fn flip_until(comp: &Compositor, c: &mut Client, callback: Id) {
    for _ in 0..50 {
        comp.vblank(1);
        c.roundtrip();
        if c.count(callback, "done") > 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("frame callback never fired");
}

fn map_manual(comp: &Compositor, c: &mut Client, g: &Globals, color: u32) -> Window {
    let mut w = Window::unmapped(c, g);
    let (serial, size, _) = w.configure(c);
    c.send(w.xdg_surface, "ack_configure", args![serial]);
    let buffer = g.shm.buffer(c, size, color);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    flip_until(comp, c, frame);
    w.size = size;
    w
}

fn drain(comp: &Compositor, c: &mut Client) {
    for _ in 0..3 {
        comp.vblank(1);
        c.roundtrip();
        std::thread::sleep(Duration::from_millis(5));
    }
}

// outputs

#[test]
fn output_hotplug_storm_interleaved_with_client_traffic() {
    let _gate = shared();
    let mut comp = Compositor::new();
    let mut a = App::new(&comp, RED);
    let mut b = App::new(&comp, GREEN);
    let mut watcher = comp.connect();
    let xdg_output = watcher.bind_latest("zxdg_output_manager_v1");
    let mut bound = vec![];
    let sizes = [(800, 600), (1024, 768), (640, 480), (1920, 1080)];
    for i in 0..80usize {
        match i % 5 {
            0 => comp.add_output(2, sizes[i % 4]),
            1 => comp.change_output(output_info(1, sizes[(i / 5) % 4])),
            2 => comp.remove_output(2),
            3 => {
                comp.add_output(3, (320, 240));
                comp.add_output(4, (320, 240));
            }
            _ => {
                comp.remove_output(4);
                comp.remove_output(3);
            }
        }
        a.pump();
        b.pump();
        a.c.send(a.w.surface, "frame", args![]);
        a.c.send(a.w.surface, "commit", args![]);
        watcher.ok();
        let announced: Vec<(u32, u32)> = watcher
            .events
            .iter()
            .filter(|e| e.is(watcher.registry, "global") && e.str(1) == Some("wl_output"))
            .map(|e| (e.uint(0), e.uint(2)))
            .collect();
        for (name, version) in announced {
            if !bound.contains(&name) {
                bound.push(name);
                watcher.globals.push((name, "wl_output".into(), version));
                let output = watcher.bind_global(name, version.min(4));
                watcher.send(xdg_output, "get_xdg_output", args![output]);
            }
        }
    }
    watcher.ok();
    assert!(watcher.error.is_none(), "binding hotplugged outputs failed: {:?}", watcher.error);
    assert!(a.c.error.is_none() && b.c.error.is_none(), "{:?} {:?}", a.c.error, b.c.error);
    comp.change_output(output_info(1, (800, 600)));
    until("both windows are tiled on the remaining output", || {
        a.pump();
        b.pump();
        a.w.size == (400, 600) && b.w.size == (400, 600)
    });
    a.present();
    b.present();
    comp.alive_and_serving();
}

#[test]
fn removing_every_output_and_readding_it_keeps_clients_working() {
    let _gate = shared();
    let mut comp = Compositor::new();
    let mut a = App::new(&comp, RED);
    for round in 0..10 {
        comp.remove_output(1);
        a.pump();
        let frame = a.c.send(a.w.surface, "frame", args![]);
        a.c.send(a.w.surface, "commit", args![]);
        a.c.ok();
        let late = App::new_unmapped(&comp);
        comp.add_output(1, if round % 2 == 0 { (640, 480) } else { (800, 600) });
        until("the frame callback fires after the output returns", || {
            a.pump();
            a.c.count(frame, "done") > 0
        });
        drop(late);
        a.present();
    }
    comp.alive_and_serving();
}

impl App {
    fn new_unmapped(comp: &Compositor) -> Client {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let _w = Window::unmapped(&mut c, &g);
        c.ok();
        c
    }
}

// many clients

#[test]
fn fifty_clients_connecting_and_dying_concurrently_leave_no_stale_windows() {
    let _gate = shared();
    let comp = Compositor::new();
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let comp = &comp;
        let stop = &stop;
        s.spawn(move || {
            let mut i = 0.0;
            while !stop.load(SeqCst) {
                i += 7.0;
                comp.inputs(vec![
                    motion(1, i % 800.0, (i * 3.0) % 600.0),
                    button(BTN_LEFT, true),
                    button(BTN_LEFT, false),
                ]);
                comp.tap_key(KEY_A);
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let workers: Vec<_> = (0..50u32)
            .map(|t| {
                s.spawn(move || {
                    for round in 0..3u32 {
                        let mut c = comp.connect();
                        let g = Globals::new(&mut c);
                        let _seat = Seat::new(&mut c);
                        let dm = c.bind_latest("wl_data_device_manager");
                        let seat = c.bind_latest("wl_seat");
                        c.send(dm, "get_data_device", args![seat]);
                        match (t + round) % 3 {
                            0 => {
                                let w = Window::unmapped(&mut c, &g);
                                c.send(w.toplevel, "set_title", args!["x"]);
                            }
                            1 => {
                                Window::new(&mut c, &g, 0xff000000 | t * 1000);
                            }
                            _ => {
                                let w = Window::unmapped(&mut c, &g);
                                let mut torn = w.toplevel.0.to_ne_bytes().to_vec();
                                torn.extend((64u32 << 16 | 2).to_ne_bytes());
                                c.raw(&torn, &[]);
                            }
                        }
                        if round == 2 && t % 2 == 0 && (t + round) % 3 != 2 {
                            c.ok();
                        }
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
        stop.store(true, SeqCst);
    });
    comp.alive_and_serving();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, BLUE);
    assert_eq!(w.size, (800, 600), "windows of dead clients are still tiled");
}

// misbehaving clients

#[test]
fn client_that_never_reads_is_disconnected_and_does_not_stall_others() {
    let _gate = shared();
    let comp = Compositor::new();
    let mut stream = UnixStream::connect(&comp.socket).unwrap();
    stream.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut other = comp.connect();
    let done = AtomicBool::new(false);
    let mut worst = Duration::ZERO;
    let written = std::thread::scope(|s| {
        let writer = s.spawn(|| {
            let mut chunk = vec![];
            let mut written = 0usize;
            for batch in 0..100u32 {
                chunk.clear();
                for i in 0..4000u32 {
                    chunk.extend(message(1, 0, &[2 + batch * 4000 + i]));
                }
                if stream.write_all(&chunk).is_err() {
                    break;
                }
                written += chunk.len();
            }
            done.store(true, SeqCst);
            written
        });
        while !done.load(SeqCst) {
            let start = Instant::now();
            other.ok();
            worst = worst.max(start.elapsed());
            std::thread::sleep(Duration::from_millis(5));
        }
        writer.join().unwrap()
    });
    assert!(worst < Duration::from_secs(1), "a client that does not read stalled another for {worst:?}");
    assert!(written < 100 * 4000 * 12, "the server kept accepting requests from a client that never reads");
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut total = 0usize;
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == ErrorKind::ConnectionReset => break,
            Err(e) => panic!("the server never closed the connection of a client that does not read: {e}"),
        }
    }
    assert!(total < 64 << 20, "the server buffered {total} bytes for a client that does not read");
    comp.alive_and_serving();
}

#[test]
fn descriptor_floods_are_refused_and_no_descriptor_leaks() {
    let _gate = exclusive();
    let comp = Compositor::new();
    comp.alive_and_serving();
    std::thread::sleep(Duration::from_millis(50));
    let baseline = open_fds();
    {
        let mut c = comp.connect();
        let compositor = c.bind_latest("wl_compositor");
        let region = c.send(compositor, "create_region", args![]);
        c.ok();
        let fds: Vec<_> = (0..28).map(|_| memfd(64, |_| 0)).collect();
        for _ in 0..20 {
            if c.closed {
                break;
            }
            c.raw(&message(region.0, 1, &[0, 0, 1, 1]), &fds);
        }
        let _ = c.try_roundtrip();
        assert!(c.error.is_some() || c.closed, "a client queuing hundreds of unused descriptors was not refused");
    }
    for _ in 0..5 {
        let mut c = comp.connect();
        let shm = Shm::new(&mut c);
        for _ in 0..100 {
            let pool = shm.pool(&mut c, 4096);
            c.send(pool, "destroy", args![]);
        }
        for _ in 0..100 {
            shm.pool(&mut c, 4096);
        }
        let buffer = shm.buffer(&mut c, (16, 16), RED);
        let _ = buffer;
        let fds: Vec<_> = (0..5).map(|_| memfd(64, |_| 0)).collect();
        let mut torn = message(c.registry.0, 0, &[1, 2, 3]);
        torn.truncate(14);
        c.ok();
        c.raw(&torn, &fds);
    }
    {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let w = Window::new(&mut c, &g, GREEN);
        for _ in 0..50 {
            let buffer = g.shm.buffer(&mut c, w.size, BLUE);
            c.send(w.surface, "attach", args![buffer, 0, 0]);
            c.send(w.surface, "commit", args![]);
            c.send(buffer, "destroy", args![]);
        }
        c.ok();
    }
    comp.alive_and_serving();
    let mut now = open_fds();
    let deadline = Instant::now() + Duration::from_secs(5);
    while now > baseline + 2 && Instant::now() < deadline {
        comp.alive_and_serving();
        std::thread::sleep(Duration::from_millis(20));
        now = open_fds();
    }
    assert!(now <= baseline + 2, "descriptors leaked: {baseline} before, {now} after");
}

#[test]
fn oversized_messages_are_rejected_and_maximal_ones_accepted() {
    let _gate = shared();
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let title = "t".repeat(4083);
    for _ in 0..500 {
        c.send(w.toplevel, "set_title", args![title.as_str()]);
    }
    c.ok();
    assert!(c.error.is_none(), "a 4096-byte request was rejected: {:?}", c.error);
    for (size, body) in [(4100u32, 4092usize), (0xfffc, 64), (6, 0), (13, 8)] {
        let mut bad = comp.connect();
        let mut bytes = bad.registry.0.to_ne_bytes().to_vec();
        bytes.extend((size << 16).to_ne_bytes());
        bytes.extend(vec![0u8; body]);
        bad.raw(&bytes, &[]);
        let _ = bad.try_roundtrip();
        assert!(bad.error.is_some() || bad.closed, "a message of size {size} was accepted");
        c.ok();
    }
    comp.alive_and_serving();
}

#[test]
fn request_floods_do_not_starve_other_clients() {
    let _gate = shared();
    let comp = Compositor::new();
    let mut other = comp.connect();
    other.ok();
    let done = AtomicBool::new(false);
    let mut worst = Duration::ZERO;
    let callbacks = std::thread::scope(|s| {
        let flooder = s.spawn(|| {
            let mut c = comp.connect();
            let g = Globals::new(&mut c);
            let w = Window::new(&mut c, &g, RED);
            let region = c.send(g.compositor, "create_region", args![]);
            for chunk in 0..100 {
                let mut ops = vec![];
                for i in chunk * 1000..(chunk + 1) * 1000 {
                    ops.extend(message(region.0, 1 + (i % 2) as u16, &[(i % 700) as u32, (i % 500) as u32, 3, 3]));
                }
                c.raw(&ops, &[]);
            }
            c.send(w.surface, "set_input_region", args![region]);
            let mut last = Id(0);
            for _ in 0..100_000 {
                last = c.send(w.surface, "frame", args![]);
            }
            c.send(w.surface, "commit", args![]);
            let deadline = Instant::now() + Duration::from_secs(20);
            while c.count(last, "done") == 0 && c.error.is_none() && !c.closed {
                assert!(Instant::now() < deadline, "the flood of frame callbacks was never answered");
                c.read(Some(Duration::from_millis(50)));
            }
            done.store(true, SeqCst);
            assert!(c.error.is_none(), "{:?}", c.error);
            c.events.iter().filter(|e| e.name == "done").count()
        });
        while !done.load(SeqCst) && !flooder.is_finished() {
            let start = Instant::now();
            other.ok();
            worst = worst.max(start.elapsed());
            std::thread::sleep(Duration::from_millis(5));
        }
        flooder.join().unwrap()
    });
    assert!(callbacks > 100_000, "only {callbacks} callbacks fired");
    assert!(worst < Duration::from_secs(1), "a flooding client stalled another for {worst:?}");
    comp.alive_and_serving();
}

#[test]
fn object_ids_up_to_the_client_limit_work_and_freed_ids_can_be_reused() {
    let _gate = shared();
    let comp = Compositor::new();
    let mut c = comp.connect();
    let compositor = c.bind_latest("wl_compositor");
    c.ok();
    c.raw(&message(compositor.0, 1, &[0xfeff_ffff]), &[]);
    c.raw(&message(0xfeff_ffff, 1, &[0, 0, 5, 5]), &[]);
    c.ok();
    assert!(c.error.is_none(), "the highest client id was refused: {:?}", c.error);
    let mut bad = comp.connect();
    let bc = bad.bind_latest("wl_compositor");
    bad.raw(&message(bc.0, 1, &[0xff00_0000]), &[]);
    bad.expect_display_error("error.invalid_object");
    c.reuse_ids = true;
    for round in 0..3 {
        let regions: Vec<Id> = (0..20_000).map(|_| c.send(compositor, "create_region", args![])).collect();
        let highest = regions.iter().max().unwrap().0;
        assert!(highest < 20_100, "round {round}: freed ids were not reused (id {highest})");
        for &r in &regions {
            c.send(r, "destroy", args![]);
        }
        c.ok();
        assert!(c.error.is_none(), "round {round}: {:?}", c.error);
        for &r in &regions {
            assert!(!c.alive(r), "round {round}: no delete_id for {r:?}");
        }
    }
    let region = c.send(compositor, "create_region", args![]);
    let mut batch = message(region.0, 0, &[]);
    batch.extend(message(compositor.0, 1, &[region.0]));
    batch.extend(message(region.0, 1, &[0, 0, 1, 1]));
    c.raw(&batch, &[]);
    c.ok();
    assert!(c.error.is_none(), "an id was not reusable right after destroy: {:?}", c.error);
    comp.alive_and_serving();
}

#[test]
fn deeply_nested_subsurfaces_do_not_crash_the_server() {
    let _gate = shared();
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let buffer = g.shm.buffer(&mut c, (4, 4), GREEN);
    let mut parent = w.surface;
    for i in 0..300 {
        let child = g.surface(&mut c);
        let sub = c.send(g.subcompositor, "get_subsurface", args![child, parent]);
        c.send(sub, "set_position", args![1, 1]);
        if i % 2 == 0 {
            c.send(sub, "set_desync", args![]);
        }
        c.send(child, "attach", args![buffer, 0, 0]);
        c.send(child, "commit", args![]);
        parent = child;
    }
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    c.wait(|e| e.is(frame, "done"));
    comp.input(motion(1, 400.0, 300.0));
    comp.click(1, (150.0, 150.0));
    c.ok();
    assert!(c.error.is_none(), "{:?}", c.error);
    drop(c);
    comp.alive_and_serving();
}

#[test]
fn thousands_of_subsurfaces_do_not_stall_other_clients() {
    let _gate = shared();
    let comp = Compositor::new();
    let mut other = App::new(&comp, BLUE);
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let buffer = g.shm.buffer(&mut c, (4, 4), GREEN);
    for i in 0..2000 {
        let child = g.surface(&mut c);
        let sub = c.send(g.subcompositor, "get_subsurface", args![child, w.surface]);
        c.send(sub, "set_position", args![i % 300, i / 10]);
        c.send(sub, "set_desync", args![]);
        c.send(child, "attach", args![buffer, 0, 0]);
        c.send(child, "commit", args![]);
    }
    c.send(w.surface, "commit", args![]);
    c.ok();
    let mut worst = Duration::ZERO;
    for _ in 0..3 {
        c.send(w.surface, "frame", args![]);
        c.send(w.surface, "commit", args![]);
        let start = Instant::now();
        other.pump();
        other.present();
        worst = worst.max(start.elapsed());
    }
    assert!(worst < Duration::from_millis(500), "another client's frame took {worst:?} next to 2000 subsurfaces");
    comp.alive_and_serving();
}

#[test]
fn many_objects_of_a_dying_client_are_cleaned_up_quickly() {
    let _gate = shared();
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    let pool = g.shm.pool(&mut c, 64 * 64 * 4);
    for i in 0..5000 {
        let s = g.surface(&mut c);
        let b = c.send(pool, "create_buffer", args![0, 64, 64, 256, XRGB8888]);
        c.send(s, "attach", args![b, 0, 0]);
        if i % 10 == 0 {
            c.send(g.subcompositor, "get_subsurface", args![s, w.surface]);
        }
        c.send(s, "frame", args![]);
        c.send(s, "commit", args![]);
        c.send(g.compositor, "create_region", args![]);
    }
    c.send(w.surface, "commit", args![]);
    c.ok();
    let start = Instant::now();
    drop(c);
    comp.alive_and_serving();
    let mut d = comp.connect();
    let dg = Globals::new(&mut d);
    let dw = Window::new(&mut d, &dg, BLUE);
    assert_eq!(dw.size, (800, 600));
    assert!(start.elapsed() < Duration::from_secs(3), "cleaning up a dead client took {:?}", start.elapsed());
}

// timing

#[test]
fn frame_callbacks_fire_once_per_vblank_and_not_before() {
    let _gate = shared();
    let comp = manual();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = map_manual(&comp, &mut c, &g, RED);
    drain(&comp, &mut c);
    let n = comp.presented();
    let mut pending = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    c.roundtrip();
    comp.wait_presented(n);
    for i in 0..15 {
        let since = c.mark();
        let next = c.send(w.surface, "frame", args![]);
        c.send(w.surface, "commit", args![]);
        std::thread::sleep(Duration::from_millis(10));
        c.roundtrip();
        assert_eq!(
            fired(&c, since, pending, "done") + fired(&c, since, next, "done"),
            0,
            "frame {i}: done before vblank"
        );
        let n = comp.presented();
        comp.vblank(1);
        c.roundtrip();
        assert_eq!(fired(&c, since, pending, "done"), 1, "frame {i}: the shown frame's callback did not fire");
        assert_eq!(fired(&c, since, next, "done"), 0, "frame {i}: a callback fired before its frame was shown");
        comp.wait_presented(n);
        pending = next;
    }
    let since = c.mark();
    comp.vblank(1);
    c.roundtrip();
    assert_eq!(fired(&c, since, pending, "done"), 1);
    let n = comp.presented();
    comp.vblank(1);
    c.roundtrip();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(comp.presented(), n, "an idle output rendered again");
}

#[test]
fn frame_callbacks_are_not_sent_to_windows_hidden_behind_the_lock() {
    let _gate = shared();
    let comp = manual();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = map_manual(&comp, &mut c, &g, RED);
    drain(&comp, &mut c);
    let mut l = comp.connect();
    let lg = Globals::new(&mut l);
    let manager = l.bind_latest("ext_session_lock_manager_v1");
    let lock = l.send(manager, "lock", args![]);
    let ticker = lg.surface(&mut l);
    until("the session is locked", || {
        l.send(ticker, "frame", args![]);
        l.send(ticker, "commit", args![]);
        comp.vblank(1);
        l.ok();
        l.count(lock, "locked") > 0
    });
    let since = c.mark();
    let hidden = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    c.roundtrip();
    for _ in 0..10 {
        let tick = l.send(ticker, "frame", args![]);
        l.send(ticker, "commit", args![]);
        flip_until(&comp, &mut l, tick);
    }
    c.roundtrip();
    assert_eq!(fired(&c, since, hidden, "done"), 0, "a window hidden behind the lock got frame callbacks");
    l.send(lock, "unlock_and_destroy", args![]);
    l.ok();
    flip_until(&comp, &mut c, hidden);
}

#[test]
fn presentation_feedback_is_delivered_in_commit_order() {
    let _gate = shared();
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, RED);
    c.bind("wl_output", 4);
    let presentation = c.bind_latest("wp_presentation");
    c.ok();
    let mut last = (0u64, 0u64);
    for i in 0..20 {
        let buffer = g.shm.buffer(&mut c, w.size, if i % 2 == 0 { GREEN } else { BLUE });
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        c.send(w.surface, "damage_buffer", args![0, 0, 10, 10]);
        let feedback = c.send(presentation, "feedback", args![w.surface]);
        c.send(w.surface, "commit", args![]);
        let e = c.wait(|e| e.is(feedback, "presented") || e.is(feedback, "discarded"));
        assert_eq!(e.name, "presented", "frame {i}");
        let time = ((u64::from(e.uint(0)) << 32) | u64::from(e.uint(1))) * 1_000_000_000 + u64::from(e.uint(2));
        let msc = (u64::from(e.uint(4)) << 32) | u64::from(e.uint(5));
        assert!(
            time >= last.0 && msc > last.1,
            "frame {i}: presentation went backwards: {:?} -> {:?}",
            last,
            (time, msc)
        );
        last = (time, msc);
    }
    let mut feedbacks = vec![];
    for i in 0..8 {
        let buffer = g.shm.buffer(&mut c, w.size, if i % 2 == 0 { YELLOW } else { RED });
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        c.send(w.surface, "damage_buffer", args![0, 0, 10, 10]);
        feedbacks.push(c.send(presentation, "feedback", args![w.surface]));
        c.send(w.surface, "commit", args![]);
    }
    let final_feedback = *feedbacks.last().unwrap();
    c.wait(|e| e.is(final_feedback, "presented") || e.is(final_feedback, "discarded"));
    c.ok();
    let outcomes: Vec<(usize, &str)> = c
        .events
        .iter()
        .filter(|e| e.name == "presented" || e.name == "discarded")
        .filter_map(|e| feedbacks.iter().position(|&f| f == e.obj).map(|i| (i, e.name)))
        .collect();
    assert_eq!(outcomes.len(), feedbacks.len(), "every feedback gets exactly one outcome: {outcomes:?}");
    let order: Vec<usize> = outcomes.iter().map(|o| o.0).collect();
    let presented: Vec<usize> = outcomes.iter().filter(|o| o.1 == "presented").map(|o| o.0).collect();
    assert!(presented.contains(&(feedbacks.len() - 1)), "the last commit was not presented: {outcomes:?}");
    let last_presented_at = order.iter().position(|&i| i == feedbacks.len() - 1).unwrap();
    assert_eq!(last_presented_at, order.len() - 1, "an older feedback arrived after the newest one: {outcomes:?}");
}

#[test]
fn fifo_and_commit_timing_latch_one_commit_per_vblank() {
    let _gate = shared();
    let comp = manual();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = map_manual(&comp, &mut c, &g, 0xff000000);
    let manager = c.bind_latest("wp_fifo_manager_v1");
    let fifo = c.send(manager, "get_fifo", args![w.surface]);
    drain(&comp, &mut c);
    let colors = [RED, GREEN, BLUE, YELLOW, 0xff00ffff, 0xffff00ff];
    for (i, &color) in colors.iter().enumerate() {
        let buffer = g.shm.buffer(&mut c, w.size, color);
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        c.send(w.surface, "damage_buffer", args![0, 0, w.size.0, w.size.1]);
        if i > 0 {
            c.send(fifo, "wait_barrier", args![]);
        }
        c.send(fifo, "set_barrier", args![]);
        c.send(w.surface, "commit", args![]);
    }
    c.roundtrip();
    std::thread::sleep(Duration::from_millis(20));
    let mut shown = vec![rgb(&comp, (10, 10))];
    for _ in 1..colors.len() {
        next_frame(&comp, &mut c);
        shown.push(rgb(&comp, (10, 10)));
    }
    comp.vblank(1);
    c.roundtrip();
    let expected: Vec<u32> = colors.iter().map(|c| c & 0xffffff).collect();
    assert_eq!(shown, expected, "fifo commits were not shown one per refresh");
    let timer = {
        let manager = c.bind_latest("wp_commit_timing_manager_v1");
        c.send(manager, "get_timer", args![w.surface])
    };
    let target = {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64 + 300_000_000
    };
    let buffer = g.shm.buffer(&mut c, w.size, RED);
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, w.size.0, w.size.1]);
    let sec = target / 1_000_000_000;
    c.send(timer, "set_timestamp", args![(sec >> 32) as u32, sec as u32, (target % 1_000_000_000) as u32]);
    c.send(fifo, "wait_barrier", args![]);
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(150) {
        comp.vblank(1);
        c.roundtrip();
        std::thread::sleep(Duration::from_millis(16));
    }
    assert_eq!(c.count(frame, "done"), 0, "a timed commit latched long before its time");
    assert_eq!(rgb(&comp, (10, 10)), 0xff00ff);
    let deadline = Instant::now() + Duration::from_secs(3);
    while c.count(frame, "done") == 0 {
        assert!(Instant::now() < deadline, "the timed commit never latched");
        comp.vblank(1);
        c.roundtrip();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(start.elapsed() >= Duration::from_millis(250), "the timed commit latched after {:?}", start.elapsed());
    assert_eq!(rgb(&comp, (10, 10)), 0xff0000);
}

#[test]
fn idle_notifications_with_short_timeouts_fire_in_order_and_resume() {
    let _gate = shared();
    let comp = Compositor::new();
    let mut c = comp.connect();
    let seat = c.bind_latest("wl_seat");
    let notifier = c.bind("ext_idle_notifier_v1", 2);
    c.ok();
    let start = Instant::now();
    let zero = c.send(notifier, "get_input_idle_notification", args![0u32, seat]);
    let short = c.send(notifier, "get_input_idle_notification", args![20u32, seat]);
    let medium = c.send(notifier, "get_idle_notification", args![60u32, seat]);
    let long = c.send(notifier, "get_input_idle_notification", args![150u32, seat]);
    let cancelled = c.send(notifier, "get_input_idle_notification", args![100u32, seat]);
    c.send(cancelled, "destroy", args![]);
    let mut d = comp.connect();
    let dseat = d.bind_latest("wl_seat");
    let dn = d.bind("ext_idle_notifier_v1", 2);
    d.send(dn, "get_input_idle_notification", args![30u32, dseat]);
    d.ok();
    drop(d);
    c.wait(|e| e.is(long, "idled"));
    let elapsed = start.elapsed();
    assert!(elapsed >= Duration::from_millis(140), "a 150 ms notification fired after {elapsed:?}");
    let order: Vec<Id> = c.events.iter().filter(|e| e.name == "idled").map(|e| e.obj).collect();
    assert_eq!(order, [zero, short, medium, long], "idle notifications fired out of order");
    let mark = c.mark();
    comp.tap_key(KEY_A);
    c.ok();
    let resumed: Vec<Id> = c.since(mark).iter().filter(|e| e.name == "resumed").map(|e| e.obj).collect();
    assert_eq!(resumed.len(), 4, "not every idled notification resumed: {resumed:?}");
    std::thread::sleep(Duration::from_millis(200));
    c.ok();
    for n in [zero, short, medium, long] {
        assert_eq!(c.count(n, "idled"), 2, "{n:?} did not idle again after activity");
    }
    comp.alive_and_serving();
}

#[test]
fn repeating_bindings_repeat_while_held_and_stop_on_release_or_vt_switch() {
    let _gate = shared();
    let comp = Compositor::new();
    let dir = comp.socket.parent().unwrap();
    let count = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default().lines().count();
    let log = |name: &str| format!("exec echo >> {}", dir.join(name).display());
    let binds = format!("binds.a = '--repeat {}'\nbinds.s = '{}'", log("repeats"), log("once"));
    comp.configure(&format!("{}\n{binds}", headless::SETTINGS)).unwrap();
    comp.input(key(KEY_A, true));
    std::thread::sleep(Duration::from_millis(1000));
    comp.input(key(KEY_A, false));
    std::thread::sleep(Duration::from_millis(200));
    let held = count("repeats");
    assert!((6..=14).contains(&held), "a repeating binding held for 1 s fired {held} times (600 ms delay, 25 Hz)");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(count("repeats"), held, "the binding kept repeating after release");
    comp.input(key(KEY_S, true));
    std::thread::sleep(Duration::from_millis(900));
    comp.input(key(KEY_S, false));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(count("once"), 1, "a non-repeating binding repeated");
    let before = count("repeats");
    comp.input(key(KEY_A, true));
    std::thread::sleep(Duration::from_millis(700));
    comp.session(false);
    std::thread::sleep(Duration::from_millis(200));
    let away = count("repeats");
    assert!(away > before, "the binding did not fire");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(count("repeats"), away, "the binding kept repeating while switched away");
    comp.session(true);
    std::thread::sleep(Duration::from_millis(300));
    comp.input(key(KEY_A, false));
    assert_eq!(count("repeats"), away, "the binding resumed repeating after switching back");
    comp.alive_and_serving();
}

#[test]
fn frame_callbacks_and_feedback_pending_across_a_vt_switch_are_not_lost() {
    let _gate = shared();
    let comp = manual();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = map_manual(&comp, &mut c, &g, RED);
    let presentation = c.bind_latest("wp_presentation");
    drain(&comp, &mut c);
    for _ in 0..3 {
        let feedback = c.send(presentation, "feedback", args![w.surface]);
        let frame = c.send(w.surface, "frame", args![]);
        let buffer = g.shm.buffer(&mut c, w.size, GREEN);
        c.send(w.surface, "attach", args![buffer, 0, 0]);
        c.send(w.surface, "commit", args![]);
        c.roundtrip();
        comp.session(false);
        comp.vblank(1);
        c.roundtrip();
        comp.session(true);
        flip_until(&comp, &mut c, frame);
        let deadline = Instant::now() + Duration::from_secs(5);
        while c.count(feedback, "presented") + c.count(feedback, "discarded") == 0 {
            assert!(Instant::now() < deadline, "presentation feedback was lost across a VT switch");
            comp.vblank(1);
            c.roundtrip();
        }
    }
    comp.alive_and_serving();
}

#[test]
fn frame_callbacks_continue_with_no_outputs_and_manual_vblank() {
    let _gate = shared();
    let mut comp = manual();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = map_manual(&comp, &mut c, &g, RED);
    drain(&comp, &mut c);
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    c.roundtrip();
    comp.remove_output(1);
    c.roundtrip();
    comp.add_output(1, (800, 600));
    flip_until(&comp, &mut c, frame);
    comp.alive_and_serving();
}
