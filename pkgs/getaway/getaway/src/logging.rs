use log::Level;
use std::{
    fmt::Write as _,
    io::{IsTerminal, Write},
    os::{fd::AsFd, unix::net::UnixStream},
};

const JOURNAL: &str = "/run/systemd/journal/stdout";

pub fn init(identifier: &str) {
    let journal = on_journal() || std::io::stderr().is_terminal() && connect(identifier).is_ok();
    let mut builder = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if journal {
        builder.format(|buf, r| buf.write_all(journal_record(r.level(), r.target(), &r.args().to_string()).as_bytes()));
    }
    builder.init();
    std::panic::set_hook(Box::new(|info| {
        log::error!("{info}\n{}", std::backtrace::Backtrace::force_capture());
    }));
}

pub fn journal_record(level: Level, target: &str, message: &str) -> String {
    let priority = match level {
        Level::Error => 3,
        Level::Warn => 4,
        Level::Info => 6,
        Level::Debug | Level::Trace => 7,
    };
    message.lines().fold(String::new(), |mut out, line| {
        let _ = writeln!(out, "<{priority}>{target}: {line}");
        out
    })
}

fn on_journal() -> bool {
    let Some(stream) = std::env::var_os("JOURNAL_STREAM") else { return false };
    let Ok(stat) = rustix::fs::fstat(std::io::stderr()) else { return false };
    stream.to_str() == Some(&format!("{}:{}", stat.st_dev, stat.st_ino))
}

fn connect(identifier: &str) -> std::io::Result<()> {
    let mut stream = UnixStream::connect(JOURNAL)?;
    stream.write_all(format!("{identifier}\n\n6\n1\n0\n0\n0\n").as_bytes())?;
    stream.shutdown(std::net::Shutdown::Read)?;
    rustix::stdio::dup2_stdout(stream.as_fd())?;
    rustix::stdio::dup2_stderr(stream.as_fd())?;
    Ok(())
}
