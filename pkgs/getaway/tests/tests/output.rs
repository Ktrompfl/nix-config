use getaway_tests::{headless::output_info, *};
use std::time::{Duration, Instant};

fn bind_global(c: &mut Client, name: u32, interface: &str, version: u32) -> Id {
    let saved = std::mem::replace(&mut c.globals, vec![(name, interface.to_owned(), version)]);
    let id = c.bind(interface, version);
    c.globals = saved;
    id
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

fn name_of(c: &mut Client, output: Id) -> String {
    c.wait(|e| e.is(output, "done"));
    c.last(output, "name").and_then(|e| e.str(0).map(String::from)).unwrap_or_default()
}

fn bind_output(c: &mut Client, wanted: &str) -> Id {
    for name in output_globals(c) {
        let output = bind_global(c, name, "wl_output", 4);
        if name_of(c, output) == wanted {
            return output;
        }
        c.send(output, "release", args![]);
    }
    panic!("no wl_output named {wanted}");
}

fn evs(c: &Client, mark: usize, obj: Id, name: &str) -> Vec<usize> {
    (mark..c.events.len()).filter(|&i| c.events[i].is(obj, name)).collect()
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

fn registry_event<'a>(c: &'a mut Client, name: &str) -> &'a Event {
    let registry = c.registry;
    c.wait(|e| e.is(registry, name))
}

fn quiet_for(c: &mut Client, obj: Id, wait: Duration) -> bool {
    let from = c.mark();
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline && !c.closed {
        c.read(Some(deadline.saturating_duration_since(Instant::now())));
    }
    c.since(from).iter().all(|e| e.obj != obj)
}

#[test]
fn wl_output_v4_describes_the_output_and_ends_with_done() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let mark = c.mark();
    let output = c.bind("wl_output", 4);
    c.roundtrip();
    let names: Vec<&str> = c.since(mark).iter().filter(|e| e.obj == output).map(|e| e.name).collect();
    assert_eq!(names.last(), Some(&"done"), "{names:?}");
    for wanted in ["geometry", "mode", "scale", "name", "description"] {
        assert_eq!(names.iter().filter(|n| **n == wanted).count(), 1, "{wanted} in {names:?}");
    }
    let geometry = c.last(output, "geometry").unwrap();
    assert_eq!((geometry.int(0), geometry.int(1)), (0, 0));
    assert_eq!(geometry.int(7), 0, "transform normal");
    let mode = c.last(output, "mode").unwrap();
    let flags = c.value("wl_output", "mode.current") | c.value("wl_output", "mode.preferred");
    assert_eq!((mode.uint(0), mode.int(1), mode.int(2), mode.int(3)), (flags, 800, 600, 60_000));
    assert_eq!(c.last(output, "scale").unwrap().int(0), 1);
    assert_eq!(c.last(output, "name").unwrap().str(0), Some("HEADLESS-1"));
    assert!(c.last(output, "description").unwrap().str(0).is_some_and(|d| !d.is_empty()));
}

#[test]
fn wl_output_v1_receives_only_v1_events() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let mark = c.mark();
    let output = c.bind("wl_output", 1);
    c.ok();
    let names: Vec<&str> = c.since(mark).iter().filter(|e| e.obj == output).map(|e| e.name).collect();
    assert_eq!(names, ["geometry", "mode"]);
}

#[test]
fn wl_output_name_is_sent_once_and_never_changes() {
    let mut comp = Compositor::new();
    let mut c = comp.connect();
    let mark = c.mark();
    let output = c.bind("wl_output", 4);
    c.roundtrip();
    comp.add_output(2, (640, 480));
    c.roundtrip();
    assert_eq!(evs(&c, mark, output, "name").len(), 1);
    assert_eq!(c.last(output, "name").unwrap().str(0), Some("HEADLESS-1"));
}

#[test]
fn binding_wl_output_above_version_4_is_an_error() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let (name, _) = c.global("wl_output").unwrap();
    bind_global(&mut c, name, "wl_output", 5);
    expect_err(&mut c, DISPLAY, "wl_display", "error.invalid_object");
    comp.alive_and_serving();
}

#[test]
fn geometry_reports_the_make_of_the_output() {
    let comp = Compositor::new();
    let mut info = output_info(1, (800, 600));
    info.make = "ACME".into();
    info.model = "Display 3000".into();
    comp.inject(backend::Event::Output(OutputEvent::Changed(info)));
    let mut c = comp.connect();
    let output = c.bind("wl_output", 4);
    c.wait(|e| e.is(output, "done"));
    let geometry = c.last(output, "geometry").unwrap();
    assert_eq!(geometry.str(6), Some("Display 3000"));
    assert_eq!(geometry.str(5), Some("ACME"), "geometry.make must be the output's make");
}

#[test]
fn hotplugged_output_is_advertised_placed_and_described() {
    let mut comp = Compositor::new();
    let mut c = comp.connect();
    let before = output_globals(&c);
    comp.add_output(2, (1024, 768));
    c.roundtrip();
    let after = output_globals(&c);
    assert_eq!(after.len(), before.len() + 1);
    let output = bind_output(&mut c, "HEADLESS-2");
    let geometry = c.last(output, "geometry").unwrap();
    assert_eq!((geometry.int(0), geometry.int(1)), (800, 0));
    let mode = c.last(output, "mode").unwrap();
    assert_eq!((mode.int(1), mode.int(2)), (1024, 768));
}

#[test]
fn removed_output_sends_global_remove_and_its_wl_output_goes_quiet() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let output = bind_output(&mut c, "HEADLESS-2");
    let name = *output_globals(&c).iter().max().unwrap();
    comp.remove_output(2);
    let removed = registry_event(&mut c, "global_remove").uint(0);
    assert_eq!(removed, name);
    c.roundtrip();
    comp.add_output(3, (320, 240));
    c.roundtrip();
    assert!(quiet_for(&mut c, output, Duration::from_millis(50)));
    c.send(output, "release", args![]);
    c.ok();
    let remaining = bind_output(&mut c, "HEADLESS-1");
    assert!(c.alive(remaining));
}

#[test]
fn binding_an_already_removed_output_global_is_harmless() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let name = *output_globals(&c).iter().max().unwrap();
    comp.remove_output(2);
    let mark = c.mark();
    let output = bind_global(&mut c, name, "wl_output", 4);
    c.ok();
    assert!(c.since(mark).iter().all(|e| e.obj != output), "a removed output must not describe itself");
    c.send(output, "release", args![]);
    c.ok();
    comp.alive_and_serving();
}

#[test]
fn ack_global_remove_accepts_a_removed_output() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let fixes = c.bind("wl_fixes", 2);
    comp.remove_output(2);
    let name = registry_event(&mut c, "global_remove").uint(0);
    let registry = c.registry;
    c.send(fixes, "ack_global_remove", args![registry, name]);
    c.ok();
}

#[test]
fn ack_global_remove_rejects_a_global_that_was_never_removed() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let fixes = c.bind("wl_fixes", 2);
    let (name, _) = c.global("wl_compositor").unwrap();
    let registry = c.registry;
    c.send(fixes, "ack_global_remove", args![registry, name]);
    expect_err(&mut c, fixes, "wl_fixes", "error.invalid_ack_remove");
    comp.alive_and_serving();
}

#[test]
fn ack_global_remove_rejects_an_output_that_is_still_present() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let fixes = c.bind("wl_fixes", 2);
    let (name, _) = c.global("wl_output").unwrap();
    let registry = c.registry;
    c.send(fixes, "ack_global_remove", args![registry, name]);
    expect_err(&mut c, fixes, "wl_fixes", "error.invalid_ack_remove");
    comp.alive_and_serving();
}

#[test]
fn ack_global_remove_rejects_a_name_that_never_existed() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let fixes = c.bind("wl_fixes", 2);
    let registry = c.registry;
    c.send(fixes, "ack_global_remove", args![registry, 0x7fff_0000u32]);
    expect_err(&mut c, fixes, "wl_fixes", "error.invalid_ack_remove");
    comp.alive_and_serving();
}

#[test]
fn readded_output_gets_a_fresh_global_name() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let old = *output_globals(&c).iter().max().unwrap();
    comp.remove_output(2);
    comp.add_output(2, (640, 480));
    c.roundtrip();
    let new: Vec<u32> = output_globals(&c);
    assert_eq!(new.len(), 2);
    assert!(!new.contains(&old), "global name {old} was reused for a different output after its removal");
}

#[test]
fn surface_leaves_an_output_when_it_is_unplugged() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let second = bind_output(&mut c, "HEADLESS-2");
    comp.input(motion(2, 320.0, 240.0));
    let mark = c.mark();
    let w = Window::new(&mut c, &g, 0xff00ff00);
    c.roundtrip();
    let entered = c.since(mark).iter().any(|e| e.is(w.surface, "enter") && e.obj(0) == Some(second));
    assert!(entered, "window did not enter the output under the pointer");
    comp.remove_output(2);
    c.wait(|e| e.is(w.surface, "leave") && e.obj(0) == Some(second));
    comp.alive_and_serving();
}

#[test]
fn xdg_output_follows_the_layout_when_an_output_is_removed() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let manager = c.bind("zxdg_output_manager_v1", 3);
    let output = bind_output(&mut c, "HEADLESS-2");
    let xdg = c.send(manager, "get_xdg_output", args![output]);
    c.wait(|e| e.is(output, "done"));
    let position = c.last(xdg, "logical_position").unwrap();
    assert_eq!((position.int(0), position.int(1)), (800, 0));
    let size = c.last(xdg, "logical_size").unwrap();
    assert_eq!((size.int(0), size.int(1)), (640, 480));
    assert_eq!(c.last(xdg, "name").unwrap().str(0), Some("HEADLESS-2"));
    let mark = c.mark();
    comp.remove_output(1);
    c.wait(|e| e.is(output, "done"));
    let moved = c.since(mark).iter().rev().find(|e| e.is(xdg, "logical_position")).expect("new logical position");
    assert_eq!((moved.int(0), moved.int(1)), (0, 0));
    let geometry = c.since(mark).iter().rev().find(|e| e.is(output, "geometry")).expect("new geometry");
    assert_eq!((geometry.int(0), geometry.int(1)), (0, 0));
    assert_eq!(c.since(mark).iter().filter(|e| e.is(xdg, "name")).count(), 0);
}

#[test]
fn xdg_output_for_a_hotplugged_output_is_complete() {
    let mut comp = Compositor::new();
    let mut c = comp.connect();
    let manager = c.bind("zxdg_output_manager_v1", 3);
    comp.add_output(2, (1024, 768));
    c.roundtrip();
    let output = bind_output(&mut c, "HEADLESS-2");
    let mark = c.mark();
    let xdg = c.send(manager, "get_xdg_output", args![output]);
    c.wait(|e| e.is(output, "done"));
    let size = c.last(xdg, "logical_size").unwrap();
    assert_eq!((size.int(0), size.int(1)), (1024, 768));
    assert_eq!(c.last(xdg, "logical_position").map(|e| e.int(0)), Some(800));
    assert_eq!(evs(&c, mark, xdg, "done").len(), 0, "xdg_output v3 uses wl_output.done");
}

#[test]
fn xdg_output_for_a_removed_output_stays_silent() {
    let mut comp = Compositor::with(Options { outputs: vec![(800, 600), (640, 480)], ..Default::default() });
    let mut c = comp.connect();
    let manager = c.bind("zxdg_output_manager_v1", 3);
    let name = *output_globals(&c).iter().max().unwrap();
    comp.remove_output(2);
    let mark = c.mark();
    let output = bind_global(&mut c, name, "wl_output", 4);
    let xdg = c.send(manager, "get_xdg_output", args![output]);
    c.ok();
    assert!(c.since(mark).iter().all(|e| e.obj != xdg && e.obj != output));
    c.send(xdg, "destroy", args![]);
    c.send(output, "release", args![]);
    c.ok();
}

#[test]
fn every_output_is_advertised_to_a_new_client_after_hotplug() {
    let mut comp = Compositor::new();
    comp.add_output(2, (640, 480));
    comp.add_output(3, (320, 240));
    comp.remove_output(2);
    let mut c = comp.connect();
    let names = output_globals(&c);
    assert_eq!(names.len(), 2);
    let mut seen = vec![];
    for name in names {
        let output = bind_global(&mut c, name, "wl_output", 4);
        seen.push(name_of(&mut c, output));
    }
    seen.sort();
    assert_eq!(seen, ["HEADLESS-1", "HEADLESS-3"]);
}

#[test]
fn removing_the_last_output_keeps_the_compositor_serving() {
    let mut comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let output = c.bind("wl_output", 4);
    let w = Window::new(&mut c, &g, 0xff0000ff);
    comp.remove_output(1);
    registry_event(&mut c, "global_remove");
    c.ok();
    comp.add_output(2, (640, 480));
    registry_event(&mut c, "global");
    c.send(output, "release", args![]);
    let frame = c.send(w.surface, "frame", args![]);
    c.send(w.surface, "commit", args![]);
    c.wait(|e| e.is(frame, "done"));
    comp.alive_and_serving();
}
