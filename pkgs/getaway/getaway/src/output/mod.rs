pub mod profile;
pub mod render;
pub mod scale;
pub mod scene;

use crate::{
    State, layer_shell,
    output_management::Management,
    render::{Content, Layer},
    scale::WlOutput,
    session_lock,
};
use kms::{Mode, OutputEvent, OutputId, OutputInfo};
use serde::{Deserialize, Deserializer};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};
use wire::*;
use wm::Rect;

#[derive(Default)]
pub struct Display {
    pub overrides: HashMap<[String; 4], OutputConfig>,
    pub management: Management,
    pub lid_closed: bool,
    pub removed_globals: Vec<u32>,
    next_global: u32,
}

pub const GLOBAL_BASE: u32 = 1000;
pub const VERSION: u32 = 4;
const NO_MIRROR: &str = "off";

kms::settings! {
    pub struct OutputConfig {
        pub enabled: bool,
        pub mode: Mode,
        pub position: (i32, i32),
        pub scale: f64,
        #[serde(deserialize_with = "transform")]
        pub transform: u32,
        pub vrr: bool,
        pub workspaces: Vec<usize>,
        pub mirror: String,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Transform {
    Normal,
    #[serde(rename = "90")]
    Rotated90,
    #[serde(rename = "180")]
    Rotated180,
    #[serde(rename = "270")]
    Rotated270,
    Flipped,
    #[serde(rename = "flipped-90")]
    Flipped90,
    #[serde(rename = "flipped-180")]
    Flipped180,
    #[serde(rename = "flipped-270")]
    Flipped270,
}

fn transform<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    Ok(Some(Transform::deserialize(d)? as u32))
}

impl OutputConfig {
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    pub fn has_vrr(&self) -> bool {
        self.vrr.unwrap_or(false)
    }
}

pub fn override_of(st: &State, info: &OutputInfo) -> ([String; 4], OutputConfig) {
    let identity = info.identity().map(String::from);
    let current = st.display.overrides.get(&identity).cloned().unwrap_or_default();
    (identity, current)
}

#[derive(Default)]
pub struct Output {
    pub id: OutputId,
    pub cursor_direct: bool,
    pub overlay_shown: Option<(u64, (i32, i32))>,
    pub cursor_refresh: bool,
    pub overlay_why: Option<&'static str>,
    pub info: OutputInfo,
    pub rect: Rect,
    pub usable: Rect,
    pub scale: f64,
    pub transform: u32,
    pub enabled: bool,
    pub off: bool,
    pub dirty: bool,
    pub vrr: bool,
    pub frames: u64,
    pub damage: Damage,
    pub next_vblank: Option<Instant>,
    pub cursor_shown: Option<(u64, (i32, i32))>,
    pub mirror: Option<OutputId>,
    pub frozen: Option<(gfx::TexId, (i32, i32), u64)>,
    pub gpu_cost: Duration,
    pub latch: Latch,
    pub gpu_frame: Option<u64>,
    pub aimed: Option<Instant>,
    pub scanout: Option<u64>,
    pub retry: Option<Instant>,
    workspaces: Vec<usize>,
    global: Option<u32>,
}

impl Output {
    pub fn frame(&self) -> gfx::Frame {
        gfx::Frame { size: (self.info.mode.width, self.info.mode.height), transform: self.transform }
    }

    pub fn in_layout(&self) -> bool {
        self.enabled && self.mirror.is_none()
    }

    pub fn period(&self) -> Duration {
        Duration::from_nanos(1_000_000_000_000 / u64::from(self.info.mode.refresh.max(1000)))
    }

    pub fn render_at(&self, tearing: bool) -> Option<Instant> {
        let budget = self.latch.budget().min(self.period());
        let latch = self.next_vblank.filter(|_| !self.vrr && !tearing).map(|vblank| vblank - budget);
        latch.max(self.retry)
    }
}

pub fn event(st: &mut State, event: OutputEvent) {
    if let OutputEvent::Changed(_) | OutputEvent::Removed(_) = event {
        st.gpu.scanout_targets.drain().for_each(|(_, texture)| st.gpu.renderer.free(texture));
        st.outputs.iter_mut().for_each(|o| o.damage = Damage::default());
    }
    match event {
        OutputEvent::Added(info) => {
            st.outputs.push(Output { id: info.id, scale: info.scale, info, dirty: true, ..Default::default() })
        }
        OutputEvent::Changed(info) => {
            if let Some(output) = find_mut(st, info.id) {
                output.info = info;
            }
        }
        OutputEvent::Removed(id) => removed(st, id),
        OutputEvent::GammaFailed(id) => return crate::gamma::failed(st, id),
    }
    reconfigure(st);
}

fn removed(st: &mut State, id: OutputId) {
    if let Some(index) = st.outputs.iter().position(|o| o.id == id) {
        st.outputs[index].enabled = false;
        advertise(st);
        if let Some((texture, ..)) = st.outputs.remove(index).frozen {
            st.gpu.renderer.free(texture);
        }
        crate::output_power::output_removed(st, id);
        crate::gamma::failed(st, id);
    }
    crate::render::callbacks_done(st, id);
    for ((c, feedback), ..) in st.frames.feedback.extract_if(.., |p| p.1 == id).collect::<Vec<_>>() {
        crate::surface::discard(st, c, vec![feedback]);
    }
}

pub fn wanted(st: &State, info: &OutputInfo) -> OutputConfig {
    st.config.output(info).merge(override_of(st, info).1)
}

pub fn mirror(st: &mut State, name: &str, source: &str) -> Result<(), String> {
    let known = |name: &str| {
        let info = st.outputs.iter().map(|o| &o.info).find(|info| info.name == name);
        info.cloned().ok_or_else(|| format!("no output {name}, see `getaway outputs`"))
    };
    let info = known(name)?;
    let mirrored = |info: &OutputInfo| wanted(st, info).mirror.filter(|m| m != NO_MIRROR);
    if source != NO_MIRROR {
        if source == name {
            return Err(format!("{name} cannot mirror itself"));
        }
        if let Some(other) = mirrored(&known(source)?) {
            return Err(format!("{source} itself mirrors {other}"));
        }
    }
    if mirrored(&info).as_deref().unwrap_or(NO_MIRROR) == source {
        return Ok(());
    }
    let (identity, current) = override_of(st, &info);
    st.display.overrides.insert(identity, OutputConfig { mirror: Some(source.into()), ..current });
    reconfigure(st);
    Ok(())
}

pub fn list(st: &State) -> String {
    let line = |o: &Output| {
        let state = match o.mirror.and_then(|m| find(st, m)) {
            _ if !o.enabled => "disabled".into(),
            Some(source) => format!("mirrors {}", source.info.name),
            None => format!("at {},{} scale {}", o.rect.x, o.rect.y, o.scale),
        };
        let [name, make, model, serial] = o.info.identity();
        format!("{name}\t{make} {model} {serial}\t{}\t{state}\n", o.info.mode)
    };
    st.outputs.iter().map(line).collect()
}

pub fn reconfigure(st: &mut State) -> bool {
    let mut configured = true;
    let infos: Vec<OutputInfo> = st.outputs.iter().map(|o| o.info.clone()).collect();
    let mut configs: Vec<OutputConfig> = infos.iter().map(|info| wanted(st, info)).collect();
    let independent = |c: &OutputConfig| c.is_enabled() && c.mirror.as_deref().is_none_or(|m| m == NO_MIRROR);
    if st.display.lid_closed && infos.iter().zip(&configs).any(|(info, c)| !info.builtin() && independent(c)) {
        let panels = infos.iter().zip(&mut configs).filter(|(info, _)| info.builtin());
        panels.for_each(|(_, c)| c.enabled = Some(false));
    }
    let source = |name: &String| {
        let index = st.outputs.iter().position(|o| &o.info.name == name)?;
        independent(&configs[index]).then_some(st.outputs[index].id)
    };
    let mirrors: Vec<Option<OutputId>> = configs.iter().map(|c| c.mirror.as_ref().and_then(source)).collect();
    let mut placed_right = 0;
    for (o, (config, mirror)) in st.outputs.iter_mut().zip(configs.into_iter().zip(mirrors)) {
        if let Err(e) = st.backend.configure(
            o.id,
            config.mode.or(o.info.preferred),
            config.has_vrr(),
            config.is_enabled() && !o.off,
        ) {
            log::warn!("cannot configure output {}: {e}", o.info.name);
            configured = false;
        }
        o.scale = config.scale.unwrap_or(o.info.scale);
        (o.transform, o.enabled, o.vrr, o.workspaces, o.mirror) = (
            config.transform.unwrap_or(0) & 7,
            config.is_enabled(),
            config.has_vrr(),
            config.workspaces.unwrap_or_default(),
            mirror,
        );
        let (w, h) = o.frame().logical_size();
        let size = (logical(w, o.scale), logical(h, o.scale));
        let (x, y) = config.position.unwrap_or((placed_right, 0));
        if o.in_layout() {
            placed_right = placed_right.max(x + size.0);
        }
        o.rect = if o.mirror.is_some() { Rect::default() } else { Rect::new(x, y, size.0, size.1) };
        o.dirty = true;
        o.damage = Damage::default();
        if let Some((texture, ..)) = o.frozen.take_if(|_| o.mirror.is_none()) {
            st.gpu.renderer.free(texture);
        }
    }
    advertise(st);
    layer_shell::arrange(st);
    session_lock::reconfigure(st);
    crate::capture::outputs_changed(st);
    crate::output_management::changed(st);
    notify_wm(st);
    st.changed.clients = true;
    st.changed.scene = true;
    configured
}

#[derive(Default)]
pub struct Damage {
    shown: Vec<(Rect, Content)>,
    history: VecDeque<Vec<Rect>>,
    frame: u64,
    drawn: HashMap<u64, u64>,
}

impl Damage {
    pub fn update(&mut self, layers: &[Layer], partial: impl Fn(&Layer, u64) -> Option<Rect>) -> Vec<Rect> {
        let contents: Vec<(Rect, Content)> = layers.iter().map(|l| (l.op.area(), l.content)).collect();
        if self.shown == contents {
            return vec![];
        }
        let place = |c: &(Rect, Content)| (c.0, c.1.id);
        let old: HashMap<(Rect, u64), u64> = self.shown.iter().map(|c| (place(c), c.1.version)).collect();
        let new: HashSet<(Rect, u64)> = contents.iter().map(place).collect();
        let mut changed: Vec<Rect> = self.shown.iter().filter(|c| !new.contains(&place(c))).map(|c| c.0).collect();
        for (layer, c) in layers.iter().zip(&contents) {
            match old.get(&place(c)) {
                None => changed.push(c.0),
                Some(&version) if version != c.1.version => changed.push(partial(layer, version).unwrap_or(c.0)),
                Some(_) => {}
            }
        }
        let kept = self.shown.iter().filter(|c| new.contains(&place(c)));
        let still = contents.iter().filter(|c| old.contains_key(&place(c)));
        changed.extend(kept.zip(still).filter(|(a, b)| place(a) != place(b)).flat_map(|(a, b)| [a.0, b.0]));
        let changed = disjoint(changed);
        self.shown = contents;
        self.frame += 1;
        self.history.push_front(changed.clone());
        self.history.truncate(4);
        changed
    }

    pub fn region(&self, target: u64) -> Option<Vec<Rect>> {
        let age = (self.frame - self.drawn.get(&target)?) as usize;
        (age <= self.history.len()).then(|| disjoint(self.history.iter().take(age).flatten().copied().collect()))
    }

    pub fn drawn(&mut self, target: u64) {
        self.drawn.insert(target, self.frame);
    }
}

const DAMAGE_RECTS: usize = 4;

pub fn disjoint(mut rects: Vec<Rect>) -> Vec<Rect> {
    rects.retain(|r| !r.is_empty());
    if rects.len() > 4 * DAMAGE_RECTS {
        return vec![rects.iter().fold(Rect::default(), |d, r| d.union(*r))];
    }
    let area = |r: Rect| i64::from(r.w) * i64::from(r.h);
    loop {
        let pairs = (0..rects.len()).flat_map(|i| (i + 1..rects.len()).map(move |j| (i, j)));
        let pairs: Vec<(usize, usize)> = pairs.collect();
        let overlapping = pairs.iter().copied().find(|&(i, j)| !rects[i].intersect(rects[j]).is_empty());
        let cheapest = || {
            let growth = |&(i, j): &(usize, usize)| area(rects[i].union(rects[j])) - area(rects[i]) - area(rects[j]);
            pairs.iter().copied().min_by_key(growth)
        };
        let Some((i, j)) = overlapping.or_else(|| (rects.len() > DAMAGE_RECTS).then(cheapest).flatten()) else {
            return rects;
        };
        rects[i] = rects[i].union(rects[j]);
        rects.swap_remove(j);
    }
}

pub fn notify_wm(st: &mut State) {
    let outputs: Vec<wm::Output> = st
        .outputs
        .iter()
        .filter(|o| o.in_layout())
        .map(|o| wm::Output { id: o.id, full: o.rect, usable: o.usable, workspaces: o.workspaces.clone() })
        .collect();
    st.wm.outputs_changed(&outputs);
    st.changed.layout = true;
}

fn advertise(st: &mut State) {
    let mut changed: Vec<(OutputId, bool, u32)> = vec![];
    for o in st.outputs.iter_mut().filter(|o| o.in_layout() != o.global.is_some()) {
        let name = o.global.take().unwrap_or_else(|| {
            st.display.next_global += 1;
            *o.global.insert(GLOBAL_BASE + st.display.next_global)
        });
        changed.push((o.id, o.global.is_some(), name));
    }
    let gone: Vec<OutputId> = changed.iter().filter(|c| !c.1).map(|c| c.0).collect();
    st.display.removed_globals.extend(changed.iter().filter(|c| !c.1).map(|c| c.2));
    st.each(|_, _, o: &mut WlOutput| {
        if o.output.is_some_and(|x| gone.contains(&x)) {
            *o = WlOutput::default();
        }
    });
    match gone.is_empty() {
        true => st.changed.clients = true,
        false => scale::resync(st),
    }
    for (_, advertised, name) in changed {
        for client in st.clients.values_mut() {
            client.each(Interface::WlRegistry, |out, registry| match advertised {
                true => wl_registry::global(out, registry, name, wl_output::NAME, VERSION),
                false => wl_registry::global_remove(out, registry, name),
            });
        }
    }
}

pub fn advertised(st: &State) -> Vec<u32> {
    st.outputs.iter().filter_map(|o| o.global).collect()
}

pub fn bind(st: &mut State, c: crate::ClientId, name: u32, id: u32, version: u32) -> Res {
    if !(1..=VERSION).contains(&version) {
        let message = format!("cannot bind {} version {version}", wl_output::NAME);
        return Err(Error::new(DISPLAY.id, wl_display::error::INVALID_OBJECT, message));
    }
    let output = st.outputs.iter().find(|o| o.global == Some(name)).map(|o| o.id);
    if output.is_none() && !st.display.removed_globals.contains(&name) {
        return Err(Error::new(DISPLAY.id, wl_display::error::INVALID_OBJECT, format!("no global {name}")));
    }
    st.client(c).add(id, Interface::WlOutput, version, 0)?;
    if let Some(output) = output {
        st.set((c, id), WlOutput { output: Some(output), sent: None });
        scale::resync(st);
    }
    Ok(())
}

pub fn find(st: &State, id: OutputId) -> Option<&Output> {
    st.outputs.iter().find(|o| o.id == id)
}

pub fn find_mut(st: &mut State, id: OutputId) -> Option<&mut Output> {
    st.outputs.iter_mut().find(|o| o.id == id)
}

pub fn at(st: &State, x: f64, y: f64) -> Option<&Output> {
    st.outputs.iter().filter(|o| o.in_layout()).find(|o| o.rect.contains(x, y))
}

pub fn in_layout(st: &State) -> Vec<OutputId> {
    st.outputs.iter().filter(|o| o.in_layout()).map(|o| o.id).collect()
}

pub fn primary(st: &State) -> Option<&Output> {
    st.outputs.iter().find(|o| o.in_layout())
}

pub fn focused(st: &State) -> Option<OutputId> {
    let pointer = st.seat.pointer.position.and_then(|(x, y)| at(st, x, y));
    pointer.or_else(|| primary(st)).map(|o| o.id)
}

pub fn containing(st: &State, rect: Rect) -> Option<&Output> {
    at(st, rect.x.into(), rect.y.into()).or_else(|| primary(st))
}

fn logical(physical: i32, scale: f64) -> i32 {
    let covers = |l: i32| (f64::from(l) * scale).round() as i32 >= physical;
    let mut l = (f64::from(physical) / scale).ceil() as i32;
    while l > 1 && covers(l - 1) {
        l -= 1;
    }
    l
}

pub fn default_scale(st: &State) -> f64 {
    primary(st).map_or(1.0, |o| o.scale)
}

#[derive(Clone, Copy)]
pub struct Latch {
    render: Duration,
    flip: Duration,
    window: Option<Instant>,
    slowest: Duration,
    missed: bool,
}

const FLIP_MARGIN: Duration = Duration::from_micros(1500);
const FLIP_STEP: Duration = Duration::from_micros(500);

impl Default for Latch {
    fn default() -> Self {
        let render = Duration::from_millis(2);
        Self { render, flip: FLIP_MARGIN, window: None, slowest: Duration::ZERO, missed: false }
    }
}

impl Latch {
    pub fn budget(&self) -> Duration {
        self.render + self.flip
    }

    pub fn margins(&self) -> (Duration, Duration) {
        (self.render, self.flip)
    }

    pub fn rendered(&mut self, cost: Duration) {
        self.slowest = self.slowest.max(cost);
    }

    pub fn flipped(&mut self, missed: bool, period: Duration) {
        self.missed |= missed;
        let now = Instant::now();
        let start = *self.window.get_or_insert(now);
        if now - start < Duration::from_secs(1) {
            return;
        }
        if self.slowest > Duration::ZERO {
            self.render = (self.render + self.slowest) / 2;
        }
        self.flip = match self.missed {
            true => (self.flip + FLIP_STEP).min(period),
            false => self.flip - (self.flip.saturating_sub(FLIP_MARGIN)) / 10,
        };
        (self.window, self.slowest, self.missed) = (Some(now), Duration::ZERO, false);
    }
}
