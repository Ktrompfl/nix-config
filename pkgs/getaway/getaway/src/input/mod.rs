pub mod constraints;
pub mod cursor;
pub mod keyboard;
pub mod keymap;
pub mod pointer;
pub mod touch;

use crate::{
    ClientId, Key, State, actions,
    cli::Bind,
    config::{Config, Restrict},
    dnd, output, session_lock,
    surface::Role,
    xdg,
};
use cursor::{Cursor, Theme};
use keyboard::Keyboard;
use kms::InputEvent;
use pointer::Pointer;
use std::{collections::HashSet, io, mem, time::Instant};
use touch::Touches;
use wire::*;
use wm::Trigger;

const RECENT_SERIALS: usize = 16;

pub struct Seat {
    pub keyboard: Keyboard,
    pub pointer: Pointer,
    pub cursor: Cursor,
    pub theme: Theme,
    pub touch: Touches,
    pub last_input: Instant,
    inactive: bool,
    serials: Vec<(ClientId, u32)>,
}

impl Seat {
    pub fn new(config: &Config) -> io::Result<Self> {
        Ok(Self {
            keyboard: Keyboard::new(config.keymap.clone(), config.repeat)?,
            pointer: Pointer::default(),
            cursor: Cursor::Named("default"),
            theme: Theme::new(config.cursor.clone()),
            touch: Touches::default(),
            last_input: Instant::now(),
            inactive: false,
            serials: vec![],
        })
    }
}

pub fn event(st: &mut State, event: InputEvent) {
    match event {
        InputEvent::ActiveKeymap(names) => keyboard::select(st, names),
        InputEvent::Key { key, pressed } => keyboard::key(st, key, pressed),
        InputEvent::Motion { output, x, y } => {
            if let Some(r) = output::find(st, output).map(|o| o.rect) {
                pointer::motion(st, f64::from(r.x) + x, f64::from(r.y) + y);
            }
        }
        InputEvent::AbsoluteMotion { x, y } => pointer::absolute_motion(st, x, y),
        InputEvent::RelativeMotion { delta, usec } => {
            constraints::relative_motion(st, delta, usec);
            pointer::relative_motion(st, delta[0], delta[1]);
        }
        InputEvent::Button { button, pressed } => pointer::button(st, button, pressed),
        InputEvent::Scroll(scroll) => pointer::scroll(st, scroll),
        InputEvent::Gesture(gesture) => pointer::gesture(st, gesture),
        InputEvent::Touchscreen(present) => touch::available(st, present),
        InputEvent::Touch(event) => touch::event(st, event),
        InputEvent::Lid { closed } => {
            if mem::replace(&mut st.display.lid_closed, closed) != closed {
                output::reconfigure(st);
            }
        }
    }
}

pub fn session(st: &mut State, active: bool) {
    st.seat.inactive = !active;
    st.seat.keyboard.reset();
    st.seat.pointer.reset();
    st.changed.layout |= st.wm.modifiers(0);
    keyboard::update_leds(st);
    if active {
        pointer::rehover(st);
        (st.changed.scene, st.changed.layout) = (true, true);
        return;
    }
    if dnd::active(st) {
        dnd::abort(st);
    }
    keyboard::set_focus(st, None);
    pointer::leave(st);
    touch::cancel(st);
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

fn toggle(keys: &mut HashSet<u32>, key: u32, pressed: bool) -> bool {
    if pressed { keys.insert(key) } else { keys.remove(&key) }
}

fn bound(st: &State, trigger: Trigger) -> Option<&Bind> {
    let restrict = match (session_lock::locked(st), st.states::<ShortcutsInhibitor>().any(|i| i.2.active)) {
        (true, _) => Restrict::Locked,
        (false, true) => Restrict::Inhibited,
        (false, false) => Restrict::None,
    };
    st.config.bind(st.seat.keyboard.modifiers()[0], trigger, st.wm.picking(), restrict)
}

fn binding(st: &mut State, trigger: Trigger) -> Option<bool> {
    let Bind { action, repeat, .. } = bound(st, trigger)?.clone();
    if let Err(e) = actions::perform(st, &action) {
        log::error!("{e}");
    }
    Some(repeat)
}

pub fn click(st: &mut State, target: Option<Key>) {
    let role = target.and_then(|k| st.role(k));
    let (popup, layer) = (matches!(role, Some(Role::Popup(_))), matches!(role, Some(Role::Layer(_))));
    let window = target.and_then(|k| xdg::window_of(st, k));
    if !popup && st.shell.popups.iter().any(|k| Some(k.0) != target.map(|t| t.0)) {
        xdg::dismiss_popups(st);
    }
    if layer || window.is_some() {
        st.seat.keyboard.layer_focus = target.filter(|_| layer);
    }
}

pub fn surface_gone(st: &mut State, key: Key) {
    if matches!(st.seat.cursor, Cursor::Surface { key: k, .. } if k == key) {
        st.seat.cursor = Cursor::Named("default");
    }
    st.seat.keyboard.layer_focus.take_if(|k| *k == key);
    st.seat.touch.surface_gone(key);
    if st.seat.keyboard.focus == Some(key) {
        keyboard::set_focus(st, None);
    }
    pointer::surface_gone(st, key);
}

impl wl_seat::Handler for State {
    fn get_pointer(&mut self, cx: Cx, pointer: Obj) {
        let Pointer { focus, enter_serial, local: (x, y), .. } = self.seat.pointer;
        if let Some(focus) = focus.filter(|f| f.0 == cx.client) {
            self.send(cx.client, |out| {
                wl_pointer::enter(out, pointer, enter_serial, focus.1, x.into(), y.into());
                wl_pointer::frame(out, pointer);
            });
        }
    }

    fn get_keyboard(&mut self, cx: Cx, id: Obj) {
        let serial = self.next_serial();
        let Some(client) = self.clients.get_mut(&cx.client) else { return };
        let keyboard = &self.seat.keyboard;
        keyboard.describe(&mut client.out, id);
        if let Some(focus) = keyboard.focus.filter(|f| f.0 == cx.client) {
            keyboard.enter(&mut client.out, id, serial, focus.1);
        }
    }

    fn get_touch(&mut self, cx: Cx, _: Obj) -> Res {
        let code = wl_seat::error::MISSING_CAPABILITY;
        cx.error_if(!self.seat.touch.existed(), code, "the seat never had the touch capability")
    }
}

pub struct ShortcutsInhibitor {
    surface: Key,
    active: bool,
}

impl zwp_keyboard_shortcuts_inhibit_manager_v1::Handler for State {
    fn inhibit_shortcuts(&mut self, cx: Cx, id: Obj, surface: u32, _: u32) -> Res {
        let surface = (cx.client, surface);
        let taken = self.states::<ShortcutsInhibitor>().any(|i| i.2.surface == surface);
        let code = zwp_keyboard_shortcuts_inhibit_manager_v1::error::ALREADY_INHIBITED;
        cx.error_if(taken, code, "the surface already inhibits shortcuts")?;
        self.set((cx.client, id.id), ShortcutsInhibitor { surface, active: false });
        update_inhibitors(self);
        Ok(())
    }
}

pub fn update_inhibitors(st: &mut State) {
    let focus = st.seat.keyboard.focus.filter(|_| !session_lock::locked(st));
    st.each::<ShortcutsInhibitor>(|out, obj, i| {
        let active = Some(i.surface) == focus;
        match (mem::replace(&mut i.active, active), active) {
            (false, true) => zwp_keyboard_shortcuts_inhibitor_v1::active(out, obj),
            (true, false) => zwp_keyboard_shortcuts_inhibitor_v1::inactive(out, obj),
            _ => {}
        }
    });
}
