use getaway_tests::*;

#[test]
fn maps_a_window_and_shows_it() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let w = Window::new(&mut c, &g, 0xffff0000);
    assert_eq!(w.size, (800, 600));
    assert_eq!(comp.pixel(1, (10, 10)) & 0xffffff, 0xff0000);
}

#[test]
fn survives_garbage() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    c.raw(&[0xff; 64], &[]);
    let _ = c.try_roundtrip();
    assert!(c.error.is_some() || c.closed);
    let mut d = comp.connect();
    d.roundtrip();
}
