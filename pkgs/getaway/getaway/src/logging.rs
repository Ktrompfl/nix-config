use log::Level;
use std::{fmt::Write as _, io::Write};

pub fn init() {
    let mut builder = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if on_journal() {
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
