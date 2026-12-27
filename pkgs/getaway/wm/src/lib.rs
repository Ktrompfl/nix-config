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

pub struct Theme {
    pub background: Color,
    pub border_focused: Color,
    pub selection: Color,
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
    fn bell(&mut self, _w: WindowId) {}
    fn pick(&mut self, _pick: Option<Pick>) {}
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
    fn modifiers(&mut self, _mods: Mods) -> bool {
        false
    }
    fn arrange(&self, out: &mut Arrangement);
}

#[derive(Debug)]
pub enum Request {
    Spawn(Vec<String>),
    Close(WindowId),
    Kill(WindowId),
    Quit,
    SwitchVt(i32),
    StepVt(i32),
    FreezeMirrors(bool),
    Pick(Option<Picked>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Source,
    Point,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picked {
    Window(WindowId),
    Workspace(String),
    Output(OutputId),
    Point,
}

pub const PICK_MODE: &str = "pick";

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

    pub fn kill(&mut self, w: Option<WindowId>) {
        self.requests.extend(w.map(Request::Kill));
    }

    pub fn pick(&mut self, picked: Option<Picked>) {
        self.requests.push(Request::Pick(picked));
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

pub use kbvm::{Keysym, syms as key};

type Action<W> = Box<dyn Fn(&mut W, &mut Cx)>;

pub struct Binding<W> {
    mods: Mods,
    keysym: Keysym,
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

    pub fn repeating(&mut self) -> &mut Self {
        self.repeat = true;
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
    fn push(&mut self, binding: (Mods, Keysym, bool, bool), action: Action<W>) -> &mut Binding<W> {
        let (mods, keysym, repeat, locked) = binding;
        self.keys.push(Binding { mods, keysym, repeat, locked, inhibitable: false, action });
        self.keys.last_mut().unwrap()
    }

    pub fn bind(&mut self, mods: Mods, keysym: Keysym, action: impl Fn(&mut W, &mut Cx) + 'static) -> &mut Binding<W> {
        self.push((mods, keysym, false, false), Box::new(action))
    }

    pub fn repeat(
        &mut self,
        mods: Mods,
        keysym: Keysym,
        action: impl Fn(&mut W, &mut Cx) + 'static,
    ) -> &mut Binding<W> {
        self.push((mods, keysym, true, false), Box::new(action))
    }

    pub fn always(
        &mut self,
        mods: Mods,
        keysym: Keysym,
        action: impl Fn(&mut W, &mut Cx) + 'static,
    ) -> &mut Binding<W> {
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
    fn key(&mut self, mods: Mods, keysym: Keysym, restrict: Restrict, cx: &mut Cx) -> Option<bool>;
    fn pick(&mut self, pick: Option<Pick>);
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

    fn pick(&mut self, pick: Option<Pick>) {
        self.mode = pick.map(|_| PICK_MODE);
        self.wm.pick(pick);
    }

    fn key(&mut self, mods: Mods, keysym: Keysym, restrict: Restrict, cx: &mut Cx) -> Option<bool> {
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

fn find<W>(b: &Bindings<W>, mods: Mods, keysym: Keysym, restrict: Restrict, always: bool) -> Option<&Binding<W>> {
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
