use getaway_tests::*;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[test]
#[ignore = "serves a compositor for pkgs/xdg-desktop-portal-blit/tests/e2e.sh"]
fn portal_host() {
    let dir = PathBuf::from(std::env::var("PORTAL_HOST_DIR").expect("PORTAL_HOST_DIR names the shared directory"));
    let seconds = std::env::var("PORTAL_HOST_SECONDS").map_or(120, |s| s.parse().unwrap());
    let comp = Compositor::with(headless::user_config());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let list = c.bind("ext_foreign_toplevel_list_v1", 1);
    let w = Window::new(&mut c, &g, 0xffff0000);
    c.send(w.toplevel, "set_app_id", args!["org.example.portal"]);
    c.send(w.surface, "commit", args![]);
    c.roundtrip();
    let handle = c.find(list, "toplevel")[0].obj(0).unwrap();
    let id = c.last(handle, "identifier").unwrap().str(0).unwrap().to_owned();
    std::fs::write(dir.join("toplevel"), id).unwrap();
    let show = |digit: u32| comp.inputs(vec![key(125, true), key(digit + 1, true), key(digit + 1, false), key(125, false)]);
    show(2);
    c.roundtrip();
    let _hidden = Window::new(&mut c, &g, 0xff00ff00);
    show(1);
    c.roundtrip();
    std::fs::write(dir.join("socket"), comp.socket.to_str().unwrap()).unwrap();
    let buffers = [g.shm.buffer(&mut c, w.size, 0xffff0000), g.shm.buffer(&mut c, w.size, 0xff0000ff)];
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut i = 0usize;
    while Instant::now() < end {
        i += 1;
        if i.is_multiple_of(10) {
            comp.input(motion(1, 100.0 + (i % 200) as f64, 100.0));
        }
        if (i / 60).is_multiple_of(2) {
            c.send(w.surface, "attach", args![buffers[i % 2], 0, 0]);
            c.send(w.surface, "damage_buffer", args![0, 0, w.size.0, w.size.1]);
            c.send(w.surface, "commit", args![]);
        }
        c.roundtrip();
        std::thread::sleep(Duration::from_millis(16));
    }
}
