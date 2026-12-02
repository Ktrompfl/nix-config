#![forbid(unsafe_code)]

pub use geom::{Color, Rect, Region};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u64);

#[derive(Clone, Debug, Default)]
pub struct WindowInfo {
    pub app_id: String,
    pub title: String,
    pub tag: String,
    pub parent: Option<WindowId>,
}

pub type OutputId = u32;

#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub id: OutputId,
    pub full: Rect,
    pub usable: Rect,
    pub workspaces: Vec<usize>,
}

pub struct Theme {
    pub background: Color,
    pub border_focused: Color,
    pub selection: Color,
    /// The overlay lines (the selected edge, the focus frame) are twice this wide, at least 4.
    pub border_width: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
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
    /// The compositor holds the pointer: no client gets pointer events, and pointer locks and
    /// confinements are lifted until it lets go.
    pub pointer_held: bool,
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
    fn window_changed(&mut self, _w: WindowId, _info: &WindowInfo) -> bool {
        true
    }
    fn focus(&mut self, w: WindowId, cause: Cause);
    fn fullscreen(&mut self, _w: WindowId, _on: bool, _output: Option<OutputId>) {}
    fn pointer(&mut self, _at: Hit, _cx: &mut Cx) -> bool {
        false
    }
    fn button(&mut self, _at: Hit, _button: u32, _pressed: bool, _cx: &mut Cx) -> bool {
        false
    }
    fn workspaces(&self) -> Vec<WorkspaceInfo> {
        vec![]
    }
    fn activate_workspace(&mut self, _name: &str) {}
    /// The modifiers held down changed; true when that changes the arrangement.
    fn modifiers(&mut self, _mods: Mods) -> bool {
        false
    }
    fn arrange(&self, out: &mut Arrangement);
}

#[derive(Debug)]
pub enum Request {
    Spawn(Vec<String>),
    Close(WindowId),
    Quit,
    SwitchVt(i32),
    StepVt(i32),
    FreezeMirrors(bool),
}

#[derive(Default)]
pub struct Cx {
    pub requests: Vec<Request>,
    mode: Option<Option<&'static str>>,
}

impl Cx {
    pub fn spawn(&mut self, command: &[&str]) {
        self.requests.push(Request::Spawn(command.iter().map(|s| s.to_string()).collect()));
    }

    pub fn close(&mut self, w: Option<WindowId>) {
        self.requests.extend(w.map(Request::Close));
    }

    pub fn quit(&mut self) {
        self.requests.push(Request::Quit);
    }

    pub fn freeze_mirrors(&mut self, freeze: bool) {
        self.requests.push(Request::FreezeMirrors(freeze));
    }

    pub fn switch_vt(&mut self, vt: i32) {
        self.requests.push(Request::SwitchVt(vt));
    }

    pub fn step_vt(&mut self, delta: i32) {
        self.requests.push(Request::StepVt(delta));
    }

    pub fn enter_mode(&mut self, mode: &'static str) {
        self.mode = Some(Some(mode));
    }

    pub fn exit_mode(&mut self) {
        self.mode = Some(None);
    }
}

pub type Mods = u32;
pub const SHIFT: Mods = 1;
pub const CTRL: Mods = 4;
pub const ALT: Mods = 8;
pub const LOGO: Mods = 64;

pub mod key {
    pub const DIGITS: [u32; 10] = [0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39];
    pub const B: u32 = 0x62;
    pub const C: u32 = 0x63;
    pub const D: u32 = 0x64;
    pub const E: u32 = 0x65;
    pub const F: u32 = 0x66;
    pub const H: u32 = 0x68;
    pub const J: u32 = 0x6a;
    pub const K: u32 = 0x6b;
    pub const L: u32 = 0x6c;
    pub const M: u32 = 0x6d;
    pub const G: u32 = 0x67;
    pub const N: u32 = 0x6e;
    pub const P: u32 = 0x70;
    pub const R: u32 = 0x72;
    pub const T: u32 = 0x74;
    pub const TAB: u32 = 0xff09;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const Q: u32 = 0x71;
    pub const V: u32 = 0x76;
    pub const Z: u32 = 0x7a;
    pub const ENTER: u32 = 0xff0d;
    pub const ESC: u32 = 0xff1b;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const DELETE: u32 = 0xffff;
    pub const FN: [u32; 12] =
        [0xffbe, 0xffbf, 0xffc0, 0xffc1, 0xffc2, 0xffc3, 0xffc4, 0xffc5, 0xffc6, 0xffc7, 0xffc8, 0xffc9];
}

type Action<W> = Box<dyn Fn(&mut W, &mut Cx)>;

pub struct Binding<W> {
    mods: Mods,
    keysym: u32,
    repeat: bool,
    locked: bool,
    inhibitable: bool,
    action: Action<W>,
}

impl<W> Binding<W> {
    pub fn inhibitable(&mut self) -> &mut Self {
        self.inhibitable = true;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restrict {
    None,
    Inhibited,
    Locked,
}

pub struct Bindings<W> {
    keys: Vec<Binding<W>>,
    modes: Vec<(&'static str, Bindings<W>)>,
}

impl<W> Default for Bindings<W> {
    fn default() -> Self {
        Self { keys: vec![], modes: vec![] }
    }
}

impl<W> Bindings<W> {
    fn push(&mut self, binding: (Mods, u32, bool, bool), action: Action<W>) -> &mut Binding<W> {
        let (mods, keysym, repeat, locked) = binding;
        self.keys.push(Binding { mods, keysym, repeat, locked, inhibitable: false, action });
        self.keys.last_mut().unwrap()
    }

    pub fn bind(&mut self, mods: Mods, keysym: u32, action: impl Fn(&mut W, &mut Cx) + 'static) -> &mut Binding<W> {
        self.push((mods, keysym, false, false), Box::new(action))
    }

    pub fn repeat(&mut self, mods: Mods, keysym: u32, action: impl Fn(&mut W, &mut Cx) + 'static) -> &mut Binding<W> {
        self.push((mods, keysym, true, false), Box::new(action))
    }

    pub fn always(&mut self, mods: Mods, keysym: u32, action: impl Fn(&mut W, &mut Cx) + 'static) -> &mut Binding<W> {
        self.push((mods, keysym, false, true), Box::new(action))
    }

    pub fn mode(&mut self, name: &'static str) -> &mut Bindings<W> {
        if !self.modes.iter().any(|m| m.0 == name) {
            self.modes.push((name, Bindings::default()));
        }
        &mut self.modes.iter_mut().find(|m| m.0 == name).unwrap().1
    }
}

pub trait Policy {
    fn wm(&mut self) -> &mut dyn WindowManager;
    fn key(&mut self, mods: Mods, keysym: u32, restrict: Restrict, cx: &mut Cx) -> Option<bool>;
}

pub struct Shell<W> {
    pub wm: W,
    pub bindings: Bindings<W>,
    mode: Option<&'static str>,
}

impl<W> Shell<W> {
    pub fn new(wm: W, bindings: Bindings<W>) -> Self {
        Self { wm, bindings, mode: None }
    }
}

impl<W: WindowManager> Policy for Shell<W> {
    fn wm(&mut self) -> &mut dyn WindowManager {
        &mut self.wm
    }

    fn key(&mut self, mods: Mods, keysym: u32, restrict: Restrict, cx: &mut Cx) -> Option<bool> {
        let mods = mods & (SHIFT | CTRL | ALT | LOGO);
        let mode = self.mode.and_then(|name| self.bindings.modes.iter().find(|m| m.0 == name)).map(|m| &m.1);
        let binding = match mode {
            Some(mode) => {
                find(mode, mods, keysym, restrict, false).or_else(|| find(&self.bindings, mods, keysym, restrict, true))
            }
            None => find(&self.bindings, mods, keysym, restrict, false),
        }?;
        (binding.action)(&mut self.wm, cx);
        if let Some(mode) = cx.mode.take() {
            self.mode = mode;
        }
        Some(binding.repeat)
    }
}

fn find<W>(b: &Bindings<W>, mods: Mods, keysym: u32, restrict: Restrict, always: bool) -> Option<&Binding<W>> {
    let allowed = |b: &Binding<W>| {
        (b.locked || !always)
            && match restrict {
                Restrict::None => true,
                Restrict::Inhibited => !b.inhibitable,
                Restrict::Locked => b.locked,
            }
    };
    b.keys.iter().find(|b| (b.mods, b.keysym) == (mods, keysym) && allowed(b))
}

pub fn split(r: Rect, weights: &[f64], i: usize, horizontal: bool) -> Rect {
    let total: f64 = weights.iter().sum();
    let edge = |len: i32, upto: usize| (f64::from(len) * weights[..upto].iter().sum::<f64>() / total).round() as i32;
    match horizontal {
        true => Rect::new(r.x + edge(r.w, i), r.y, edge(r.w, i + 1) - edge(r.w, i), r.h),
        false => Rect::new(r.x, r.y + edge(r.h, i), r.w, edge(r.h, i + 1) - edge(r.h, i)),
    }
}

pub fn neighbor<T>(from: Rect, dir: Dir, candidates: impl IntoIterator<Item = (T, Rect)>) -> Option<T> {
    let (fx, fy) = from.center();
    let distance = |r: Rect| {
        let (x, y) = r.center();
        let (along, across) = match dir {
            Dir::Left => (fx - x, y - fy),
            Dir::Right => (x - fx, y - fy),
            Dir::Up => (fy - y, x - fx),
            Dir::Down => (y - fy, x - fx),
        };
        (along > 0).then_some(along + 2 * across.abs())
    };
    candidates.into_iter().filter_map(|(w, r)| Some((distance(r)?, w))).min_by_key(|c| c.0).map(|(_, w)| w)
}

pub fn edges(r: Rect, width: i32) -> [Rect; 4] {
    [
        Rect { h: width, ..r },
        Rect { y: r.bottom() - width, h: width, ..r },
        Rect { w: width, ..r },
        Rect { x: r.right() - width, w: width, ..r },
    ]
}
