use getaway_tests::*;
use std::{
    io::PipeWriter,
    os::{fd::OwnedFd, unix::net::UnixListener},
    path::PathBuf,
    time::{Duration, Instant},
};

const PRIVILEGED: [&str; 6] = [
    "zwlr_layer_shell_v1",
    "ext_image_copy_capture_manager_v1",
    "ext_session_lock_manager_v1",
    "ext_data_control_manager_v1",
    "zwp_keyboard_shortcuts_inhibit_manager_v1",
    "wp_security_context_manager_v1",
];

fn trusted() -> Compositor {
    Compositor::with(Options { caps: headless::ALL, ..Default::default() })
}

struct Context {
    id: Id,
    path: PathBuf,
    close: PipeWriter,
}

fn context(comp: &Compositor, c: &mut Client, name: &str) -> Context {
    let path = comp.socket.with_file_name(name);
    let listener = UnixListener::bind(&path).unwrap();
    let (read, close) = std::io::pipe().unwrap();
    let manager = c.bind("wp_security_context_manager_v1", 1);
    let id = c.send(manager, "create_listener", args![OwnedFd::from(listener), OwnedFd::from(read)]);
    Context { id, path, close }
}

fn committed(comp: &Compositor, c: &mut Client, name: &str) -> Context {
    let ctx = context(comp, c, name);
    c.send(ctx.id, "set_sandbox_engine", args!["org.flatpak"]);
    c.send(ctx.id, "set_app_id", args!["org.example.App"]);
    c.send(ctx.id, "set_instance_id", args!["1"]);
    c.send(ctx.id, "commit", args![]);
    c.ok();
    ctx
}

#[test]
fn sandboxed_clients_get_no_privileged_globals_and_cannot_nest() {
    let comp = trusted();
    let mut host = comp.connect();
    for interface in PRIVILEGED {
        assert!(host.global(interface).is_some(), "{interface} is hidden from a trusted host client");
    }
    let ctx = committed(&comp, &mut host, "sandbox");
    let mut sandboxed = Client::connect(&ctx.path);
    for interface in PRIVILEGED {
        assert!(sandboxed.global(interface).is_none(), "{interface} is advertised to a sandboxed client");
    }
    let g = Globals::new(&mut sandboxed);
    let w = Window::new(&mut sandboxed, &g, 0xff0000ff);
    assert!(w.size.0 > 0, "a sandboxed client still maps windows");
    sandboxed.ok();
    let name = host.global("wp_security_context_manager_v1").unwrap().0;
    sandboxed.globals.push((name, "wp_security_context_manager_v1".into(), 1));
    sandboxed.bind("wp_security_context_manager_v1", 1);
    let registry = sandboxed.registry;
    sandboxed.expect_error(registry, "wl_display", "error.invalid_object");
    comp.alive_and_serving();
}

#[test]
fn listener_outlives_its_creator_and_stops_when_close_fd_hangs_up() {
    let comp = trusted();
    let mut host = comp.connect();
    let ctx = committed(&comp, &mut host, "sandbox");
    drop(host);
    comp.connect().ok();
    Client::connect(&ctx.path).ok();
    drop(ctx.close);
    comp.connect().ok();
    let deadline = Instant::now() + Duration::from_secs(2);
    while std::os::unix::net::UnixStream::connect(&ctx.path).is_ok() {
        assert!(Instant::now() < deadline, "still accepting after close_fd hung up");
        std::thread::sleep(Duration::from_millis(10));
    }
    comp.alive_and_serving();
}

#[test]
fn uncommitted_contexts_accept_nothing() {
    let comp = trusted();
    let mut host = comp.connect();
    let ctx = context(&comp, &mut host, "sandbox");
    host.send(ctx.id, "destroy", args![]);
    host.ok();
    let deadline = Instant::now() + Duration::from_secs(2);
    while std::os::unix::net::UnixStream::connect(&ctx.path).is_ok() {
        assert!(Instant::now() < deadline, "an uncommitted context accepts connections");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_listen_fd_that_is_not_listening_is_invalid() {
    let comp = trusted();
    let mut c = comp.connect();
    let manager = c.bind("wp_security_context_manager_v1", 1);
    let (read, _write) = std::io::pipe().unwrap();
    let (other, _w) = std::io::pipe().unwrap();
    c.send(manager, "create_listener", args![OwnedFd::from(read), OwnedFd::from(other)]);
    c.expect_error(manager, "wp_security_context_manager_v1", "error.invalid_listen_fd");
    comp.alive_and_serving();
}

#[test]
fn metadata_can_be_set_once_and_nothing_after_commit() {
    let comp = trusted();
    let mut c = comp.connect();
    let ctx = context(&comp, &mut c, "twice");
    c.send(ctx.id, "set_app_id", args!["a"]);
    c.send(ctx.id, "set_app_id", args!["b"]);
    c.expect_error(ctx.id, "wp_security_context_v1", "error.already_set");

    let mut c = comp.connect();
    let ctx = committed(&comp, &mut c, "after");
    c.send(ctx.id, "set_app_id", args!["b"]);
    c.expect_error(ctx.id, "wp_security_context_v1", "error.already_used");

    let mut c = comp.connect();
    let ctx = committed(&comp, &mut c, "recommit");
    c.send(ctx.id, "commit", args![]);
    c.expect_error(ctx.id, "wp_security_context_v1", "error.already_used");
    comp.alive_and_serving();
}
