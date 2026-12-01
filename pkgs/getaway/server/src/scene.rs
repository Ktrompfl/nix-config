use crate::{
    Key, State, dnd,
    privileged::{
        layer_shell::{self, LayerKind},
        session_lock,
    },
    surface::Role,
};
use std::{collections::HashMap, rc::Rc};
use wm::{Color, Deco, Rect, WindowId};

const LOCKED_BACKGROUND: Color = 0xff000000;

#[derive(Clone)]
pub enum Item {
    Fill(Rect, Color),
    Surface { key: Key, origin: (i32, i32), clip: Rect },
    Ghost { window: WindowId, rect: Rect },
    Text { rect: Rect, text: Rc<str>, font: Rc<str>, fg: Color, bg: Color },
    Image { image: Rc<crate::cursor::CursorImage>, dst: Rect },
}

pub fn build(st: &State) -> Vec<Item> {
    if session_lock::locked(st) {
        let fills = enabled_outputs(st).map(|o| Item::Fill(o.rect, LOCKED_BACKGROUND));
        let surfaces = session_lock::surfaces(st).into_iter().filter_map(|(key, output)| {
            let rect = crate::output::find(st, output)?.rect;
            Some(Item::Surface { key, origin: (rect.x, rect.y), clip: rect })
        });
        return fills.chain(surfaces).collect();
    }
    let shown = &st.shell.shown;
    let fullscreen: Vec<Rect> = shown.windows.iter().filter(|p| p.fullscreen).map(|p| p.rect).collect();
    let covered = |r: Rect| fullscreen.iter().any(|f| !f.intersect(r).is_empty());
    let mut items: Vec<Item> = enabled_outputs(st).map(|o| Item::Fill(o.rect, shown.background)).collect();
    push_layers(st, LayerKind::Background, &mut items, |_| true);
    push_layers(st, LayerKind::Bottom, &mut items, |_| true);
    let deco = |deco: &Deco| match deco {
        Deco::Fill(rect, color) => Item::Fill(*rect, *color),
        Deco::Text { rect, text, font, fg, bg } => {
            Item::Text { rect: *rect, text: text.clone(), font: font.clone(), fg: *fg, bg: *bg }
        }
    };
    items.extend(shown.decorations.iter().map(deco));
    push_layers(st, LayerKind::Top, &mut items, covered);
    for p in &shown.windows {
        let ghost =
            |key| st.shell.ghosts.contains_key(&p.window) && st.surfaces.get(key).is_none_or(|s| s.buffer.is_none());
        items.push(match st.windows.get(&p.window).filter(|&key| !ghost(key)) {
            Some(&key) => {
                let clip = window_rect(st, p.window).unwrap_or(p.rect);
                Item::Surface { key, origin: surface_origin(st, key).unwrap_or((clip.x, clip.y)), clip }
            }
            None => Item::Ghost { window: p.window, rect: p.rect },
        });
    }
    items.extend(shown.overlay.iter().map(deco));
    push_popups(st, false, &mut items);
    push_layers(st, LayerKind::Top, &mut items, |r| !covered(r));
    push_layers(st, LayerKind::Overlay, &mut items, |_| true);
    push_popups(st, true, &mut items);
    items
}

fn push_popups(st: &State, of_layers: bool, items: &mut Vec<Item>) {
    for &key in st.popups.iter().filter(|&&k| matches!(root_role(st, k), Some(Role::Layer(_))) == of_layers) {
        if let (Some(origin), Some(Role::Popup(p))) = (surface_origin(st, key), st.role(key)) {
            let (x, y) = geometry_origin(st, key).unwrap_or(origin);
            items.push(Item::Surface { key, origin, clip: Rect { x, y, ..p.rect } });
        }
    }
}

fn root_role(st: &State, key: Key) -> Option<&Role> {
    match &st.surfaces.get(&key)?.role {
        Role::Popup(p) => root_role(st, (key.0, p.parent?)),
        role => Some(role),
    }
}

fn push_layers(st: &State, kind: LayerKind, items: &mut Vec<Item>, keep: impl Fn(Rect) -> bool) {
    for &key in &st.layers {
        if let Some(rect) = layer_shell::visible(st, key, kind).filter(|&r| keep(r)) {
            items.push(Item::Surface { key, origin: (rect.x, rect.y), clip: rect });
        }
    }
}

pub fn geometry_origin(st: &State, key: Key) -> Option<(i32, i32)> {
    match &st.surfaces.get(&key)?.role {
        Role::Toplevel(t) => window_rect(st, t.window).map(|r| (r.x, r.y)),
        Role::Popup(p) => {
            let (x, y) = geometry_origin(st, (key.0, p.parent?))?;
            Some((x + p.rect.x, y + p.rect.y))
        }
        Role::Layer(l) => Some((l.rect.x, l.rect.y)),
        Role::LockSurface(l) => crate::output::find(st, l.output?).map(|o| (o.rect.x, o.rect.y)),
        &Role::Subsurface { parent, x, y, .. } => surface_origin(st, (key.0, parent)).map(|(px, py)| (px + x, py + y)),
        _ => None,
    }
}

fn enabled_outputs(st: &State) -> impl Iterator<Item = &crate::output::Output> {
    st.outputs.iter().filter(|o| o.in_layout())
}

pub fn surface_rect(st: &State, key: Key) -> Option<Rect> {
    let (x, y) = surface_origin(st, key)?;
    let (w, h) = st.surfaces.get(&key)?.size();
    Some(Rect::new(x, y, w, h))
}

pub fn visible_rect(st: &State, key: Key) -> Option<Rect> {
    let rect = surface_rect(st, key)?;
    Some(window_clip(st, key).map_or(rect, |clip| rect.intersect(clip)))
}

pub fn visible_rects(st: &State) -> HashMap<Key, Rect> {
    let mut rects = HashMap::new();
    for (&key, _) in st.surfaces.iter().filter(|(_, s)| !matches!(s.role, Role::Subsurface { .. })) {
        if let Some(origin) = surface_origin(st, key) {
            place(st, key, origin, window_clip(st, key), &mut rects);
        }
    }
    rects
}

fn place(st: &State, key: Key, (x, y): (i32, i32), clip: Option<Rect>, rects: &mut HashMap<Key, Rect>) {
    let Some(s) = st.surfaces.get(&key) else { return };
    let rect = Rect::new(x, y, s.size().0, s.size().1);
    rects.insert(key, clip.map_or(rect, |c| rect.intersect(c)));
    for &c in &s.children {
        if let Some(&Role::Subsurface { x: cx, y: cy, .. }) = st.role((key.0, c)) {
            place(st, (key.0, c), (x + cx, y + cy), clip, rects);
        }
    }
}

fn window_clip(st: &State, key: Key) -> Option<Rect> {
    match &st.surfaces.get(&key)?.role {
        Role::Toplevel(t) => window_rect(st, t.window),
        &Role::Subsurface { parent, .. } => window_clip(st, (key.0, parent)),
        _ => None,
    }
}

fn window_rect(st: &State, w: WindowId) -> Option<Rect> {
    let rect = st.shell.shown.windows.iter().find(|p| p.window == w)?.rect;
    Some(dnd::dragged(st, w).map_or(rect, |(x, y)| Rect { x, y, ..rect }))
}

pub fn surface_origin(st: &State, key: Key) -> Option<(i32, i32)> {
    let (x, y) = geometry_origin(st, key)?;
    let g = geometry(st, key);
    Some((x - g.x, y - g.y))
}

pub fn geometry(st: &State, key: Key) -> Rect {
    let Some(s) = st.surfaces.get(&key) else { return Rect::default() };
    if !matches!(s.role, Role::Toplevel(_) | Role::Popup(_)) {
        return Rect::new(0, 0, s.size().0, s.size().1);
    }
    let extent = extent(st, key);
    Some(s.geometry.intersect(extent)).filter(|g| !g.is_empty()).unwrap_or(extent)
}

fn extent(st: &State, key: Key) -> Rect {
    let Some(s) = st.surfaces.get(&key) else { return Rect::default() };
    let child = |&c: &u32| match st.role((key.0, c)) {
        Some(&Role::Subsurface { x, y, .. }) => {
            Some(extent(st, (key.0, c))).map(|e| Rect { x: e.x + x, y: e.y + y, ..e })
        }
        _ => None,
    };
    s.children.iter().filter_map(child).fold(Rect::new(0, 0, s.size().0, s.size().1), |a, b| a.union(b))
}

pub fn surface_at(st: &State, x: f64, y: f64) -> Option<(Key, f64, f64)> {
    build(st).into_iter().rev().find_map(|item| match item {
        Item::Surface { key, origin, clip } if clip.contains(x, y) => hit(st, key, origin, (x, y)),
        _ => None,
    })
}

fn hit(st: &State, key: Key, (ox, oy): (i32, i32), (x, y): (f64, f64)) -> Option<(Key, f64, f64)> {
    let s = st.surfaces.get(&key).filter(|s| s.buffer.is_some())?;
    let below = s.below.min(s.children.len());
    let child = |&child: &u32| match st.role((key.0, child)) {
        Some(&Role::Subsurface { x: cx, y: cy, .. }) => hit(st, (key.0, child), (ox + cx, oy + cy), (x, y)),
        _ => None,
    };
    let (lx, ly) = (x - f64::from(ox), y - f64::from(oy));
    let (w, h) = s.size();
    let inside = Rect::new(0, 0, w, h).contains(lx, ly) && s.input.as_ref().is_none_or(|r| r.contains(lx, ly));
    s.children[below..]
        .iter()
        .rev()
        .find_map(child)
        .or_else(|| inside.then_some((key, lx, ly)))
        .or_else(|| s.children[..below].iter().rev().find_map(child))
}

pub fn root(st: &State, mut key: Key) -> Key {
    while let Some(&Role::Subsurface { parent, .. }) = st.role(key) {
        key = (key.0, parent);
    }
    key
}
