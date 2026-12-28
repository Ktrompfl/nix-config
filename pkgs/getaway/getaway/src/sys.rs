#![allow(unsafe_code)]

use std::{
    io,
    os::fd::{FromRawFd, OwnedFd},
    sync::atomic::{AtomicI32, Ordering::SeqCst},
};

static TERMINATE: AtomicI32 = AtomicI32::new(-1);

pub fn termination() -> io::Result<OwnedFd> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return Err(io::Error::last_os_error());
    }
    TERMINATE.store(fds[1], SeqCst);
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGCHLD] {
        unsafe { libc::signal(signal, on_signal as *const () as libc::sighandler_t) };
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fds[0]) })
}

extern "C" fn on_signal(signal: libc::c_int) {
    unsafe { libc::write(TERMINATE.load(SeqCst), [signal as u8].as_ptr().cast(), 1) };
}

pub fn signals(fd: &OwnedFd) -> (bool, bool) {
    let (mut terminate, mut child, mut buf) = (false, false, [0u8; 64]);
    while let Ok(n @ 1..) = rustix::io::read(fd, &mut buf) {
        child |= buf[..n].contains(&(libc::SIGCHLD as u8));
        terminate |= buf[..n].iter().any(|&s| s != libc::SIGCHLD as u8);
    }
    (terminate, child)
}

pub fn secret() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn realtime() {
    const SCHED_RESET_ON_FORK: libc::c_int = 0x4000_0000;
    let param = libc::sched_param { sched_priority: 1 };
    match unsafe { libc::sched_setscheduler(0, libc::SCHED_RR | SCHED_RESET_ON_FORK, &param) } {
        0 => log::info!("running with realtime priority"),
        _ => log::info!("no realtime priority: {}", io::Error::last_os_error()),
    }
    unsafe { libc::prctl(libc::PR_CAP_AMBIENT, libc::PR_CAP_AMBIENT_CLEAR_ALL, 0, 0, 0) };
    let none = rustix::thread::CapabilitySet::empty();
    let sets = rustix::thread::CapabilitySets { effective: none, permitted: none, inheritable: none };
    if let Err(e) = rustix::thread::set_capabilities(None, sets) {
        log::warn!("cannot drop capabilities: {e}");
    }
}

pub fn notify(state: &str) {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixDatagram},
    };
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else { return };
    let address = match path.as_encoded_bytes().strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name),
        None => SocketAddr::from_pathname(&path),
    };
    let sent = UnixDatagram::unbound().and_then(|s| s.send_to_addr(state.as_bytes(), &address?));
    if let Err(e) = sent {
        log::warn!("cannot notify systemd: {e}");
    }
}

pub fn die_with_parent(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        command.pre_exec(|| match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        });
    }
}
