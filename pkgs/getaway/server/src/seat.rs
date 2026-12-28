use crate::{
    ClientId, Key, State, constraints,
    cursor::Cursor,
    dnd,
    privileged::{idle_notify, layer_shell, session_lock},
    scene, selection,
    surface::Role,
    touch, xdg,
};
use backend::{Gesture, GestureKind, InputEvent, KeymapNames, Leds, Scroll};
use kbvm::{
    Components, GroupIndex, Keycode, ModifierMask,
    lookup::LookupTable,
    state_machine::{self, Direction, StateMachine},
    xkb::{
        diagnostic::{Diagnostic, DiagnosticHandler, DiagnosticKind, WriteToLog},
        keymap::IndicatorMatcher,
        rmlvo,
    },
};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use std::time::{Duration, Instant};
use std::{
    collections::HashSet,
    fs::File,
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::FileExt,
    },
};
use wire::*;
use wire::{
    zwp_pointer_gesture_hold_v1 as hold, zwp_pointer_gesture_pinch_v1 as pinch, zwp_pointer_gesture_swipe_v1 as swipe,
};
use wm::{Dir, Hit, Rect, Trigger};

const RECENT_SERIALS: usize = 16;

#[derive(Default)]
pub struct Seat {
    pub moved_at: Option<std::time::Instant>,
    keymap: Option<(OwnedFd, u32)>,
    default_keymap: Option<KeymapNames>,
    compiled: Vec<(Option<KeymapNames>, OwnedFd, u32)>,
    pub repeat_config: Repeat,
    keymap_text: Option<Vec<u8>>,
    lookup: Option<LookupTable>,
    machine: Option<(StateMachine, state_machine::State, Components)>,
    mods: [u32; 4],
    indicators: Vec<(&'static str, IndicatorMatcher)>,
    leds: Leds,
    pub keyboard_focus: Option<Key>,
    pointer_focus: Option<Key>,
    layer_focus: Option<Key>,
    pointer: Option<(f64, f64)>,
    pub local: (f64, f64),
    buttons: u32,
    grab: Option<Key>,
    down: HashSet<u32>,
    logical: HashSet<u32>,
    discrete: [i32; 2],
    swallowed: HashSet<u32>,
    pressed: std::collections::HashMap<u32, Key>,
    pub enter_serial: u32,
    repeat: Option<(u32, wm::Keysym, Instant)>,
    hit: Hit,
    inactive: bool,
    serials: Vec<(ClientId, u32)>,
    pub constrained: Option<Key>,
    pub gesture: Option<(backend::GestureKind, Key)>,
    swipe: Option<Swipe>,
    bound: HashSet<u32>,
}

struct Swipe {
    fingers: u32,
    moved: (f64, f64),
    done: bool,
}

impl Seat {
    pub fn keyboard_client(&self) -> Option<ClientId> {
        self.keyboard_focus.map(|k| k.0)
    }

    pub fn pointer_client(&self) -> Option<ClientId> {
        self.pointer_focus.map(|k| k.0)
    }

    pub fn pointer(&self) -> Option<(f64, f64)> {
        self.pointer
    }
}

pub fn pointer_target(st: &State) -> Option<Key> {
    st.seat.pointer_focus.filter(|&k| reachable(st, k))
}

pub fn reachable(st: &State, key: Key) -> bool {
    !session_lock::locked(st) || matches!(st.role(key), Some(Role::LockSurface(..)))
}

pub fn input_serial(st: &mut State, c: ClientId) -> u32 {
    let serial = st.next_serial();
    if st.seat.serials.len() >= RECENT_SERIALS {
        st.seat.serials.remove(0);
    }
    st.seat.serials.push((c, serial));
    serial
}

pub fn recent_input(st: &State, c: ClientId, serial: u32) -> bool {
    st.seat.serials.contains(&(c, serial))
}

impl wl_seat::Handler for State {
    fn get_pointer(&mut self, cx: Cx, pointer: Obj) {
        let c = cx.client;
        if let Some(focus) = self.seat.pointer_focus.filter(|f| f.0 == c) {
            let (serial, (sx, sy)) = (self.seat.enter_serial, self.seat.local);
            self.send(c, |out| {
                wl_pointer::enter(out, pointer, serial, focus.1, sx.into(), sy.into());
                wl_pointer::frame(out, pointer);
            });
        }
    }

    fn get_keyboard(&mut self, cx: Cx, keyboard: Obj) {
        let c = cx.client;
        if let Some(client) = self.clients.get_mut(&c) {
            send_keymap(&mut client.out, keyboard, &self.seat.keymap, self.seat.repeat_config);
        }
        if let Some(focus) = self.seat.keyboard_focus.filter(|f| f.0 == c) {
            let (serial, mods, keys) = (self.next_serial(), self.seat.mods, logical_keys(self));
            self.send(c, |out| enter(out, keyboard, serial, focus.1, &keys, mods));
        }
    }

    fn get_touch(&mut self, cx: Cx, _: Obj) -> Res {
        let code = wl_seat::error::MISSING_CAPABILITY;
        cx.error_if(!self.touch.existed(), code, "the seat never had the touch capability")
    }
}

fn send_keymap(out: &mut Out, keyboard: Obj, keymap: &Option<(OwnedFd, u32)>, repeat: Repeat) {
    if let Some((fd, size)) = keymap {
        wl_keyboard::keymap(out, keyboard, wl_keyboard::keymap_format::XKB_V1, fd.as_fd(), *size);
    }
    wl_keyboard::repeat_info(out, keyboard, repeat.rate as i32, repeat.delay as i32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Repeat {
    pub rate: u32,
    pub delay: u32,
}

impl Default for Repeat {
    fn default() -> Self {
        Self { rate: 25, delay: 600 }
    }
}

impl Repeat {
    fn delay(self) -> Duration {
        Duration::from_millis(self.delay.into())
    }

    fn interval(self) -> Option<Duration> {
        (self.rate > 0).then(|| Duration::from_micros(1_000_000 / u64::from(self.rate)))
    }
}

fn logical_keys(st: &State) -> Vec<u8> {
    st.seat.logical.iter().flat_map(|k| k.to_ne_bytes()).collect()
}

fn enter(out: &mut Out, keyboard: Obj, serial: u32, surface: u32, keys: &[u8], mods: [u32; 4]) {
    let [depressed, latched, locked, group] = mods;
    wl_keyboard::enter(out, keyboard, serial, surface, keys);
    wl_keyboard::modifiers(out, keyboard, serial, depressed, latched, locked, group);
}

fn keyboards(st: &mut State, c: ClientId, f: impl FnMut(&mut Out, Obj)) {
    st.each_of(c, Interface::WlKeyboard, f);
}

fn pointers(st: &mut State, c: ClientId, f: impl Fn(&mut Out, Obj)) {
    st.each_of(c, Interface::WlPointer, |out, pointer| {
        f(out, pointer);
        wl_pointer::frame(out, pointer);
    });
}

pub fn input(st: &mut State, event: InputEvent) {
    match event {
        InputEvent::Keymap(fd, size) => keymap(st, fd, size),
        InputEvent::ActiveKeymap(names) => {
            if let Err(e) = select_keymap(st, names.clone()) {
                log::warn!("cannot switch keymap to {names:?}: {e}");
            }
        }
        InputEvent::Key { key, pressed } => {
            idle_notify::activity(st);
            if toggle(&mut st.seat.down, key, pressed) {
                deliver_key(st, key, pressed);
                if st.backend.computes_modifiers() {
                    track_modifiers(st, key, pressed);
                }
            }
        }
        InputEvent::Modifiers(mods) => {
            if std::mem::replace(&mut st.seat.mods, mods) != mods {
                update_leds(st);
                send_modifiers(st, mods);
                st.shell.dirty |= st.policy.wm().modifiers(mods[0]);
            }
        }
        InputEvent::Motion { output, x, y } => {
            if let Some(r) = crate::output::find(st, output).map(|o| o.rect) {
                motion(st, f64::from(r.x) + x, f64::from(r.y) + y);
            }
        }
        InputEvent::AbsoluteMotion { x, y } => {
            let layout = st.outputs.iter().filter(|o| o.enabled).map(|o| o.rect).reduce(|a, b| a.union(b));
            let Some(r) = layout else { return };
            let at = (f64::from(r.x) + x * f64::from(r.w), f64::from(r.y) + y * f64::from(r.h));
            let distance = |p: (f64, f64)| (p.0 - at.0).hypot(p.1 - at.1);
            let outputs = st.outputs.iter().filter(|o| o.enabled).map(|o| constraints::clamp(o.rect, at));
            if let Some((x, y)) = outputs.min_by(|a, b| distance(*a).total_cmp(&distance(*b))) {
                motion(st, x, y);
            }
        }
        InputEvent::Button { button: b, pressed } => button(st, b, pressed),
        InputEvent::Scroll(s) => scroll(st, s),
        InputEvent::PointerLeft => {
            leave_focus(st);
            (st.seat.pointer, st.seat.hit) = (None, Hit::None);
            st.render_dirty = true;
        }
        InputEvent::RelativeMotion { delta, usec } => {
            constraints::relative_motion(st, delta, usec);
            move_pointer(st, delta[0], delta[1]);
        }
        InputEvent::Gesture(g) => gesture(st, g),
        InputEvent::Touchscreen(present) => touch::available(st, present),
        InputEvent::Touch(event) => touch::event(st, event),
        InputEvent::Lid { closed } => {
            if std::mem::replace(&mut st.lid_closed, closed) != closed {
                crate::output::reconfigure(st);
            }
        }
    }
}

fn keymap(st: &mut State, fd: OwnedFd, size: u32) {
    let text = read_keymap(&fd, size);
    if text.is_some() && text == st.seat.keymap_text {
        return;
    }
    if let Some(keymap) = text.as_deref().and_then(parse_keymap) {
        let builder = keymap.to_builder();
        let machine = builder.build_state_machine();
        let state = machine.create_state();
        st.seat.lookup = Some(builder.build_lookup_table());
        st.seat.machine = Some((machine, state, Components::default()));
        st.seat.indicators = keymap
            .indicators()
            .filter_map(|i| {
                ["Num Lock", "Caps Lock", "Scroll Lock"].into_iter().find(|n| *n == i.name()).map(|n| (n, i.matcher()))
            })
            .collect();
        update_leds(st);
    }
    (st.seat.keymap_text, st.seat.keymap) = (text, Some((fd, size)));
    for client in st.clients.values_mut() {
        let repeat = st.seat.repeat_config;
        client.each(Interface::WlKeyboard, |out, keyboard| send_keymap(out, keyboard, &st.seat.keymap, repeat));
    }
    if st.backend.computes_modifiers() && st.seat.mods != [0; 4] {
        input(st, InputEvent::Modifiers([0; 4]));
    }
}

pub fn configure(st: &mut State, names: Option<KeymapNames>, repeat: Repeat) -> std::io::Result<()> {
    if st.seat.repeat_config != repeat {
        st.seat.keymap_text = None;
    }
    (st.seat.default_keymap, st.seat.repeat_config) = (names, repeat);
    st.seat.compiled.clear();
    select_keymap(st, None)
}

fn select_keymap(st: &mut State, names: Option<KeymapNames>) -> std::io::Result<()> {
    let names = names.or_else(|| st.seat.default_keymap.clone());
    let (fd, size) = match st.seat.compiled.iter().find(|(n, ..)| *n == names) {
        Some((_, fd, size)) => (fd.try_clone()?, *size),
        None => {
            let (fd, size) = compile_keymap(names.as_ref())?;
            st.seat.compiled.push((names, fd.try_clone()?, size));
            (fd, size)
        }
    };
    keymap(st, fd, size);
    Ok(())
}

fn compile_keymap(names: Option<&KeymapNames>) -> std::io::Result<(OwnedFd, u32)> {
    let text = match names {
        Some(names) => keymap_from_names(names, WriteToLog).format().to_string(),
        None => include_str!("default.xkb").to_string(),
    };
    let text = [text.as_bytes(), &[0]].concat();
    let fd = memfd_create("getaway-keymap", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
    File::from(fd.try_clone()?).write_all_at(&text, 0)?;
    fcntl_add_seals(&fd, SealFlags::WRITE | SealFlags::SHRINK | SealFlags::GROW)?;
    Ok((fd, text.len() as u32))
}

fn keymap_from_names(names: &KeymapNames, diagnostics: impl DiagnosticHandler) -> kbvm::xkb::Keymap {
    let variants = names.variant.split(',').chain(std::iter::repeat(""));
    let groups: Vec<_> =
        names.layout.split(',').zip(variants).map(|(layout, variant)| rmlvo::Group { layout, variant }).collect();
    let options: Vec<&str> = names.options.iter().map(String::as_str).collect();
    let mut context = kbvm::xkb::Context::builder();
    option_env!("GETAWAY_XKB_ROOT").inspect(|root| context.append_path(root));
    context.build().keymap_from_names(diagnostics, None, None, Some(&groups), Some(&options))
}

struct Missing<'a>(&'a mut bool);

impl DiagnosticHandler for Missing<'_> {
    fn handle(&mut self, diagnostic: Diagnostic) {
        *self.0 |= diagnostic.kind() == DiagnosticKind::FileNotFound;
    }
}

pub fn check_keymap(names: &KeymapNames) -> Result<(), String> {
    let mut missing = names.layout.split(',').any(|layout| layout.trim().is_empty());
    keymap_from_names(names, Missing(&mut missing));
    match missing {
        true => Err(format!("no such layout or variant: {:?} with variant {:?}", names.layout, names.variant)),
        false => Ok(()),
    }
}

fn read_keymap(fd: &OwnedFd, size: u32) -> Option<Vec<u8>> {
    let mut text = vec![0; size as usize];
    File::from(fd.try_clone().ok()?).read_exact_at(&mut text, 0).ok()?;
    Some(text)
}

fn parse_keymap(text: &[u8]) -> Option<kbvm::xkb::Keymap> {
    let text = text.strip_suffix(&[0]).unwrap_or(text);
    kbvm::xkb::Context::default().keymap_from_bytes(WriteToLog, None, text).ok()
}

fn track_modifiers(st: &mut State, key: u32, pressed: bool) {
    let Some((machine, state, components)) = st.seat.machine.as_mut() else { return };
    let mut events = vec![];
    let direction = if pressed { Direction::Down } else { Direction::Up };
    machine.handle_key(state, &mut events, Keycode::from_evdev(key), direction);
    let changed = events.into_iter().fold(false, |changed, e| components.apply_event(e) | changed);
    if changed {
        let c = *components;
        input(st, InputEvent::Modifiers([c.mods_pressed.0, c.mods_latched.0, c.mods_locked.0, c.group.0]));
    }
}

fn keysyms(st: &State, key: u32) -> Vec<wm::Keysym> {
    let Some(table) = &st.seat.lookup else { return vec![] };
    let sym = |group| table.lookup(GroupIndex(group), ModifierMask(0), Keycode::from_evdev(key)).into_iter().next();
    [st.seat.mods[3], 0].into_iter().filter_map(sym).map(|p| p.keysym()).collect()
}

pub fn session(st: &mut State, active: bool) {
    (st.seat.repeat, st.seat.buttons, st.seat.mods, st.seat.inactive) = (None, 0, [0; 4], !active);
    st.shell.dirty |= st.policy.wm().modifiers(0);
    (st.seat.grab, st.seat.discrete) = (None, [0; 2]);
    st.seat.swallowed.clear();
    st.seat.down.clear();
    st.seat.pressed.clear();
    st.seat.bound.clear();
    st.seat.swipe = None;
    if let Some((machine, state, components)) = st.seat.machine.as_mut() {
        (*state, *components) = (machine.create_state(), Components::default());
    }
    update_leds(st);
    match active {
        true => {
            rehover(st);
            (st.render_dirty, st.shell.dirty) = (true, true);
        }
        false => {
            if dnd::active(st) {
                dnd::abort(st);
            }
            set_keyboard_focus(st, None);
            leave_focus(st);
            touch::cancel(st);
        }
    }
}

fn update_leds(st: &mut State) {
    let [pressed, latched, locked, group] = st.seat.mods;
    let mut c = Components::default();
    (c.mods_pressed, c.mods_latched, c.mods_locked) =
        (ModifierMask(pressed), ModifierMask(latched), ModifierMask(locked));
    (c.mods, c.group, c.group_locked) =
        (ModifierMask(pressed | latched | locked), GroupIndex(group), GroupIndex(group));
    let on = |name| st.seat.indicators.iter().any(|(n, m)| *n == name && m.matches(&c));
    let leds = Leds { num: on("Num Lock"), caps: on("Caps Lock"), scroll: on("Scroll Lock") };
    if std::mem::replace(&mut st.seat.leds, leds) != leds {
        st.backend.set_leds(leds);
    }
}

fn send_modifiers(st: &mut State, [depressed, latched, locked, group]: [u32; 4]) {
    let Some(focus) = st.seat.keyboard_focus else { return };
    let serial = st.next_serial();
    keyboards(st, focus.0, |out, k| wl_keyboard::modifiers(out, k, serial, depressed, latched, locked, group));
}

fn deliver_key(st: &mut State, key: u32, pressed: bool) {
    if pressed && dnd::active(st) && keysyms(st, key).contains(&wm::key::Escape) {
        st.seat.swallowed.insert(key);
        return dnd::abort(st);
    }
    let bound = |sym: &wm::Keysym| st.policy.bound(st.seat.mods[0], Trigger::Key(*sym), restrict(st));
    if let Some(sym) = keysyms(st, key).into_iter().filter(|_| pressed).find(bound)
        && let Some(repeat) = binding(st, Trigger::Key(sym))
    {
        st.seat.swallowed.insert(key);
        let repeats = repeat && st.seat.repeat_config.interval().is_some();
        st.seat.repeat = repeats.then(|| (key, sym, Instant::now() + st.seat.repeat_config.delay()));
        return;
    }
    st.seat.repeat.take_if(|r| r.0 == key);
    if !pressed {
        st.seat.swallowed.remove(&key);
    }
    send_key(st, key, pressed);
}

fn toggle(keys: &mut HashSet<u32>, key: u32, pressed: bool) -> bool {
    if pressed { keys.insert(key) } else { keys.remove(&key) }
}

fn restrict(st: &State) -> wm::Restrict {
    match (session_lock::locked(st), st.states::<ShortcutsInhibitor>().any(|i| i.2.active)) {
        (true, _) => wm::Restrict::Locked,
        (false, true) => wm::Restrict::Inhibited,
        (false, false) => wm::Restrict::None,
    }
}

fn binding(st: &mut State, trigger: Trigger) -> Option<bool> {
    let mut requests = vec![];
    let repeat = st.policy.trigger(st.seat.mods[0], trigger, restrict(st), &mut requests)?;
    st.shell.dirty = true;
    st.run(requests);
    Some(repeat)
}

fn send_key(st: &mut State, key: u32, pressed: bool) {
    let Some(focus) = st.seat.keyboard_focus else { return };
    if !toggle(&mut st.seat.logical, key, pressed) {
        return;
    }
    let (serial, time) = (input_serial(st, focus.0), st.time());
    let state = if pressed { wl_keyboard::key_state::PRESSED } else { wl_keyboard::key_state::RELEASED };
    keyboards(st, focus.0, |out, k| wl_keyboard::key(out, k, serial, time, key, state));
}

pub fn repeat_deadline(st: &State) -> Option<Instant> {
    st.seat.repeat.map(|r| r.2)
}

pub fn check_repeat(st: &mut State) {
    let Some((key, sym, due)) = st.seat.repeat.filter(|r| r.2 <= Instant::now()) else { return };
    let Some(interval) = st.seat.repeat_config.interval() else { return st.seat.repeat = None };
    st.seat.repeat = Some((key, sym, due + interval));
    binding(st, Trigger::Key(sym));
}

pub fn update_focus(st: &mut State) {
    if st.seat.inactive {
        return set_keyboard_focus(st, None);
    }
    if session_lock::locked(st) {
        return set_keyboard_focus(st, session_lock::focus(st));
    }
    let layer = |on_demand| layer_shell::keyboard_focus(st, on_demand);
    let exclusive = layer(false);
    let on_demand = st.seat.layer_focus.filter(|k| layer(true) == Some(*k));
    let grabbing = grabbing_popup(st);
    let window = st.shell.target.focus.and_then(|w| st.windows.get(&w).copied());
    set_keyboard_focus(st, exclusive.or(on_demand).or(grabbing).or(window));
}

pub fn grabbing_popup(st: &State) -> Option<Key> {
    let grabs = |k: &Key| matches!(st.role(*k), Some(Role::Popup(p)) if p.grab);
    st.popups.iter().rev().copied().find(grabs)
}

fn set_keyboard_focus(st: &mut State, focus: Option<Key>) {
    if st.seat.keyboard_focus == focus {
        return;
    }
    let client_changed = st.seat.keyboard_client() != focus.map(|k| k.0);
    let serial = match focus {
        Some(new) => input_serial(st, new.0),
        None => st.next_serial(),
    };
    if let Some(old) = st.seat.keyboard_focus.take() {
        keyboards(st, old.0, |out, k| wl_keyboard::leave(out, k, serial, old.1));
    }
    st.seat.keyboard_focus = focus;
    st.seat.logical = st.seat.down.difference(&st.seat.swallowed).copied().collect();
    if client_changed {
        selection::focus_changed(st);
    }
    if let Some(new) = focus {
        let (mods, keys) = (st.seat.mods, logical_keys(st));
        keyboards(st, new.0, |out, k| enter(out, k, serial, new.1, &keys, mods));
    }
    constraints::update(st);
    update_inhibitors(st);
}

pub struct ShortcutsInhibitor {
    surface: Key,
    active: bool,
}

impl zwp_keyboard_shortcuts_inhibit_manager_v1::Handler for State {
    fn inhibit_shortcuts(&mut self, cx: Cx, id: Obj, surface: u32, _: u32) -> Res {
        let surface = (cx.client, surface);
        if self.states::<ShortcutsInhibitor>().any(|i| i.2.surface == surface) {
            let code = zwp_keyboard_shortcuts_inhibit_manager_v1::error::ALREADY_INHIBITED;
            return Err(cx.error(code, "the surface already inhibits shortcuts"));
        }
        self.set((cx.client, id.id), ShortcutsInhibitor { surface, active: false });
        update_inhibitors(self);
        Ok(())
    }
}

pub fn update_inhibitors(st: &mut State) {
    let focus = st.seat.keyboard_focus.filter(|_| !session_lock::locked(st));
    st.each::<ShortcutsInhibitor>(|out, obj, i| {
        let active = Some(i.surface) == focus;
        match (std::mem::replace(&mut i.active, active), active) {
            (false, true) => zwp_keyboard_shortcuts_inhibitor_v1::active(out, obj),
            (true, false) => zwp_keyboard_shortcuts_inhibitor_v1::inactive(out, obj),
            _ => {}
        }
    });
}

pub fn motion(st: &mut State, x: f64, y: f64) {
    idle_notify::activity(st);
    let (x, y) = match constraints::active(st) {
        Some((_, true)) => return,
        Some((surface, false)) => constraints::confine(st, surface, (x, y)),
        None => (x, y),
    };
    hover(st, x, y, true);
}

pub fn rehover(st: &mut State) {
    if let Some((surface, true)) = constraints::active(st)
        && let Some(r) = scene::surface_rect(st, surface).filter(|r| r.w > 0 && r.h > 0)
    {
        let (sx, sy) = st.seat.local;
        st.seat.pointer = Some(constraints::clamp(r, (f64::from(r.x) + sx, f64::from(r.y) + sy)));
    }
    if let Some((x, y)) = st.seat.pointer {
        hover(st, x, y, false);
    }
}

fn hover(st: &mut State, x: f64, y: f64, moved: bool) {
    st.seat.pointer = Some((x, y));
    if st.seat.inactive {
        return;
    }
    if dnd::active(st) {
        return dnd::motion(st, x, y);
    }
    st.render_dirty |= moved;
    if moved {
        st.seat.moved_at.get_or_insert_with(std::time::Instant::now);
    }
    let grab = grabbing_popup(st).map(|k| k.0);
    let held = st.seat.grab.and_then(|k| scene::surface_origin(st, k).map(|(ox, oy)| (k, ox, oy)));
    let hit = match held {
        _ if st.shell.target.pointer_held && !session_lock::locked(st) => None,
        Some((k, ox, oy)) => Some((k, x - f64::from(ox), y - f64::from(oy))),
        None => scene::surface_at(st, x, y).filter(|h| grab.is_none_or(|c| c == h.0.0)),
    };
    let entered = hit.map(|h| h.0) != st.seat.pointer_focus;
    if entered {
        leave_focus(st);
        st.cursor = Cursor::Named("default");
        if let Some((focus, sx, sy)) = hit {
            let serial = st.next_serial();
            st.seat.enter_serial = serial;
            pointers(st, focus.0, |out, p| wl_pointer::enter(out, p, serial, focus.1, sx.into(), sy.into()));
            st.seat.pointer_focus = Some(focus);
        }
        constraints::update(st);
    }
    let at = match hit {
        Some(h) => xdg::window_of(st, scene::root(st, h.0)).map_or(Hit::None, Hit::Window),
        None => match st.shell.shown.windows.iter().rev().find(|p| p.rect.contains(x, y)) {
            Some(p) => Hit::Window(p.window),
            None => crate::output::at(st, x, y).map_or(Hit::None, |o| Hit::Output(o.id)),
        },
    };
    st.seat.hit = at;
    if hit.is_none() {
        let held = st.shell.target.pointer_held && !session_lock::locked(st);
        let cursor = Cursor::Named(st.shell.target.cursor.filter(|_| held).unwrap_or("default"));
        st.render_dirty |= std::mem::replace(&mut st.cursor, cursor) != cursor;
    }
    if moved && !session_lock::locked(st) {
        let mut requests = vec![];
        st.shell.dirty |= st.policy.wm().pointer(at, (x, y), &mut requests);
        st.run(requests);
    }
    let Some((focus, sx, sy)) = hit else { return };
    if !entered && !moved && st.seat.local == (sx, sy) {
        return;
    }
    st.seat.local = (sx, sy);
    if constraints::active(st).is_none() {
        constraints::update(st);
    }
    let (time, warp) = (st.time(), !moved && !entered);
    let locked = constraints::active(st) == Some((focus, true));
    st.each_of(focus.0, Interface::WlPointer, |out, p| {
        match (warp && p.version >= 11, locked) {
            (true, _) => wl_pointer::warp(out, p, sx.into(), sy.into()),
            (false, false) => wl_pointer::motion(out, p, time, sx.into(), sy.into()),
            (false, true) => return,
        }
        wl_pointer::frame(out, p);
    });
}

pub fn warp_to(st: &mut State, x: f64, y: f64) {
    hover(st, x, y, false);
    st.render_dirty = true;
}

pub fn warp_to_center(st: &mut State, r: Rect) {
    if st.seat.inactive || dnd::active(st) {
        return rehover(st);
    }
    let (x, y) = (f64::from(r.x + r.w / 2), f64::from(r.y + r.h / 2));
    constraints::yield_to_warp(st, x, y);
    warp_to(st, x, y);
}

pub fn move_pointer(st: &mut State, dx: f64, dy: f64) {
    let start = st.seat.pointer.or_else(|| {
        let r = crate::output::primary(st)?.rect;
        Some((f64::from(r.x + r.w / 2), f64::from(r.y + r.h / 2)))
    });
    let Some((x, y)) = start else { return };
    let (nx, ny) = (x + dx, y + dy);
    let target = match (crate::output::at(st, nx, ny), crate::output::at(st, x, y)) {
        (Some(_), _) => (nx, ny),
        (None, Some(o)) => constraints::clamp(o.rect, (nx, ny)),
        (None, None) => return,
    };
    motion(st, target.0, target.1);
}

impl wp_pointer_warp_v1::Handler for State {
    fn warp_pointer(&mut self, cx: Cx, surface: u32, _: u32, x: Fixed, y: Fixed, serial: u32) {
        let key = (cx.client, surface);
        if self.seat.pointer_focus == Some(key)
            && serial == self.seat.enter_serial
            && let Some(rect) = scene::surface_rect(self, key)
        {
            let (x, y) = (f64::from(rect.x) + f64::from(x), f64::from(rect.y) + f64::from(y));
            let allowed = match constraints::active(self) {
                Some((_, true)) => false,
                Some((k, false)) => constraints::confine(self, k, (x, y)) == (x, y),
                None => true,
            };
            if allowed && rect.contains(x, y) {
                warp_to(self, x, y);
            }
        }
    }
}

pub fn grabbed(st: &State, key: Key, serial: u32) -> bool {
    st.seat.buttons > 0 && st.seat.grab.or(st.seat.pointer_focus) == Some(key) && recent_input(st, key.0, serial)
}

pub fn leave_focus(st: &mut State) {
    st.seat.grab = None;
    if let Some(old) = st.seat.pointer_focus.take() {
        let serial = st.next_serial();
        pointers(st, old.0, |out, p| wl_pointer::leave(out, p, serial, old.1));
        constraints::update(st);
    }
}

pub fn button(st: &mut State, button: u32, pressed: bool) {
    idle_notify::activity(st);
    st.seat.buttons = if pressed { st.seat.buttons + 1 } else { st.seat.buttons.saturating_sub(1) };
    let mut bound = !pressed && st.seat.bound.remove(&button);
    if dnd::active(st) {
        if st.seat.buttons == 0 {
            dnd::release(st);
        }
        return;
    }
    if pressed && binding(st, Trigger::Button(button)).is_some() {
        bound = st.seat.bound.insert(button);
    }
    if !bound {
        unbound_button(st, button, pressed);
    }
    if st.seat.buttons == 0 && st.seat.grab.take().is_some() {
        rehover(st);
    }
}

fn unbound_button(st: &mut State, button: u32, pressed: bool) {
    if !session_lock::locked(st) {
        if pressed {
            click(st, st.seat.pointer_focus);
        }
        let mut requests = vec![];
        let at = st.seat.pointer.unwrap_or_default();
        let consumed = st.policy.wm().button(st.seat.hit, at, button, pressed, &mut requests);
        st.shell.dirty = true;
        st.run(requests);
        if consumed && pressed {
            st.seat.swallowed.insert(button);
        }
    }
    deliver_button(st, button, pressed);
}

fn deliver_button(st: &mut State, button: u32, pressed: bool) {
    if !pressed && st.seat.swallowed.remove(&button) || st.seat.swallowed.contains(&button) {
        return;
    }
    let target = if pressed { pointer_target(st) } else { st.seat.pressed.remove(&button) };
    let Some(focus) = target else { return };
    if pressed {
        st.seat.pressed.insert(button, focus);
    }
    let (serial, time) = (input_serial(st, focus.0), st.time());
    let state = if pressed { wl_pointer::button_state::PRESSED } else { wl_pointer::button_state::RELEASED };
    pointers(st, focus.0, |out, p| wl_pointer::button(out, p, serial, time, button, state));
    if pressed {
        st.seat.grab.get_or_insert(focus);
    }
}

pub fn scroll(st: &mut State, scroll: Scroll) {
    idle_notify::activity(st);
    let Some(focus) = pointer_target(st).filter(|_| !dnd::active(st)) else { return };
    let time = st.time();
    let discrete = [0, 1].map(|i| {
        let (acc, v120) = (&mut st.seat.discrete[i], scroll.axes[i].map_or(0, |a| a.value120));
        if v120 == 0 || acc.signum() == -v120.signum() {
            *acc = 0;
        }
        *acc += v120;
        let clicks = *acc / 120;
        *acc -= clicks * 120;
        clicks
    });
    pointers(st, focus.0, |out, p| {
        let tilt_unknown = scroll.source == Scroll::WHEEL_TILT && p.version < 6;
        wl_pointer::axis_source(out, p, if tilt_unknown { Scroll::WHEEL } else { scroll.source });
        for (axis, a) in (0..).zip(scroll.axes).filter_map(|(i, a)| Some((i, a?))) {
            if a.value == 0.0 && a.value120 == 0 {
                wl_pointer::axis_stop(out, p, time, axis);
                continue;
            }
            wl_pointer::axis_relative_direction(out, p, axis, u32::from(a.inverted));
            match (p.version, discrete[axis as usize]) {
                (8.., _) if a.value120 != 0 => wl_pointer::axis_value120(out, p, axis, a.value120),
                (5..8, clicks) if clicks != 0 => wl_pointer::axis_discrete(out, p, axis, clicks),
                _ => {}
            }
            wl_pointer::axis(out, p, time, axis, a.value.into());
        }
    });
}

pub fn click(st: &mut State, target: Option<Key>) {
    let role = target.and_then(|k| st.role(k));
    let (popup, layer) = (matches!(role, Some(Role::Popup(_))), matches!(role, Some(Role::Layer(_))));
    let window = target.and_then(|k| xdg::window_of(st, k));
    if !popup && st.popups.iter().any(|k| Some(k.0) != target.map(|t| t.0)) {
        xdg::dismiss_popups(st);
    }
    if layer || window.is_some() {
        st.seat.layer_focus = target.filter(|_| layer);
    }
}

pub fn surface_gone(st: &mut State, key: Key) {
    if matches!(st.cursor, Cursor::Surface { key: k, .. } if k == key) {
        st.cursor = Cursor::Named("default");
    }
    st.seat.layer_focus.take_if(|k| *k == key);
    st.touch.surface_gone(key);
    if st.seat.keyboard_focus == Some(key) {
        set_keyboard_focus(st, None);
    }
    if st.seat.pointer_focus == Some(key) {
        if matches!(st.cursor, Cursor::Surface { key: k, .. } if k.0 == key.0) {
            st.cursor = Cursor::Named("default");
        }
        (st.seat.pointer_focus, st.seat.grab) = (None, None);
        rehover(st);
    }
}

const SWIPE_DISTANCE: f64 = 100.0;

fn bound_swipe(st: &mut State, gesture: Gesture) -> bool {
    if let Gesture::Begin(kind, fingers) = gesture {
        let bound = |dir| st.policy.bound(st.seat.mods[0], Trigger::Swipe(fingers, dir), restrict(st));
        let bound = kind == GestureKind::Swipe && Dir::ALL.into_iter().any(bound);
        st.seat.swipe = bound.then_some(Swipe { fingers, moved: (0.0, 0.0), done: false });
        return bound;
    }
    let Some(swipe) = &mut st.seat.swipe else { return false };
    match gesture {
        Gesture::Update { dx, dy, .. } if !swipe.done => {
            swipe.moved = (swipe.moved.0 + dx, swipe.moved.1 + dy);
            let (x, y) = swipe.moved;
            let dir = match x.abs() > y.abs() {
                true if x < 0.0 => Dir::Left,
                true => Dir::Right,
                false if y < 0.0 => Dir::Up,
                false => Dir::Down,
            };
            swipe.done = x.abs().max(y.abs()) >= SWIPE_DISTANCE;
            if swipe.done {
                let trigger = Trigger::Swipe(swipe.fingers, dir);
                binding(st, trigger);
            }
        }
        Gesture::End(_) => st.seat.swipe = None,
        _ => {}
    }
    true
}

fn gesture(st: &mut State, gesture: Gesture) {
    idle_notify::activity(st);
    if bound_swipe(st, gesture) {
        return;
    }
    if let Gesture::Begin(kind, _) = gesture {
        st.seat.gesture = pointer_target(st).map(|surface| (kind, surface));
    }
    let locked = session_lock::locked(st);
    let Some((kind, surface)) = st.seat.gesture.filter(|g| !locked || pointer_target(st) == Some(g.1)) else { return };
    if let Gesture::End(_) = gesture {
        st.seat.gesture = None;
    }
    let (serial, time) = (st.next_serial(), st.time());
    let interface = match kind {
        GestureKind::Swipe => Interface::ZwpPointerGestureSwipeV1,
        GestureKind::Pinch => Interface::ZwpPointerGesturePinchV1,
        GestureKind::Hold => Interface::ZwpPointerGestureHoldV1,
    };
    st.each_of(surface.0, interface, |out, obj| match (kind, gesture) {
        (GestureKind::Swipe, Gesture::Begin(_, n)) => swipe::begin(out, obj, serial, time, surface.1, n),
        (GestureKind::Swipe, Gesture::Update { dx, dy, .. }) => swipe::update(out, obj, time, dx.into(), dy.into()),
        (GestureKind::Swipe, Gesture::End(c)) => swipe::end(out, obj, serial, time, c.into()),
        (GestureKind::Pinch, Gesture::Begin(_, n)) => pinch::begin(out, obj, serial, time, surface.1, n),
        (GestureKind::Pinch, Gesture::Update { dx, dy, scale, rotation }) => {
            pinch::update(out, obj, time, dx.into(), dy.into(), scale.into(), rotation.into())
        }
        (GestureKind::Pinch, Gesture::End(c)) => pinch::end(out, obj, serial, time, c.into()),
        (GestureKind::Hold, Gesture::Begin(_, n)) => hold::begin(out, obj, serial, time, surface.1, n),
        (GestureKind::Hold, Gesture::End(c)) => hold::end(out, obj, serial, time, c.into()),
        (GestureKind::Hold, Gesture::Update { .. }) => {}
    });
}
