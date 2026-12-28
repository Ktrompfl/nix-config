use crate::State;
use rustix::fs::{FlockOperation, flock};
use std::{
    env,
    fs::{self, File},
    io,
    os::unix::net::UnixListener,
    path::PathBuf,
    process::Command,
};

pub struct Socket {
    pub listener: UnixListener,
    pub name: String,
    pub path: Option<PathBuf>,
    pub _lock: Option<File>,
}

impl Socket {
    pub fn bind() -> io::Result<Self> {
        let dir = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or(io::Error::other("XDG_RUNTIME_DIR is not set"))?);
        for n in 1..32 {
            let name = format!("wayland-{n}");
            let path = dir.join(&name);
            let lock = File::options().create(true).truncate(false).write(true).open(path.with_extension("lock"))?;
            if flock(&lock, FlockOperation::NonBlockingLockExclusive).is_err() {
                continue;
            }
            let _ = fs::remove_file(&path);
            let listener = UnixListener::bind(&path)?;
            listener.set_nonblocking(true)?;
            return Ok(Self { listener, name, path: Some(path), _lock: Some(lock) });
        }
        Err(io::Error::other("no free wayland socket"))
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
            let _ = fs::remove_file(path.with_extension("lock"));
        }
    }
}

const SESSION_VARIABLES: [&str; 5] =
    ["WAYLAND_DISPLAY", "DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "_JAVA_AWT_WM_NONREPARENTING"];

pub fn end() {
    crate::sys::notify("STOPPING=1");
    let status = Command::new("systemctl")
        .args(["--user", "unset-environment"])
        .args(SESSION_VARIABLES)
        .env_remove("NOTIFY_SOCKET")
        .status();
    if !status.as_ref().is_ok_and(|s| s.success()) {
        log::warn!("cannot unset the session environment: {status:?}");
    }
}

impl State {
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.env("WAYLAND_DISPLAY", &self.socket.name).env_remove("NOTIFY_SOCKET").env_remove("RUST_LOG");
        command.env("XDG_CURRENT_DESKTOP", "getaway").env("XDG_SESSION_TYPE", "wayland");
        command.env("_JAVA_AWT_WM_NONREPARENTING", "1");
        let crate::Config { xwayland, cursor, .. } = &self.config;
        command.envs(xwayland.iter().map(|display| ("DISPLAY", display)));
        command.envs(cursor.theme.iter().map(|theme| ("XCURSOR_THEME", theme)));
        command.envs(cursor.size.iter().map(|size| ("XCURSOR_SIZE", size.to_string())));
        command
    }

    pub fn spawn(&mut self, command: &[String]) {
        let Some((program, args)) = command.split_first() else { return };
        match self.command(program).args(args).spawn() {
            Ok(child) => self.children.push(child),
            Err(e) => log::warn!("cannot spawn {program}: {e}"),
        }
    }

    pub fn export_session_environment(&self) {
        let variables = SESSION_VARIABLES.into_iter().filter(|&v| v != "DISPLAY" || self.config.xwayland.is_some());
        let mut command = self.command("dbus-update-activation-environment");
        let status = command.arg("--systemd").args(variables).status();
        if !status.as_ref().is_ok_and(|s| s.success()) {
            log::warn!("cannot export the session environment: {status:?}");
        }
    }

    pub fn uphold_graphical_session(&mut self) {
        let mut command = self.command("systemd-run");
        command.args(["--user", "--scope", "--collect", "--quiet"]);
        command.arg(format!("--unit=getaway-session-{}", std::process::id()));
        command.args(["--property=Upholds=graphical-session.target", "--property=Before=graphical-session.target"]);
        command.args(["--property=Upholds=graphics-initialized.target"]);
        if self.config.xwayland.is_some() {
            command.args(["--property=Upholds=getaway-xwayland.socket"]);
        }
        command.args(["--property=Wants=graphical-session-pre.target", "--", "sleep", "infinity"]);
        crate::sys::die_with_parent(&mut command);
        match command.spawn() {
            Ok(child) => self.children.push(child),
            Err(e) => log::warn!("cannot start the graphical session scope: {e}"),
        }
    }
}
