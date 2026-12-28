use crate::{State, sys};
use rustix::{
    event::epoll::{self, EventData, EventFlags},
    process::{Pid, PidfdFlags, pidfd_open},
};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::{
        fd::{AsRawFd, OwnedFd},
        linux::net::SocketAddrExt,
        unix::{
            fs::{OpenOptionsExt, PermissionsExt},
            net::{SocketAddr, UnixListener},
        },
    },
    process::Child,
    time::{Duration, Instant},
};

pub const SATELLITE: &str = "xwayland-satellite";
const DIR: &str = "/tmp/.X11-unix";
const QUICK: Duration = Duration::from_secs(10);

pub struct Xwayland {
    pub display: String,
    sockets: [UnixListener; 2],
    files: [String; 2],
    child: Option<(Child, OwnedFd)>,
    started: Instant,
    failures: u32,
}

impl Drop for Xwayland {
    fn drop(&mut self) {
        if let Some((child, _)) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.files.iter().for_each(|f| drop(fs::remove_file(f)));
    }
}

fn claim(n: u32) -> Option<Xwayland> {
    let (lock, path) = (format!("/tmp/.X{n}-lock"), format!("{DIR}/X{n}"));
    let abstract_socket = UnixListener::bind_addr(&SocketAddr::from_abstract_name(path.as_bytes()).ok()?).ok()?;
    let create = || OpenOptions::new().write(true).create_new(true).mode(0o444).open(&lock);
    let mut file = match create() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && stale(&lock) => {
            log::info!("removing the stale {lock}");
            let _ = fs::remove_file(&lock);
            create()
        }
        file => file,
    }
    .ok()?;
    let _ = writeln!(file, "{:>10}", std::process::id());
    let _ = fs::remove_file(&path);
    let sockets = UnixListener::bind(&path).map(|s| [abstract_socket, s]);
    let sockets = sockets.inspect_err(|_| drop(fs::remove_file(&lock))).ok()?;
    let (display, files) = (format!(":{n}"), [lock, path]);
    Some(Xwayland { display, sockets, files, child: None, started: Instant::now(), failures: 0 })
}

fn stale(lock: &str) -> bool {
    let pid = fs::read_to_string(lock).ok().and_then(|s| s.trim().parse::<u32>().ok());
    pid.is_some_and(|pid| !std::path::Path::new(&format!("/proc/{pid}")).exists())
}

pub fn start(st: &mut State) {
    if fs::create_dir(DIR).is_ok() {
        let _ = fs::set_permissions(DIR, fs::Permissions::from_mode(0o1777));
    }
    let Some(xwayland) = (0..32).find_map(claim) else { return log::warn!("no free X display") };
    log::info!("DISPLAY={}", xwayland.display);
    st.xwayland = Some(xwayland);
    spawn(st);
}

fn spawn(st: &mut State) {
    let mut command = st.command(SATELLITE);
    let Some(x) = &mut st.xwayland else { return };
    let fds = x.sockets.each_ref().map(|s| s.as_raw_fd());
    command.arg(&x.display).env_remove("DISPLAY").env_remove("RUST_BACKTRACE").env_remove("RUST_LIB_BACKTRACE");
    for fd in fds {
        command.arg("-listenfd").arg(fd.to_string());
    }
    sys::inherit(&mut command, fds);
    let watched = command.spawn().and_then(|child| {
        let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())?;
        epoll::add(&st.epoll, &pidfd, EventData::new_u64(crate::CHILD), EventFlags::IN)?;
        Ok((child, pidfd))
    });
    let Some(x) = &mut st.xwayland else { return };
    match watched {
        Ok(child) => (x.child, x.started) = (Some(child), Instant::now()),
        Err(e) => {
            log::warn!("cannot spawn xwayland-satellite: {e}");
            st.xwayland = None;
        }
    }
}

pub fn reap(st: &mut State) {
    let Some(x) = &mut st.xwayland else { return };
    let Some(status) = x.child.as_mut().and_then(|c| c.0.wait().ok()) else { return };
    x.child = None;
    x.failures = if x.started.elapsed() < QUICK { x.failures + 1 } else { 0 };
    if x.failures >= 3 {
        log::error!("xwayland-satellite keeps exiting ({status}), giving up");
        return stop(st);
    }
    log::warn!("xwayland-satellite exited ({status}), restarting");
    spawn(st);
}

pub fn stop(st: &mut State) {
    st.xwayland = None;
    if st.backend.session() {
        let _ = std::process::Command::new("systemctl").args(["--user", "unset-environment", "DISPLAY"]).status();
    }
}
