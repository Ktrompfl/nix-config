use crate::State;
use crate::scene::{self, Item};
use std::time::{Duration, Instant};
use wire::*;

pub struct Notification {
    timeout: Duration,
    input_only: bool,
    idled: bool,
    start: Instant,
    inhibited: bool,
}

impl ext_idle_notifier_v1::Handler for State {
    fn get_idle_notification(&mut self, cx: Cx, id: Obj, timeout: u32, _: u32) {
        notification(self, cx, id, timeout, false);
    }

    fn get_input_idle_notification(&mut self, cx: Cx, id: Obj, timeout: u32, _: u32) {
        notification(self, cx, id, timeout, true);
    }
}

fn notification(st: &mut State, cx: Cx, obj: Obj, timeout: u32, input_only: bool) {
    let timeout = Duration::from_millis(timeout.into());
    let (start, inhibited) = (Instant::now(), inhibited(st));
    let n = Notification { timeout, input_only, idled: false, start, inhibited };
    st.set((cx.client, obj.id), n);
}

pub fn activity(st: &mut State) {
    st.last_input = Instant::now();
    st.each(|out, obj, n: &mut Notification| {
        if std::mem::take(&mut n.idled) {
            ext_idle_notification_v1::resumed(out, obj);
        }
    });
}

fn inhibited(st: &State) -> bool {
    let mut inhibitors = st.surfaces.iter().filter(|(_, s)| s.inhibitors > 0 && !s.outputs.is_empty()).peekable();
    if inhibitors.peek().is_none() {
        return false;
    }
    let items = scene::build(st);
    let covers = |item: &Item, r: wm::Rect| {
        let Item::Surface { key, clip, .. } = *item else { return false };
        let shown = scene::surface_rect(st, key).is_some_and(|o| o.intersect(clip).intersect(r) == r);
        shown && st.surfaces.get(&key).is_some_and(|s| s.alpha == 1.0 && s.buffer.as_ref().is_some_and(|b| b.opaque()))
    };
    inhibitors.any(|(&k, _)| {
        let (root, rect) = (scene::root(st, k), scene::visible_rect(st, k).unwrap_or_default());
        let at = items.iter().position(|i| matches!(i, Item::Surface { key, .. } if *key == root));
        at.is_none_or(|i| !items[i + 1..].iter().any(|item| covers(item, rect)))
    })
}

fn due(n: &Notification, inhibited: bool, last_input: Instant) -> Option<Instant> {
    (!n.idled && (n.input_only || !inhibited)).then(|| last_input.max(n.start) + n.timeout)
}

pub fn deadline(st: &State) -> Option<Instant> {
    let inhibited = inhibited(st);
    st.states::<Notification>().filter_map(|(.., n)| due(n, inhibited, st.last_input)).min()
}

pub fn check(st: &mut State) {
    let (now, inhibited, last_input) = (Instant::now(), inhibited(st), st.last_input);
    st.each(|out, obj, n: &mut Notification| {
        if std::mem::replace(&mut n.inhibited, inhibited) && !inhibited && !n.input_only {
            n.start = now;
        }
        if due(n, inhibited, last_input).is_some_and(|d| d <= now) {
            n.idled = true;
            ext_idle_notification_v1::idled(out, obj);
        }
    });
}
