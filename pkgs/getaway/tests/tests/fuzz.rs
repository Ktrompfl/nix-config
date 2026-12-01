use getaway_tests::{client::Value, *};
use std::time::{Duration, Instant};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    fn int(&mut self) -> i32 {
        if self.below(5) != 0 {
            return self.below(300) as i32;
        }
        let r = self.next() as i32;
        *self.pick(&[0, 1, -1, 2, 7, 16, 64, 100, 256, 4096, 16385, i32::MAX, i32::MIN, r])
    }
}

fn arg(rng: &mut Rng, c: &Client, ty: &str, interface: Option<&str>) -> Option<Option<Value>> {
    Some(Some(match ty {
        "int" => Value::Int(rng.int()),
        "uint" => {
            let r = rng.next() as u32;
            match rng.below(4) {
                0 => Value::Uint(*rng.pick(&[0x34325241, u32::MAX, r, 1 << 31])),
                _ => Value::Uint(rng.below(9) as u32),
            }
        }
        "fixed" => Value::Fixed(*rng.pick(&[0.0, 1.5, -10.0, 100.25, 1e6])),
        "string" => {
            Value::Str(rng.pick(&[None, Some(""), Some("x"), Some("wl_surface"), Some("text/plain")]).map(Into::into))
        }
        "array" => Value::Array((0..rng.below(4) * 4).map(|_| rng.next() as u8).collect()),
        "fd" => Value::Fd(memfd(*rng.pick(&[0, 4096, 64 * 64 * 4]), |_| 0xff00ff00)),
        "object" => {
            let live = c.live();
            let typed: Vec<Id> = match interface {
                Some(i) => live.iter().copied().filter(|&o| c.interface(o).name == i).collect(),
                None => live.clone(),
            };
            match rng.below(60) {
                0 => Value::Obj(None),
                1 => Value::Obj(Some(Id(rng.next() as u32 % 200))),
                2 => Value::Obj(Some(*rng.pick(&live))),
                _ if !typed.is_empty() => Value::Obj(Some(*rng.pick(&typed))),
                3..10 => Value::Obj(Some(*rng.pick(&live))),
                _ => return None,
            }
        }
        "new_id" => return Some(None),
        ty => panic!("unknown type {ty}"),
    }))
}

fn session(comp: &Compositor, seed: u64, requests: usize) -> (usize, Option<String>) {
    let mut rng = Rng(seed | 1);
    let mut c = comp.connect();
    let globals = c.globals.clone();
    for (_, interface, version) in &globals {
        if *interface != "wl_output" || rng.below(2) == 0 {
            c.bind(interface, *version);
        }
    }
    let g = Globals::new(&mut c);
    let _seat = Seat::new(&mut c);
    for _ in 0..3 {
        g.surface(&mut c);
    }
    if rng.below(2) == 0 {
        let w = Window::unmapped(&mut c, &g);
        if let Some(i) = c.try_wait(|e| e.is(w.xdg_surface, "configure")) {
            let serial = c.events[i].uint(0);
            c.send(w.xdg_surface, "ack_configure", args![serial]);
            let buffer = g.shm.buffer(&mut c, (64, 64), 0xff00ff00);
            c.send(w.surface, "attach", args![buffer, 0, 0]);
            c.send(w.surface, "commit", args![]);
        }
    }
    for i in 0..requests {
        if c.error.is_some() || c.closed {
            return (i, c.error.as_ref().map(|e| format!("{}:{}", e.interface, e.message)));
        }
        let live: Vec<Id> = c.live().into_iter().filter(|&o| o != DISPLAY || rng.below(20) == 0).collect();
        let obj = *rng.pick(&live);
        let interface = c.interface(obj);
        if interface.requests.is_empty() {
            continue;
        }
        let creating: Vec<_> = interface.requests.iter().filter(|m| m.args.iter().any(|a| a.ty == "new_id")).collect();
        let message = match rng.below(3) {
            0 if !creating.is_empty() => *rng.pick(&creating),
            _ => rng.pick(&interface.requests),
        };
        if message.destructor && rng.below(4) != 0 {
            continue;
        }
        if message.name == "bind" {
            continue;
        }
        let mut args = vec![];
        let mut skip = false;
        for a in &message.args {
            match arg(&mut rng, &c, &a.ty, a.interface.as_deref()) {
                Some(Some(v)) => args.push(v),
                Some(None) => {}
                None => skip = true,
            }
        }
        if skip {
            continue;
        }
        if rng.below(30) == 0 && !args.is_empty() {
            args.truncate(rng.below(args.len()));
        }
        c.send(obj, &message.name, args);
        if i % 16 == 0 {
            let _ = c.try_roundtrip();
        }
    }
    let _ = c.try_roundtrip();
    (requests, c.error.as_ref().map(|e| format!("{}:{}", e.interface, e.message)))
}

fn fuzz(seeds: std::ops::Range<u64>, requests: usize) {
    let seeds = match std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse::<u64>().ok()) {
        Some(seed) => seed..seed + 1,
        None => seeds,
    };
    let comp = Compositor::with(Options { outputs: vec![(640, 480), (320, 240)], ..Default::default() });
    let deadline = Instant::now() + Duration::from_secs(120);
    for seed in seeds {
        let (done, error) = session(&comp, seed.wrapping_mul(0x9e37_79b9_7f4a_7c15), requests);
        if std::env::var_os("FUZZ_STATS").is_some() {
            eprintln!("seed {seed}: {done} requests, {error:?}");
        }
        comp.assert_running();
        if Instant::now() > deadline {
            break;
        }
    }
    comp.alive_and_serving();
}

#[test]
fn random_requests_never_break_the_server() {
    fuzz(0..2000, 200);
}

#[test]
fn long_random_sessions_never_break_the_server() {
    fuzz(1000..1030, 3000);
}

#[test]
fn input_during_random_sessions_never_breaks_the_server() {
    let comp = Compositor::new();
    for seed in 0..60u64 {
        let mut rng = Rng(seed.wrapping_mul(0x2545_f491_4f6c_dd1d) | 1);
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let _seat = Seat::new(&mut c);
        let _w = Window::unmapped(&mut c, &g).map_nowait(&mut c, &g, 0xff0000ff);
        for _ in 0..20 {
            let event = match rng.below(6) {
                0 => motion(1, rng.below(900) as f64 - 50.0, rng.below(700) as f64 - 50.0),
                1 => button(BTN_LEFT, rng.below(2) == 0),
                2 => key(KEY_A + rng.below(20) as u32, rng.below(2) == 0),
                3 => backend::InputEvent::Scroll(backend::Scroll {
                    source: rng.below(4) as u32,
                    axes: [Some(backend::ScrollAxis { value: 15.0, value120: 120, inverted: false }), None],
                }),
                4 => backend::InputEvent::RelativeMotion { delta: [1.0, 2.0, 1.0, 2.0], usec: 1 },
                _ => backend::InputEvent::PointerLeft,
            };
            comp.input(event);
        }
        session(&comp, seed, 100);
        comp.assert_running();
    }
    comp.alive_and_serving();
}
