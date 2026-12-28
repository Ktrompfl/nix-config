#![forbid(unsafe_code)]

pub use geom::{Color, Rect, Region};
use serde::{Deserialize, Deserializer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u64);

#[derive(Clone, Debug, Default)]
pub struct WindowInfo {
    pub app_id: String,
    pub title: String,
    pub tag: String,
    pub parent: Option<WindowId>,
    pub modal: bool,
}

pub type OutputId = u32;

#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub id: OutputId,
    pub full: Rect,
    pub usable: Rect,
    pub workspaces: Vec<usize>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Theme {
    #[serde(deserialize_with = "color")]
    pub background: Color,
    #[serde(deserialize_with = "color")]
    pub border_focused: Color,
    #[serde(deserialize_with = "color")]
    pub selection: Color,
    pub border_width: i32,
}

fn color<'de, D: Deserializer<'de>>(d: D) -> Result<Color, D::Error> {
    let text = String::deserialize(d)?;
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()));
    let rgb = digits.and_then(|d| u32::from_str_radix(d, 16).ok());
    rgb.map(|rgb| 0xff00_0000 | rgb)
        .ok_or_else(|| serde::de::Error::custom(format!("invalid color {text:?}, expected \"#rrggbb\"")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    pub const ALL: [Dir; 4] = [Dir::Left, Dir::Right, Dir::Up, Dir::Down];
}

#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub window: WindowId,
    pub rect: Rect,
    pub activated: bool,
    pub fullscreen: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Deco {
    Fill(Rect, Color),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Arrangement {
    pub background: Color,
    pub decorations: Vec<Deco>,
    pub windows: Vec<Placed>,
    pub overlay: Vec<Deco>,
    pub focus: Option<WindowId>,
    pub pointer: Option<Rect>,
    pub warps: u64,
    pub pointer_held: bool,
    pub cursor: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hit {
    Window(WindowId),
    Output(OutputId),
    #[default]
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Pointer,
    Keyboard,
    Client,
    Activation,
    User,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceInfo {
    pub name: String,
    pub output: Option<OutputId>,
    pub active: bool,
    pub urgent: bool,
}

pub trait WindowManager {
    fn outputs_changed(&mut self, outputs: &[Output]);
    fn window_added(&mut self, w: WindowId, info: &WindowInfo);
    fn window_removed(&mut self, w: WindowId);
    fn window_changed(&mut self, w: WindowId, info: &WindowInfo) -> bool;
    fn focus(&mut self, w: WindowId, cause: Cause);
    fn bell(&mut self, w: WindowId);
    fn pick(&mut self, pick: Option<Pick>);
    fn fullscreen(&mut self, w: WindowId, on: bool, output: Option<OutputId>);
    fn pointer(&mut self, at: Hit, pos: (f64, f64), requests: &mut Vec<Request>) -> bool;
    fn button(&mut self, at: Hit, pos: (f64, f64), button: u32, pressed: bool, requests: &mut Vec<Request>) -> bool;
    fn workspaces(&self) -> Vec<WorkspaceInfo>;
    fn activate_workspace(&mut self, name: &str);
    fn modifiers(&mut self, mods: Mods) -> bool;
    fn arrange(&self, out: &mut Arrangement);
}

#[derive(Debug)]
pub enum Request {
    Spawn(Vec<String>),
    Close(WindowId),
    Kill(WindowId),
    Quit,
    SwitchVt(i32),
    FreezeMirrors(bool),
    Pick(Option<Picked>),
    Identify(Picked),
    Mirror { output: String, source: String },
    Outputs,
    Inputs,
    Reload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Source { region: bool },
    Point,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picked {
    Window(WindowId),
    Workspace(String),
    Output(OutputId),
    Point,
    Region(Rect),
}

pub type Mods = u32;
pub const SHIFT: Mods = 1;
pub const CTRL: Mods = 4;
pub const ALT: Mods = 8;
pub const LOGO: Mods = 64;

pub use kbvm::{Keysym, syms as key};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trigger {
    Key(Keysym),
    Button(u32),
    Swipe(u32, Dir),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restrict {
    None,
    Inhibited,
    Locked,
}

pub trait Policy {
    fn wm(&mut self) -> &mut dyn WindowManager;
    fn bound(&self, mods: Mods, trigger: Trigger, restrict: Restrict) -> bool;
    fn trigger(
        &mut self,
        mods: Mods,
        trigger: Trigger,
        restrict: Restrict,
        requests: &mut Vec<Request>,
    ) -> Option<bool>;
    fn reload(&mut self) -> Result<(), String>;
    fn command(&mut self, args: &[String], requests: &mut Vec<Request>) -> Result<String, String>;
}
