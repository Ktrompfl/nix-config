use crate::{
    ClientId, Key, State, output,
    privileged::{idle_notify, session_lock},
    scene, seat, xdg,
};
use backend::{OutputId, Touch};
use std::collections::{HashMap, HashSet};
use wire::*;
use wm::Hit;

#[derive(Default)]
pub struct Touches {
    present: Option<bool>,
    points: HashMap<u32, (Key, OutputId)>,
    unframed: HashSet<ClientId>,
}

impl Touches {
    pub fn existed(&self) -> bool {
        self.present.is_some()
    }

    pub fn capabilities(&self) -> u32 {
        use wl_seat::capability::*;
        POINTER | KEYBOARD | if self.present == Some(true) { TOUCH } else { 0 }
    }

    pub fn surface_gone(&mut self, key: Key) {
        self.points.retain(|_, p| p.0 != key);
    }
}

pub fn available(st: &mut State, present: bool) {
    if st.touch.present.unwrap_or(false) == present {
        return;
    }
    st.touch.present = Some(present);
    let capabilities = st.touch.capabilities();
    for client in st.clients.values_mut() {
        client.each(Interface::WlSeat, |out, seat| wl_seat::capabilities(out, seat, capabilities));
    }
}

pub fn event(st: &mut State, event: Touch) {
    idle_notify::activity(st);
    match event {
        Touch::Down { slot, x, y, output } => down(st, slot, (x, y), output),
        Touch::Motion { slot, x, y } => {
            let Some(&(surface, output)) = st.touch.points.get(&slot) else { return };
            let Some((x, y)) = position(st, output, (x, y)) else { return };
            let Some((ox, oy)) = scene::surface_origin(st, surface) else { return };
            let (time, x, y) = (st.time(), x - f64::from(ox), y - f64::from(oy));
            send(st, surface.0, |out, touch| wl_touch::motion(out, touch, time, slot as i32, x.into(), y.into()));
        }
        Touch::Up { slot } => {
            let Some((surface, _)) = st.touch.points.remove(&slot) else { return };
            let (serial, time) = (seat::input_serial(st, surface.0), st.time());
            send(st, surface.0, |out, touch| wl_touch::up(out, touch, serial, time, slot as i32));
        }
        Touch::Frame => {
            for c in std::mem::take(&mut st.touch.unframed) {
                st.each_of(c, Interface::WlTouch, wl_touch::frame);
            }
        }
        Touch::Cancel => cancel(st),
    }
}

fn send(st: &mut State, c: ClientId, f: impl FnMut(&mut Out, Obj)) {
    st.each_of(c, Interface::WlTouch, f);
    st.touch.unframed.insert(c);
}

pub fn cancel(st: &mut State) {
    let clients: HashSet<ClientId> = st.touch.points.drain().map(|(_, (surface, _))| surface.0).collect();
    st.touch.unframed.clear();
    for c in clients {
        st.each_of(c, Interface::WlTouch, wl_touch::cancel);
    }
}

fn down(st: &mut State, slot: u32, at: (f64, f64), output: Option<String>) {
    let named = st.outputs.iter().find(|o| Some(&o.info.name) == output.as_ref());
    let Some(output) = named.or_else(|| st.outputs.iter().find(|o| o.info.builtin())).or(output::primary(st)) else {
        return;
    };
    let output = output.id;
    let Some((x, y)) = position(st, output, at) else { return };
    let locked = session_lock::locked(st);
    if st.shell.target.pointer_held && !locked {
        return;
    }
    let grab = seat::grabbing_popup(st).map(|k| k.0);
    let hit = scene::surface_at(st, x, y).filter(|h| grab.is_none_or(|c| c == h.0.0) && seat::reachable(st, h.0));
    if !locked {
        seat::click(st, hit.map(|h| h.0));
        if let Some(window) = hit.and_then(|h| xdg::window_of(st, scene::root(st, h.0))) {
            let mut requests = vec![];
            st.policy.wm().pointer(Hit::Window(window), (x, y), &mut requests);
            st.shell.dirty = true;
            st.run(requests);
        }
    }
    let Some((surface, x, y)) = hit else { return };
    st.touch.points.insert(slot, (surface, output));
    let (serial, time) = (seat::input_serial(st, surface.0), st.time());
    send(st, surface.0, |out, touch| {
        wl_touch::down(out, touch, serial, time, surface.1, slot as i32, x.into(), y.into())
    });
}

fn position(st: &State, output: OutputId, (x, y): (f64, f64)) -> Option<(f64, f64)> {
    let o = output::find(st, output).filter(|o| o.in_layout())?;
    let (x, y) = match o.transform & 3 {
        1 => (1.0 - y, x),
        2 => (1.0 - x, 1.0 - y),
        3 => (y, 1.0 - x),
        _ => (x, y),
    };
    let x = if o.transform & 4 != 0 { 1.0 - x } else { x };
    Some((f64::from(o.rect.x) + x * f64::from(o.rect.w), f64::from(o.rect.y) + y * f64::from(o.rect.h)))
}
