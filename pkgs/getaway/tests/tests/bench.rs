use getaway_tests::*;
use std::time::{Duration, Instant};

fn cpu() -> Duration {
    let tasks = std::fs::read_dir("/proc/self/task").unwrap().flatten().map(|t| t.path());
    let named =
        |p: &std::path::PathBuf| std::fs::read_to_string(p.join("comm")).is_ok_and(|n| n.trim() == "compositor");
    let task = tasks.into_iter().find(named).expect("the compositor thread");
    let stat = std::fs::read_to_string(task.join("schedstat")).unwrap();
    Duration::from_nanos(stat.split(' ').next().unwrap().parse().unwrap())
}

fn measure(name: &str, n: u32, mut f: impl FnMut(u32)) {
    (0..n / 10).for_each(&mut f);
    let mut wall: Vec<Duration> = vec![];
    let before = cpu();
    for i in 0..n {
        let start = Instant::now();
        f(i);
        wall.push(start.elapsed());
    }
    let cpu = (cpu() - before) / n;
    wall.sort();
    println!(
        "{name:<28} cpu {cpu:>10.1?}  wall p50 {:>10.1?}  p99 {:>10.1?}",
        wall[n as usize / 2],
        wall[n as usize * 99 / 100]
    );
}

fn draw(c: &mut Client, w: &Window, buffer: Id, damage: (i32, i32)) {
    c.send(w.surface, "attach", args![buffer, 0, 0]);
    c.send(w.surface, "damage_buffer", args![0, 0, damage.0, damage.1]);
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    c.wait(|e| e.is(frame, "done"));
    c.forget();
}

/// Run alone, in release: `cargo test --release -p getaway-tests --test bench -- --ignored --nocapture`
#[test]
#[ignore = "measures, does not check"]
fn bench() {
    let comp = Compositor::with(Options { outputs: vec![(3840, 2160), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, 0xff0000);
    let buffers = [g.shm.buffer(&mut c, w.size, 1), g.shm.buffer(&mut c, w.size, 2)];
    measure("shm frame, full 4k", 150, |i| draw(&mut c, &w, buffers[i as usize % 2], w.size));
    measure("shm frame, 64x64 damage", 300, |i| draw(&mut c, &w, buffers[i as usize % 2], (64, 64)));
    drop((c, comp));

    let comp = Compositor::with(Options { outputs: vec![(1280, 720), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _seat = Seat::new(&mut c);
    let windows: Vec<Window> = (0..8).map(|_| Window::new(&mut c, &g, 0xff0000)).collect();
    let w = &windows[7];
    for _ in 0..200 {
        let s = g.surface(&mut c);
        let sub = c.send(g.subcompositor, "get_subsurface", args![s, w.surface]);
        c.send(sub, "set_desync", args![]);
        let b = g.shm.buffer(&mut c, (8, 8), 3);
        c.send(s, "attach", args![b, 0, 0]);
        c.send(s, "commit", args![]);
    }
    let buffer = g.shm.buffer(&mut c, w.size, 1);
    draw(&mut c, w, buffer, w.size);
    c.ok();
    measure("commit, 200 subsurfaces", 1000, |_| draw(&mut c, w, buffer, (1, 1)));
    measure("pointer motion", 5000, |i| comp.input(motion(1, f64::from(i % 1200), f64::from(i % 700))));
    c.ok();
    measure("empty commits x100", 500, |_| {
        (0..100).for_each(|_| {
            c.send(w.surface, "commit", args![]);
        });
        c.roundtrip();
        c.forget();
    });
    measure("roundtrip", 5000, |_| {
        c.roundtrip();
        c.forget();
    });
    c.ok();
}
