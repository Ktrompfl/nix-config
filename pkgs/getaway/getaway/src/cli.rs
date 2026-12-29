use clap::{Parser, Subcommand, ValueEnum, builder::BoolishValueParser, value_parser};
use std::path::PathBuf;

/// A tiling Wayland compositor
///
/// Without a command, getaway starts the compositor. Every action works both as a command and as the value of a key
/// binding in the configuration file.
#[derive(Parser)]
#[command(name = "getaway", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Start the compositor
    Run {
        /// Configuration file [default: $XDG_CONFIG_HOME/getaway/config.toml]
        #[arg(short, long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// Program to start with the compositor
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Check a configuration file without applying it
    Check {
        /// File to check [default: $XDG_CONFIG_HOME/getaway/config.toml]
        file: Option<PathBuf>,
    },
    /// Print the default configuration, which documents every option
    DefaultConfig,
    /// Render a test frame on every output and exit
    ProbeKms,
    /// Let the user pick something on the screen and print it
    ///
    /// Prints `output:<name>`, `toplevel:<id>`, `workspace:<name>`, `region:<x>,<y>,<width>,<height>` or
    /// `point:<x>,<y>`.
    Pick {
        /// What may be picked: output, toplevel, workspace, region, point [default: $BLIT_TYPES]
        types: Vec<String>,
    },
    #[command(flatten)]
    Message(Message),
}

#[derive(Parser)]
#[command(no_binary_name = true)]
pub struct Request {
    #[command(subcommand)]
    pub message: Message,
}

#[derive(Subcommand)]
pub enum Message {
    /// Print where the focused window, workspace or output is, as `<x>,<y> <width>x<height>`
    Focused {
        what: Target,
        /// Print its identifier in the format of `pick` instead
        #[arg(long)]
        id: bool,
    },
    /// List the connected outputs
    Outputs,
    /// List the input devices
    Inputs,
    /// Print or set the log filter (RUST_LOG syntax) until the next reload
    Log { filter: Option<String> },
    /// Print or set the seconds between stats lines until the next reload; 0 turns them off
    Stats { seconds: Option<f64> },
    #[command(flatten)]
    Action(Action),
}

#[derive(Clone, Debug, Parser)]
#[command(no_binary_name = true, disable_help_flag = true, disable_help_subcommand = true)]
pub struct Bind {
    #[arg(long)]
    pub repeat: bool,
    #[arg(long)]
    pub locked: bool,
    #[arg(long)]
    pub inhibitable: bool,
    #[command(subcommand)]
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Subcommand)]
pub enum Action {
    /// Focus the window in a direction, or the next edge when an edge is selected
    Focus { direction: Direction },
    /// Swap the focused window in a direction, or move the selected edge
    Move {
        direction: Direction,
        /// Pixels an edge moves
        #[arg(long, default_value_t = 10, value_parser = value_parser!(i32).range(1..))]
        step: i32,
    },
    /// Select the window's edge in a direction, or the window next to the selected edge
    Edge { direction: Direction },
    /// Turn the two sides of an edge
    Rotate {
        #[arg(default_value = "clockwise")]
        turn: Turn,
    },
    /// Swap the two sides of an edge
    Flip,
    /// Close the focused window
    Close,
    /// Kill the program of the focused window
    Kill,
    /// Toggle fullscreen for the focused window
    Fullscreen,
    /// Show a workspace
    Workspace {
        #[arg(value_parser = value_parser!(u8).range(..10))]
        number: u8,
    },
    /// Show the next workspace of the output
    NextWorkspace,
    /// Show the previous workspace of the output
    PreviousWorkspace,
    /// Show the workspace that was focused before this one
    LastWorkspace,
    /// Move the focused window to a workspace
    MoveToWorkspace {
        #[arg(value_parser = value_parser!(u8).range(..10))]
        number: u8,
    },
    /// Move the pointer to the focused window
    WarpPointer,
    /// Make an output mirror another one, or a normal output again
    Mirror {
        /// Name of the output that mirrors
        output: String,
        /// Name of the output to show, or `off`
        source: String,
    },
    /// Hold or release the image on mirroring outputs
    FreezeMirrors {
        #[arg(value_name = "on|off", action = clap::ArgAction::Set, value_parser = BoolishValueParser::new())]
        freeze: bool,
    },
    /// Run a shell command
    Exec {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Switch to another virtual terminal
    SwitchVt {
        #[arg(value_parser = value_parser!(i32).range(1..64))]
        number: i32,
    },
    /// Read the configuration file again
    Reload,
    /// End the session
    Quit,
    /// Pick the highlighted source
    PickAccept,
    /// Cancel picking
    PickCancel,
    /// Highlight the next kind of source
    PickNext,
    /// Highlight the previous kind of source
    PickPrevious,
    #[command(hide = true)]
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
pub enum Direction {
    Left,
    Down,
    Up,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
pub enum Turn {
    Clockwise,
    Counterclockwise,
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
pub enum Target {
    Window,
    Workspace,
    Output,
}
