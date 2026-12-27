use getaway::config;
use wm::{Bindings, Shell};

fn main() {
    getaway::logging::init("getaway");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("--probe-kms") => server::probe_kms(config::server()),
        Some("--pick") => pick(),
        _ => {
            let mut bindings = Bindings::default();
            config::bindings(&mut bindings);
            let shell = Shell::new(config::wm(config::theme()), bindings);
            server::run(Box::new(shell), config::server(), &args)
        }
    };
    if let Err(e) = result {
        log::error!("{e}");
        std::process::exit(1);
    }
}

fn pick() -> Result<(), Box<dyn std::error::Error>> {
    let env = |name| std::env::var_os(name).ok_or(format!("{name} is not set"));
    let display = std::path::PathBuf::from(env("WAYLAND_DISPLAY")?);
    let types = std::env::var("BLIT_TYPES").unwrap_or_default();
    let reply = server::pick(&std::path::PathBuf::from(env("XDG_RUNTIME_DIR")?).join(display), &types)?;
    print!("{reply}");
    if reply.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}
