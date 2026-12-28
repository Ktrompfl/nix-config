use crate::{
    ClientId, Key, State, buffer::Buffer, capture, commit, configure, keyboard, pointer, session_lock, surface::Role,
    xdg,
};
use std::{
    collections::{HashMap, HashSet},
    mem,
    rc::Rc,
    time::{Duration, Instant},
};
use wm::{Arrangement, WindowId};

const TRANSACTION_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct Shell {
    pub target: Arrangement,
    pub shown: Arrangement,
    pub ghosts: HashMap<WindowId, Rc<Buffer>>,
    pub workspaces: Vec<wm::WorkspaceInfo>,
    pub toplevels: HashMap<WindowId, Key>,
    pub popups: Vec<Key>,
    pub layers: Vec<Key>,
    pub lock: Option<session_lock::Lock>,
    pub tokens: HashMap<String, (ClientId, bool)>,
    pub exports: HashMap<String, Key>,
    changed: bool,
    transaction: Option<Transaction>,
}

struct Transaction {
    waiting: HashMap<WindowId, u32>,
    reached: HashSet<WindowId>,
    started: Instant,
    deadline: Instant,
}

impl Shell {
    pub fn deadline(&self) -> Option<Instant> {
        self.transaction.as_ref().map(|t| t.deadline)
    }
}

pub fn update(st: &mut State) {
    if mem::take(&mut st.changed.layout) {
        arrange(st);
        st.changed.clients = true;
    }
    session_lock::update(st);
    keyboard::update_focus(st);
    let settled = st.shell.transaction.as_ref().is_none_or(|t| t.waiting.is_empty() || Instant::now() >= t.deadline);
    if settled && (st.shell.transaction.is_some() || st.shell.changed) {
        finish(st);
    }
}

fn arrange(st: &mut State) {
    let mut next = Arrangement::default();
    st.wm.arrange(&mut next);
    st.shell.workspaces = st.wm.workspaces();
    capture::workspaces_changed(st);
    for p in &next.windows {
        if let Some(serial) = xdg::configure(st, p) {
            let started = Instant::now();
            let deadline = started + TRANSACTION_TIMEOUT;
            let transaction = st.shell.transaction.get_or_insert_with(|| Transaction {
                waiting: HashMap::new(),
                reached: HashSet::new(),
                started,
                deadline,
            });
            transaction.waiting.insert(p.window, serial);
        }
    }
    let placed: HashSet<WindowId> = next.windows.iter().map(|p| p.window).collect();
    for window in xdg::managed_windows(st).map(|w| w.0).filter(|w| !placed.contains(w)).collect::<Vec<_>>() {
        xdg::suspend(st, window);
    }
    if next.focus != st.shell.target.focus && !st.shell.popups.is_empty() {
        xdg::dismiss_popups(st);
    }
    st.shell.changed |= next != st.shell.target;
    let pointer_held = next.pointer_held != st.shell.target.pointer_held;
    st.shell.target = next;
    if pointer_held {
        pointer::rehover(st);
    }
}

fn finish(st: &mut State) {
    if let Some(t) = &st.shell.transaction {
        report(st, t);
    }
    let reached = st.shell.transaction.take().map(|t| t.reached).unwrap_or_default();
    st.shell.changed = false;
    for key in reached.iter().filter_map(|w| st.shell.toplevels.get(w).copied()).collect::<Vec<_>>() {
        commit::advance(st, key);
    }
    let (old, new) = (&st.shell.shown, &st.shell.target);
    let refocused = old.focus != new.focus;
    let away = |r: wm::Rect| st.seat.pointer.position.is_none_or(|(x, y)| !r.contains(x, y));
    let warp = old.warps != new.warps || (refocused && new.pointer.is_some_and(away));
    st.shell.shown = st.shell.target.clone();
    st.shell.ghosts.clear();
    st.changed.scene = true;
    xdg::reposition_reactive(st);
    match st.shell.shown.pointer.filter(|_| warp && !session_lock::locked(st)) {
        Some(r) => pointer::warp_to_center(st, r),
        None => pointer::rehover(st),
    }
}

fn report(st: &State, t: &Transaction) {
    let took = t.started.elapsed();
    let exe = |w: &WindowId| {
        let exe = st.shell.toplevels.get(w).and_then(|k| st.clients.get(&k.0)).map_or("?", |c| c.exe.as_str());
        exe.rsplit('/').next().unwrap_or(exe).to_owned()
    };
    match t.waiting.is_empty() {
        true => log::debug!("transaction settled in {:.1}ms", took.as_secs_f64() * 1e3),
        false => {
            let late: Vec<String> = t.waiting.keys().map(exe).collect();
            log::info!("transaction timed out after {:.1}ms waiting for {}", took.as_secs_f64() * 1e3, late.join(", "));
        }
    }
}

pub fn held(st: &State, key: Key) -> bool {
    let (Some(t), Some(Role::Toplevel(toplevel))) = (&st.shell.transaction, st.role(key)) else { return false };
    t.reached.contains(&toplevel.window)
}

pub fn arrived(st: &mut State, key: Key, mut commits: impl Iterator<Item = Option<u32>>) {
    let (Some(t), Some(Role::Toplevel(toplevel))) = (&mut st.shell.transaction, st.surfaces.get(&key).map(|s| &s.role))
    else {
        return;
    };
    let window = toplevel.window;
    let done = |serial| commits.any(|acked| acked.is_some_and(|a| configure::reached(a, serial)));
    if t.waiting.get(&window).copied().is_some_and(done) {
        t.waiting.remove(&window);
        t.reached.insert(window);
    }
}

pub fn window_gone(st: &mut State, w: WindowId, buffer: Option<Rc<Buffer>>) {
    if let Some(transaction) = &mut st.shell.transaction {
        transaction.waiting.remove(&w);
        transaction.reached.remove(&w);
    }
    if let Some(buffer) = buffer.filter(|_| st.shell.shown.windows.iter().any(|p| p.window == w)) {
        st.shell.ghosts.insert(w, buffer);
    }
}
