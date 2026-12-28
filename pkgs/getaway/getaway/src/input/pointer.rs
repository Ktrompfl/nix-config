use super::{
    binding, bound, click, constraints, cursor::Cursor, input_serial, keyboard::grabbing_popup, reachable, recent_input,
};
use crate::{ClientId, Key, State, control, dnd, idle_notify, output, scene, session_lock, xdg};
use kms::{Gesture, GestureKind, Scroll};
use std::{collections::HashMap, time::Instant};
use wire::{
    zwp_pointer_gesture_hold_v1 as hold, zwp_pointer_gesture_pinch_v1 as pinch, zwp_pointer_gesture_swipe_v1 as swipe,
    *,
};
use wm::{Dir, Hit, Rect, Response, Trigger};

const SWIPE_DISTANCE: f64 = 100.0;

#[derive(Default)]
pub struct Pointer {
    pub position: Option<(f64, f64)>,
    pub focus: Option<Key>,
    pub local: (f64, f64),
    pub enter_serial: u32,
    pub constrained: Option<Key>,
    pub moved_at: Option<Instant>,
    hit: Hit,
    grab: Option<Key>,
    held: HashMap<u32, Press>,
    discrete: [i32; 2],
    gesture: Option<(GestureKind, Key)>,
    swipe: Option<Swipe>,
}

enum Press {
    Bound,
    Taken,
    Sent(Key),
}

struct Swipe {
    fingers: u32,
    moved: (f64, f64),
    done: bool,
}

impl Pointer {
    pub fn client(&self) -> Option<ClientId> {
        self.focus.map(|k| k.0)
    }

    pub fn reset(&mut self) {
        self.held.clear();
        (self.grab, self.discrete, self.swipe) = (None, [0; 2], None);
    }
}

pub fn target(st: &State) -> Option<Key> {
    st.seat.pointer.focus.filter(|&k| reachable(st, k))
}

fn pointers(st: &mut State, c: ClientId, f: impl Fn(&mut Out, Obj)) {
    st.each_of(c, Interface::WlPointer, |out, pointer| {
        f(out, pointer);
        wl_pointer::frame(out, pointer);
    });
}

pub fn absolute_motion(st: &mut State, x: f64, y: f64) {
    let layout = st.outputs.iter().filter(|o| o.enabled).map(|o| o.rect).reduce(|a, b| a.union(b));
    let Some(r) = layout else { return };
    let at = (f64::from(r.x) + x * f64::from(r.w), f64::from(r.y) + y * f64::from(r.h));
    let distance = |p: (f64, f64)| (p.0 - at.0).hypot(p.1 - at.1);
    let outputs = st.outputs.iter().filter(|o| o.enabled).map(|o| constraints::clamp(o.rect, at));
    if let Some((x, y)) = outputs.min_by(|a, b| distance(*a).total_cmp(&distance(*b))) {
        motion(st, x, y);
    }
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
        let (sx, sy) = st.seat.pointer.local;
        st.seat.pointer.position = Some(constraints::clamp(r, (f64::from(r.x) + sx, f64::from(r.y) + sy)));
    }
    if let Some((x, y)) = st.seat.pointer.position {
        hover(st, x, y, false);
    }
}

fn hover(st: &mut State, x: f64, y: f64, moved: bool) {
    st.seat.pointer.position = Some((x, y));
    if st.seat.inactive {
        return;
    }
    if dnd::active(st) {
        return dnd::motion(st, x, y);
    }
    st.changed.cursor |= moved;
    if moved {
        st.seat.pointer.moved_at.get_or_insert_with(Instant::now);
    }
    let grab = grabbing_popup(st).map(|k| k.0);
    let held = st.seat.pointer.grab.and_then(|k| scene::surface_origin(st, k).map(|(ox, oy)| (k, ox, oy)));
    let hit = match held {
        _ if st.shell.target.pointer_held && !session_lock::locked(st) => None,
        Some((k, ox, oy)) => Some((k, x - f64::from(ox), y - f64::from(oy))),
        None => scene::surface_at(st, x, y).filter(|h| grab.is_none_or(|c| c == h.0.0)),
    };
    let entered = hit.map(|h| h.0) != st.seat.pointer.focus;
    if entered {
        leave(st);
        st.seat.cursor = Cursor::Named("default");
        if let Some((focus, sx, sy)) = hit {
            let serial = st.next_serial();
            st.seat.pointer.enter_serial = serial;
            pointers(st, focus.0, |out, p| wl_pointer::enter(out, p, serial, focus.1, sx.into(), sy.into()));
            st.seat.pointer.focus = Some(focus);
        }
        constraints::update(st);
    }
    let at = match hit {
        Some(h) => xdg::window_of(st, scene::root(st, h.0)).map_or(Hit::None, Hit::Window),
        None => match st.shell.shown.windows.iter().rev().find(|p| p.rect.contains(x, y)) {
            Some(p) => Hit::Window(p.window),
            None => output::at(st, x, y).map_or(Hit::None, |o| Hit::Output(o.id)),
        },
    };
    st.seat.pointer.hit = at;
    if hit.is_none() {
        let held = st.shell.target.pointer_held && !session_lock::locked(st);
        let cursor = Cursor::Named(st.shell.target.cursor.filter(|_| held).unwrap_or("default"));
        st.changed.cursor |= std::mem::replace(&mut st.seat.cursor, cursor) != cursor;
    }
    if moved && !session_lock::locked(st) {
        st.changed.layout |= st.wm.pointer(at, (x, y));
    }
    let Some((focus, sx, sy)) = hit else { return };
    if !entered && !moved && st.seat.pointer.local == (sx, sy) {
        return;
    }
    st.seat.pointer.local = (sx, sy);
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
    st.changed.cursor = true;
}

pub fn warp_to_center(st: &mut State, r: Rect) {
    if st.seat.inactive || dnd::active(st) {
        return rehover(st);
    }
    let (x, y) = (f64::from(r.x + r.w / 2), f64::from(r.y + r.h / 2));
    constraints::yield_to_warp(st, x, y);
    warp_to(st, x, y);
}

pub fn relative_motion(st: &mut State, dx: f64, dy: f64) {
    let start = st.seat.pointer.position.or_else(|| {
        let r = output::primary(st)?.rect;
        Some((f64::from(r.x + r.w / 2), f64::from(r.y + r.h / 2)))
    });
    let Some((x, y)) = start else { return };
    let (nx, ny) = (x + dx, y + dy);
    let target = match (output::at(st, nx, ny), output::at(st, x, y)) {
        (Some(_), _) => (nx, ny),
        (None, Some(o)) => constraints::clamp(o.rect, (nx, ny)),
        (None, None) => return,
    };
    motion(st, target.0, target.1);
}

impl wp_pointer_warp_v1::Handler for State {
    fn warp_pointer(&mut self, cx: Cx, surface: u32, _: u32, x: Fixed, y: Fixed, serial: u32) {
        let key = (cx.client, surface);
        if self.seat.pointer.focus == Some(key)
            && serial == self.seat.pointer.enter_serial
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
    !st.seat.pointer.held.is_empty()
        && st.seat.pointer.grab.or(st.seat.pointer.focus) == Some(key)
        && recent_input(st, key.0, serial)
}

pub fn leave(st: &mut State) {
    st.seat.pointer.grab = None;
    if let Some(old) = st.seat.pointer.focus.take() {
        let serial = st.next_serial();
        pointers(st, old.0, |out, p| wl_pointer::leave(out, p, serial, old.1));
        constraints::update(st);
    }
}

pub fn button(st: &mut State, button: u32, pressed: bool) {
    idle_notify::activity(st);
    let before = if pressed { None } else { st.seat.pointer.held.remove(&button) };
    if dnd::active(st) {
        if pressed {
            st.seat.pointer.held.insert(button, Press::Taken);
        } else if st.seat.pointer.held.is_empty() {
            dnd::release(st);
        }
        return;
    }
    if pressed {
        let press = press(st, button);
        st.seat.pointer.held.insert(button, press);
        return;
    }
    if !matches!(before, Some(Press::Bound)) {
        policy_button(st, button, false);
    }
    if let Some(Press::Sent(focus)) = before {
        send_button(st, focus, button, wl_pointer::button_state::RELEASED);
    }
    if st.seat.pointer.held.is_empty() && st.seat.pointer.grab.take().is_some() {
        rehover(st);
    }
}

fn press(st: &mut State, button: u32) -> Press {
    if binding(st, Trigger::Button(button)).is_some() {
        return Press::Bound;
    }
    if !session_lock::locked(st) {
        click(st, st.seat.pointer.focus);
    }
    let consumed = policy_button(st, button, true);
    let Some(focus) = target(st).filter(|_| !consumed) else { return Press::Taken };
    send_button(st, focus, button, wl_pointer::button_state::PRESSED);
    st.seat.pointer.grab.get_or_insert(focus);
    Press::Sent(focus)
}

fn policy_button(st: &mut State, button: u32, pressed: bool) -> bool {
    if session_lock::locked(st) {
        return false;
    }
    let at = st.seat.pointer.position.unwrap_or_default();
    let response = st.wm.button(st.seat.pointer.hit, at, button, pressed);
    st.changed.layout = true;
    if let Response::Picked(picked) = &response {
        control::finish(st, picked.clone());
    }
    response != Response::Passed
}

fn send_button(st: &mut State, focus: Key, button: u32, state: u32) {
    let (serial, time) = (input_serial(st, focus.0), st.time());
    pointers(st, focus.0, |out, p| wl_pointer::button(out, p, serial, time, button, state));
}

pub fn scroll(st: &mut State, scroll: Scroll) {
    idle_notify::activity(st);
    let Some(focus) = target(st).filter(|_| !dnd::active(st)) else { return };
    let time = st.time();
    let discrete = [0, 1].map(|i| {
        let (acc, v120) = (&mut st.seat.pointer.discrete[i], scroll.axes[i].map_or(0, |a| a.value120));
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

pub fn surface_gone(st: &mut State, key: Key) {
    if st.seat.pointer.focus == Some(key) {
        if matches!(st.seat.cursor, Cursor::Surface { key: k, .. } if k.0 == key.0) {
            st.seat.cursor = Cursor::Named("default");
        }
        (st.seat.pointer.focus, st.seat.pointer.grab) = (None, None);
        rehover(st);
    }
}

fn bound_swipe(st: &mut State, gesture: Gesture) -> bool {
    if let Gesture::Begin(kind, fingers) = gesture {
        let bound =
            kind == GestureKind::Swipe && Dir::ALL.iter().any(|&dir| bound(st, Trigger::Swipe(fingers, dir)).is_some());
        st.seat.pointer.swipe = bound.then_some(Swipe { fingers, moved: (0.0, 0.0), done: false });
        return bound;
    }
    let Some(swipe) = &mut st.seat.pointer.swipe else { return false };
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
        Gesture::End(_) => st.seat.pointer.swipe = None,
        _ => {}
    }
    true
}

pub fn gesture(st: &mut State, gesture: Gesture) {
    idle_notify::activity(st);
    if bound_swipe(st, gesture) {
        return;
    }
    if let Gesture::Begin(kind, _) = gesture {
        st.seat.pointer.gesture = target(st).map(|surface| (kind, surface));
    }
    let locked = session_lock::locked(st);
    let Some((kind, surface)) = st.seat.pointer.gesture.filter(|g| !locked || target(st) == Some(g.1)) else { return };
    if let Gesture::End(_) = gesture {
        st.seat.pointer.gesture = None;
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
