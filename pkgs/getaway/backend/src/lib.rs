#![forbid(unsafe_code)]

use serde::Deserialize;
use std::os::fd::OwnedFd;

pub type OutputId = u32;

#[macro_export]
macro_rules! settings {
    ($(#[$meta:meta])* pub struct $name:ident { $($(#[$attribute:meta])* pub $field:ident: $type:ty,)* }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
        #[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
        pub struct $name {
            $($(#[$attribute])* pub $field: Option<$type>,)*
        }

        impl $name {
            pub fn merge(self, newer: Self) -> Self {
                Self { $($field: newer.$field.or(self.$field),)* }
            }
        }
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    pub refresh: u32,
}

impl Mode {
    pub fn satisfies(&self, wanted: &Mode) -> bool {
        let refresh = wanted.refresh == 0 || self.refresh.abs_diff(wanted.refresh) < 500;
        (self.width, self.height) == (wanted.width, wanted.height) && refresh
    }
}

impl TryFrom<String> for Mode {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let parse = || {
            let (size, hz) = text.split_once('@').unwrap_or((&text, "0"));
            let (width, height) = size.split_once('x')?;
            let hz: f64 = hz.trim_end_matches("Hz").parse().ok()?;
            let mode = Mode {
                width: width.parse().ok()?,
                height: height.parse().ok()?,
                refresh: (hz * 1000.0).round() as u32,
            };
            (mode.width > 0 && mode.height > 0 && hz >= 0.0).then_some(mode)
        };
        parse().ok_or_else(|| format!("invalid mode {text:?}, expected \"<width>x<height>@<hz>\""))
    }
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}x{}@{}", self.width, self.height, f64::from(self.refresh) / 1000.0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct OutputInfo {
    pub id: OutputId,
    pub name: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    pub modes: Vec<Mode>,
    pub preferred: Option<Mode>,
    pub mode: Mode,
    pub scale: f64,
    pub physical: (i32, i32),
}

impl OutputInfo {
    pub fn identity(&self) -> [&str; 4] {
        [&self.name, &self.make, &self.model, &self.serial]
    }

    pub fn builtin(&self) -> bool {
        ["eDP-", "LVDS-", "DSI-"].iter().any(|kind| self.name.starts_with(kind))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollAxis {
    pub value: f64,
    pub value120: i32,
    pub inverted: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    pub source: u32,
    pub axes: [Option<ScrollAxis>; 2],
}

impl Scroll {
    pub const WHEEL: u32 = 0;
    pub const FINGER: u32 = 1;
    pub const CONTINUOUS: u32 = 2;
    pub const WHEEL_TILT: u32 = 3;
}

#[derive(Clone, Copy, Debug)]
pub struct Flip {
    pub time: std::time::Duration,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureKind {
    Swipe,
    Pinch,
    Hold,
}

#[derive(Clone, Copy, Debug)]
pub enum Gesture {
    Begin(GestureKind, u32),
    Update { dx: f64, dy: f64, scale: f64, rotation: f64 },
    End(bool),
}

#[derive(Clone, Debug)]
pub enum Touch {
    Down { slot: u32, x: f64, y: f64, output: Option<String> },
    Motion { slot: u32, x: f64, y: f64 },
    Up { slot: u32 },
    Frame,
    Cancel,
}

#[derive(Debug)]
pub enum Event {
    Output(OutputEvent),
    Input(InputEvent),
    Frame { output: OutputId, flip: Option<Flip> },
    Vblank { output: OutputId, vblank: Flip },
    Session(bool),
    GpuLost,
    Close,
}

#[derive(Debug)]
pub enum OutputEvent {
    Added(OutputInfo),
    Changed(OutputInfo),
    Removed(OutputId),
    GammaFailed(OutputId),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Leds {
    pub num: bool,
    pub caps: bool,
    pub scroll: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeymapNames {
    pub layout: String,
    pub variant: String,
    pub options: Vec<String>,
}

#[derive(Debug)]
pub enum InputEvent {
    Keymap(OwnedFd, u32),
    ActiveKeymap(Option<KeymapNames>),
    Key { key: u32, pressed: bool },
    Modifiers([u32; 4]),
    Motion { output: OutputId, x: f64, y: f64 },
    AbsoluteMotion { x: f64, y: f64 },
    Button { button: u32, pressed: bool },
    Scroll(Scroll),
    PointerLeft,
    RelativeMotion { delta: [f64; 4], usec: u64 },
    Gesture(Gesture),
    Touchscreen(bool),
    Touch(Touch),
    Lid { closed: bool },
}
