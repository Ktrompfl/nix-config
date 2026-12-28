use super::{
    binding, bound, constraints, input_serial,
    keymap::{Keymap, Tracker},
    toggle, update_inhibitors,
};
use crate::{ClientId, Key, State, dnd, idle_notify, layer_shell, selection, session_lock, surface::Role};
use kms::{KeymapNames, Leds};
use std::{
    collections::HashSet,
    io, mem,
    os::fd::AsFd,
    rc::Rc,
    time::{Duration, Instant},
};
use wire::*;
use wm::{Keysym, Trigger};

pub struct Keyboard {
    pub focus: Option<Key>,
    pub layer_focus: Option<Key>,
    tracker: Tracker,
    default: KeymapNames,
    compiled: Vec<Rc<Keymap>>,
    pace: Repeat,
    leds: Leds,
    down: HashSet<u32>,
    logical: HashSet<u32>,
    swallowed: HashSet<u32>,
    repeat: Option<(u32, Keysym, Instant)>,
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
    fn interval(self) -> Option<Duration> {
        (self.rate > 0).then(|| Duration::from_micros(1_000_000 / u64::from(self.rate)))
    }
}

impl Keyboard {
    pub fn new(names: KeymapNames, pace: Repeat) -> io::Result<Self> {
        let keymap = Rc::new(Keymap::new(&names)?);
        Ok(Self {
            focus: None,
            layer_focus: None,
            tracker: Tracker::new(keymap.clone()),
            default: names,
            compiled: vec![keymap],
            pace,
            leds: Leds::default(),
            down: HashSet::new(),
            logical: HashSet::new(),
            swallowed: HashSet::new(),
            repeat: None,
        })
    }

    pub fn client(&self) -> Option<ClientId> {
        self.focus.map(|k| k.0)
    }

    pub fn modifiers(&self) -> [u32; 4] {
        self.tracker.modifiers()
    }

    pub fn reset(&mut self) {
        self.tracker = Tracker::new(self.tracker.keymap.clone());
        self.repeat = None;
        self.swallowed.clear();
        self.down.clear();
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.repeat.map(|r| r.2)
    }

    pub fn describe(&self, out: &mut Out, keyboard: Obj) {
        let Keymap { fd, size, .. } = &*self.tracker.keymap;
        wl_keyboard::keymap(out, keyboard, wl_keyboard::keymap_format::XKB_V1, fd.as_fd(), *size);
        wl_keyboard::repeat_info(out, keyboard, self.pace.rate as i32, self.pace.delay as i32);
    }

    pub fn enter(&self, out: &mut Out, keyboard: Obj, serial: u32, surface: u32) {
        let keys: Vec<u8> = self.logical.iter().flat_map(|k| k.to_ne_bytes()).collect();
        let [depressed, latched, locked, group] = self.modifiers();
        wl_keyboard::enter(out, keyboard, serial, surface, &keys);
        wl_keyboard::modifiers(out, keyboard, serial, depressed, latched, locked, group);
    }

    fn compiled(&mut self, names: &KeymapNames) -> io::Result<Rc<Keymap>> {
        if let Some(keymap) = self.compiled.iter().find(|k| k.names == *names) {
            return Ok(keymap.clone());
        }
        let keymap = Rc::new(Keymap::new(names)?);
        self.compiled.push(keymap.clone());
        Ok(keymap)
    }
}

pub fn configure(st: &mut State, names: KeymapNames, pace: Repeat) -> io::Result<()> {
    let keyboard = &mut st.seat.keyboard;
    let keymap = keyboard.compiled(&names)?;
    keyboard.default = names;
    let changed = mem::replace(&mut keyboard.pace, pace) != pace;
    use_keymap(st, keymap, changed);
    Ok(())
}

pub fn select(st: &mut State, names: Option<KeymapNames>) {
    let keyboard = &mut st.seat.keyboard;
    let names = names.unwrap_or_else(|| keyboard.default.clone());
    match keyboard.compiled(&names) {
        Ok(keymap) => use_keymap(st, keymap, false),
        Err(e) => log::warn!("cannot switch keymap to {names:?}: {e}"),
    }
}

fn use_keymap(st: &mut State, keymap: Rc<Keymap>, repeat_changed: bool) {
    let keyboard = &mut st.seat.keyboard;
    let same = Rc::ptr_eq(&keyboard.tracker.keymap, &keymap);
    if same && !repeat_changed {
        return;
    }
    let held = keyboard.modifiers() != [0; 4];
    if !same {
        keyboard.tracker = Tracker::new(keymap);
    }
    for client in st.clients.values_mut() {
        client.each(Interface::WlKeyboard, |out, k| st.seat.keyboard.describe(out, k));
    }
    if held && !same {
        modifiers_changed(st);
    }
}

pub fn modifiers_changed(st: &mut State) {
    let modifiers @ [depressed, latched, locked, group] = st.seat.keyboard.modifiers();
    update_leds(st);
    if let Some(focus) = st.seat.keyboard.focus {
        let serial = st.next_serial();
        st.each_of(focus.0, Interface::WlKeyboard, |out, k| {
            wl_keyboard::modifiers(out, k, serial, depressed, latched, locked, group)
        });
    }
    st.changed.layout |= st.wm.modifiers(modifiers[0]);
}

pub fn update_leds(st: &mut State) {
    let leds = st.seat.keyboard.tracker.leds();
    if mem::replace(&mut st.seat.keyboard.leds, leds) != leds {
        st.backend.set_leds(leds);
    }
}

pub fn key(st: &mut State, key: u32, pressed: bool) {
    idle_notify::activity(st);
    if toggle(&mut st.seat.keyboard.down, key, pressed) {
        deliver(st, key, pressed);
        if st.seat.keyboard.tracker.key(key, pressed) {
            modifiers_changed(st);
        }
    }
}

fn deliver(st: &mut State, key: u32, pressed: bool) {
    let syms = st.seat.keyboard.tracker.keysyms(key);
    if pressed && dnd::active(st) && syms.contains(&wm::key::Escape) {
        st.seat.keyboard.swallowed.insert(key);
        return dnd::abort(st);
    }
    let sym = syms.into_iter().filter(|_| pressed).find(|&sym| bound(st, Trigger::Key(sym)).is_some());
    if let Some(sym) = sym
        && let Some(repeats) = binding(st, Trigger::Key(sym))
    {
        let keyboard = &mut st.seat.keyboard;
        keyboard.swallowed.insert(key);
        let delay = Duration::from_millis(keyboard.pace.delay.into());
        keyboard.repeat = (repeats && keyboard.pace.interval().is_some()).then(|| (key, sym, Instant::now() + delay));
        return;
    }
    let keyboard = &mut st.seat.keyboard;
    keyboard.repeat.take_if(|r| r.0 == key);
    if !pressed {
        keyboard.swallowed.remove(&key);
    }
    let Some(focus) = keyboard.focus else { return };
    if !toggle(&mut keyboard.logical, key, pressed) {
        return;
    }
    let (serial, time) = (input_serial(st, focus.0), st.time());
    let state = if pressed { wl_keyboard::key_state::PRESSED } else { wl_keyboard::key_state::RELEASED };
    st.each_of(focus.0, Interface::WlKeyboard, |out, k| wl_keyboard::key(out, k, serial, time, key, state));
}

pub fn check_repeat(st: &mut State) {
    let keyboard = &mut st.seat.keyboard;
    let Some((key, sym, due)) = keyboard.repeat.filter(|r| r.2 <= Instant::now()) else { return };
    keyboard.repeat = keyboard.pace.interval().map(|interval| (key, sym, due + interval));
    if keyboard.repeat.is_some() {
        binding(st, Trigger::Key(sym));
    }
}

pub fn update_focus(st: &mut State) {
    if st.seat.inactive {
        return set_focus(st, None);
    }
    if session_lock::locked(st) {
        return set_focus(st, session_lock::focus(st));
    }
    let layer = |on_demand| layer_shell::keyboard_focus(st, on_demand);
    let exclusive = layer(false);
    let on_demand = st.seat.keyboard.layer_focus.filter(|k| layer(true) == Some(*k));
    let window = st.shell.target.focus.and_then(|w| st.shell.toplevels.get(&w).copied());
    set_focus(st, exclusive.or(on_demand).or(grabbing_popup(st)).or(window));
}

pub fn grabbing_popup(st: &State) -> Option<Key> {
    let grabs = |k: &Key| matches!(st.role(*k), Some(Role::Popup(p)) if p.grab);
    st.shell.popups.iter().rev().copied().find(grabs)
}

pub fn set_focus(st: &mut State, focus: Option<Key>) {
    if st.seat.keyboard.focus == focus {
        return;
    }
    let client_changed = st.seat.keyboard.client() != focus.map(|k| k.0);
    let serial = match focus {
        Some(new) => input_serial(st, new.0),
        None => st.next_serial(),
    };
    if let Some(old) = st.seat.keyboard.focus.take() {
        st.each_of(old.0, Interface::WlKeyboard, |out, k| wl_keyboard::leave(out, k, serial, old.1));
    }
    let keyboard = &mut st.seat.keyboard;
    keyboard.focus = focus;
    keyboard.logical = keyboard.down.difference(&keyboard.swallowed).copied().collect();
    if client_changed {
        selection::focus_changed(st);
    }
    if let Some(client) = focus.and_then(|new| st.clients.get_mut(&new.0)) {
        let surface = focus.map_or(0, |new| new.1);
        client.each(Interface::WlKeyboard, |out, k| st.seat.keyboard.enter(out, k, serial, surface));
    }
    constraints::update(st);
    update_inhibitors(st);
}
