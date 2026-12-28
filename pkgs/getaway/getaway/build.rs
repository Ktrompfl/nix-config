use clap::CommandFactory;
use clap_complete::Shell;

#[allow(dead_code)]
#[path = "src/cli.rs"]
mod cli;

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=src/cli.rs");
    println!("cargo:rerun-if-env-changed=GETAWAY_SHARE");
    let Some(out) = std::env::var_os("GETAWAY_SHARE").map(std::path::PathBuf::from) else { return Ok(()) };
    std::fs::create_dir_all(&out)?;
    let mut command = cli::Cli::command();
    for shell in [Shell::Bash, Shell::Fish, Shell::Zsh] {
        clap_complete::generate_to(shell, &mut command, "getaway", &out)?;
    }
    clap_mangen::generate_to(command.disable_help_subcommand(true), &out)
}
