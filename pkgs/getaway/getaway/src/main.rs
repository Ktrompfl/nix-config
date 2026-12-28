use clap::Parser;
use getaway::{
    cli::{Cli, Command},
    config::{self, Config},
    desktop::Desktop,
    logging,
};
use std::{
    error::Error,
    io::Write,
    path::{Path, PathBuf},
};

fn main() {
    let command = Cli::parse().command.unwrap_or(Command::Run { config: None, command: vec![] });
    let result = match command {
        Command::Run { config, command } => logged(|| run(config, &command)),
        Command::ProbeKms => logged(|| server::probe_kms(load(None).server())),
        Command::Check { file } => check(file.as_deref()),
        Command::DefaultConfig => print(config::DEFAULT),
        Command::Pick { types } => pick(types),
        Command::Message(_) => send(&std::env::args().skip(1).collect::<Vec<_>>()),
    };
    if let Err(e) = result {
        eprintln!("{}", e.to_string().trim_end());
        std::process::exit(1);
    }
}

fn logged(f: impl FnOnce() -> Result<(), Box<dyn Error>>) -> Result<(), Box<dyn Error>> {
    logging::init("getaway");
    if let Err(e) = f() {
        log::error!("{e}");
        std::process::exit(1);
    }
    Ok(())
}

fn load(path: Option<&Path>) -> Config {
    Config::load(path).unwrap_or_else(|e| {
        log::error!("using the default configuration: {e}");
        Config::parse("").expect("the default configuration is valid")
    })
}

fn run(path: Option<PathBuf>, command: &[String]) -> Result<(), Box<dyn Error>> {
    let desktop = Desktop::new(load(path.as_deref()), path);
    let config = desktop.server();
    server::run(Box::new(desktop), config, command)
}

fn check(path: Option<&Path>) -> Result<(), Box<dyn Error>> {
    Config::load(path)?;
    Ok(())
}

fn print(text: &str) -> Result<(), Box<dyn Error>> {
    Ok(std::io::stdout().write_all(text.as_bytes())?)
}

fn pick(mut types: Vec<String>) -> Result<(), Box<dyn Error>> {
    if types.is_empty() {
        types = std::env::var("BLIT_TYPES").unwrap_or_default().split_whitespace().map(String::from).collect();
    }
    types.insert(0, "pick".into());
    send(&types)
}

fn send(args: &[String]) -> Result<(), Box<dyn Error>> {
    let variable = |name| std::env::var_os(name).map(PathBuf::from).ok_or(format!("{name} is not set"));
    let socket = variable("XDG_RUNTIME_DIR")?.join(variable("WAYLAND_DISPLAY")?);
    let reply = server::request(&socket, args).map_err(|e| format!("cannot reach getaway: {e}"))?;
    print(&reply?)
}
