use log::{Level, LevelFilter, Log, Metadata, Record};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fmt::Write as _,
    io::Write,
    sync::{Mutex, OnceLock, RwLock},
    time::{Duration, Instant},
};

pub const DEFAULT_FILTER: &str = "info,getaway=debug";

// per call site, so a message on every frame cannot flood the journal; trace is exempt
const BURST: u32 = 20;
const WINDOW: Duration = Duration::from_secs(10);

/// RUST_LOG syntax: `level,target=level,...`; the longest target that prefixes the module path wins.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct Filter {
    spec: String,
    default: LevelFilter,
    targets: Vec<(String, LevelFilter)>,
}

impl Default for Filter {
    fn default() -> Self {
        Self::parse(DEFAULT_FILTER).expect("the default log filter is valid")
    }
}

impl TryFrom<String> for Filter {
    type Error = String;

    fn try_from(spec: String) -> Result<Self, String> {
        Self::parse(&spec)
    }
}

impl Filter {
    pub fn parse(spec: &str) -> Result<Self, String> {
        let level = |l: &str| l.trim().parse().map_err(|_| format!("unknown log level {l:?}"));
        let mut filter = Filter { spec: spec.trim().into(), default: LevelFilter::Error, targets: vec![] };
        for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match part.split_once('=') {
                Some((target, l)) => filter.targets.push((target.trim().into(), level(l)?)),
                None => filter.default = level(part)?,
            }
        }
        filter.targets.sort_by_key(|(target, _)| std::cmp::Reverse(target.len()));
        Ok(filter)
    }

    pub fn level(&self, target: &str) -> LevelFilter {
        self.targets.iter().find(|(t, _)| target.starts_with(t.as_str())).map_or(self.default, |&(_, l)| l)
    }

    pub fn spec(&self) -> &str {
        &self.spec
    }

    fn max(&self) -> LevelFilter {
        self.targets.iter().map(|&(_, l)| l).fold(self.default, Ord::max)
    }
}

struct Logger {
    journal: bool,
    filter: RwLock<Filter>,
    sites: Mutex<Sites>,
}

// call site -> (window start, lines in it, lines dropped)
type Sites = HashMap<(&'static str, u32), (Instant, u32, u32)>;

static LOGGER: OnceLock<Logger> = OnceLock::new();

impl Logger {
    // None drops the record; Some(n) says how many before it were dropped
    fn admit(&self, r: &Record) -> Option<u32> {
        let (Some(file), Some(line)) = (r.file_static(), r.line()) else { return Some(0) };
        if r.level() == Level::Trace {
            return Some(0);
        }
        let now = Instant::now();
        let mut sites = self.sites.lock().unwrap_or_else(|e| e.into_inner());
        let (since, count, dropped) = sites.entry((file, line)).or_insert((now, 0, 0));
        if now.duration_since(*since) >= WINDOW {
            (*since, *count) = (now, 0);
        }
        *count += 1;
        if *count > BURST {
            *dropped += 1;
            return None;
        }
        Some(std::mem::take(dropped))
    }
}

impl Log for Logger {
    fn enabled(&self, m: &Metadata) -> bool {
        m.level() <= self.filter.read().unwrap_or_else(|e| e.into_inner()).level(m.target())
    }

    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let Some(dropped) = self.admit(r) else { return };
        let mut message = r.args().to_string();
        if dropped > 0 {
            let _ = write!(message, " ({dropped} more dropped)");
        }
        let text = match self.journal {
            true => journal_record(r.level(), r.target(), &message),
            false => format!("{:5} {}: {message}\n", r.level(), r.target()),
        };
        let _ = std::io::stderr().lock().write_all(text.as_bytes());
    }

    fn flush(&self) {}
}

pub fn init() {
    let filter = std::env::var("RUST_LOG").ok().and_then(|s| Filter::parse(&s).ok()).unwrap_or_default();
    let max = filter.max();
    let logger =
        LOGGER.get_or_init(|| Logger { journal: on_journal(), filter: RwLock::new(filter), sites: Mutex::default() });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(max);
    }
    std::panic::set_hook(Box::new(|info| {
        log::error!("{info}\n{}", std::backtrace::Backtrace::force_capture());
    }));
}

pub fn set_filter(filter: Filter) {
    let Some(logger) = LOGGER.get() else { return };
    log::set_max_level(filter.max());
    *logger.filter.write().unwrap_or_else(|e| e.into_inner()) = filter;
}

pub fn filter() -> Option<String> {
    Some(LOGGER.get()?.filter.read().unwrap_or_else(|e| e.into_inner()).spec().into())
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
