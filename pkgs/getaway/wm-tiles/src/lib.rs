#![forbid(unsafe_code)]

use geom::Rect;
use std::{collections::HashMap, rc::Rc};
use wm::{
    Arrangement, Cause, Cx, Deco, Dir, Hit, Output, OutputId, Placed, Theme, WindowId, WindowInfo, WindowManager,
    WorkspaceInfo,
};

const SIZE: i32 = 1 << 20;
const MIN: i32 = SIZE / 20;
const WORKSPACES: usize = 10;
const DIRS: [Dir; 4] = [Dir::Left, Dir::Right, Dir::Up, Dir::Down];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area([i32; 4]);

impl Area {
    const FULL: Area = Area([0, SIZE, 0, SIZE]);

    fn axes(self, vertical: bool) -> [i32; 4] {
        let [x0, x1, y0, y1] = self.0;
        if vertical { [x0, x1, y0, y1] } else { [y0, y1, x0, x1] }
    }

    fn from_axes(a: [i32; 4], vertical: bool) -> Area {
        Area(Area(a).axes(vertical))
    }

    fn size(self) -> i64 {
        let [x0, x1, y0, y1] = self.0;
        i64::from(x1 - x0) * i64::from(y1 - y0)
    }

    fn center(self) -> (i64, i64) {
        let [x0, x1, y0, y1] = self.0.map(i64::from);
        (x0 + x1, y0 + y1)
    }

    fn pixels(self, r: Rect) -> Rect {
        let [x0, x1, y0, y1] = self.0;
        let (x0, x1, y0, y1) = (scale(x0, r.x, r.w), scale(x1, r.x, r.w), scale(y0, r.y, r.h), scale(y1, r.y, r.h));
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

fn scale(v: i32, origin: i32, len: i32) -> i32 {
    origin + ((i64::from(v) * i64::from(len) + i64::from(SIZE / 2)) / i64::from(SIZE)) as i32
}

fn lerp(v: i32, (a, b): (i32, i32), (c, d): (i32, i32)) -> i32 {
    c + (i64::from(v - a) * i64::from(d - c) / i64::from((b - a).max(1))) as i32
}

fn distance((ax, ay): (i64, i64), (bx, by): (i64, i64)) -> i64 {
    (ax - bx).pow(2) + (ay - by).pow(2)
}

fn axis(dir: Dir) -> (bool, bool) {
    match dir {
        Dir::Left => (true, false),
        Dir::Right => (true, true),
        Dir::Up => (false, false),
        Dir::Down => (false, true),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Edge {
    vertical: bool,
    at: i32,
    from: i32,
    to: i32,
}

impl Edge {
    fn line(self, r: Rect) -> Rect {
        let along = |v| if self.vertical { scale(v, r.y, r.h) } else { scale(v, r.x, r.w) };
        let (from, to) = (along(self.from), along(self.to));
        match self.vertical {
            true => Rect::new(scale(self.at, r.x, r.w), from, 0, to - from),
            false => Rect::new(from, scale(self.at, r.y, r.h), to - from, 0),
        }
    }

    fn mid(self) -> Rect {
        let m = self.from + (self.to - self.from) / 2;
        if self.vertical { Rect::new(self.at, m, 0, 0) } else { Rect::new(m, self.at, 0, 0) }
    }
}

#[derive(Clone, Debug)]
pub struct Template(Vec<Area>);

impl Template {
    pub fn parse(rows: &[&str]) -> Option<Template> {
        let grid: Vec<Vec<char>> = rows.iter().map(|r| r.chars().collect()).collect();
        let (h, w) = (grid.len(), grid.first()?.len());
        if w == 0 || grid.iter().any(|r| r.len() != w) {
            return None;
        }
        let cut = |i: usize, n: usize| (i as i64 * i64::from(SIZE) / n as i64) as i32;
        let mut seen = vec![];
        let mut areas = vec![];
        for (y, row) in grid.iter().enumerate() {
            for (x, &c) in row.iter().enumerate() {
                if seen.contains(&c) {
                    continue;
                }
                seen.push(c);
                let x1 = (x..w).find(|&i| row[i] != c).unwrap_or(w);
                let y1 = (y..h).find(|&j| grid[j][x] != c).unwrap_or(h);
                let count = grid.iter().flatten().filter(|&&d| d == c).count();
                let filled = (y..y1).all(|j| (x..x1).all(|i| grid[j][i] == c));
                if !filled || count != (x1 - x) * (y1 - y) {
                    return None;
                }
                areas.push(Area([cut(x, w), cut(x1, w), cut(y, h), cut(y1, h)]));
            }
        }
        Some(Template(areas))
    }
}

#[derive(Clone, Debug)]
struct Tile {
    area: Area,
    window: Option<WindowId>,
    keep: bool,
}

#[derive(Default)]
struct Space {
    tiles: Vec<Tile>,
    focus: usize,
    sel: Option<Edge>,
    anchor: (i32, i32),
    template: usize,
}

impl Space {
    fn find(&self, w: WindowId) -> Option<usize> {
        self.tiles.iter().position(|t| t.window == Some(w))
    }

    fn focused(&self) -> Option<WindowId> {
        self.tiles.get(self.focus)?.window
    }

    fn has_windows(&self) -> bool {
        self.tiles.iter().any(|t| t.window.is_some())
    }

    fn reading(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.tiles.len()).collect();
        order.sort_by_key(|&i| (self.tiles[i].area.0[2], self.tiles[i].area.0[0]));
        order
    }

    fn insert(&mut self, w: WindowId, aspect: (i64, i64)) {
        let empty = |i: &usize| self.tiles.get(*i).is_some_and(|t| t.window.is_none());
        let target = Some(self.focus).filter(empty).or_else(|| self.reading().into_iter().find(empty));
        let i = target.unwrap_or_else(|| self.split(aspect));
        self.tiles[i].window = Some(w);
        self.focus = i;
    }

    fn split(&mut self, (w, h): (i64, i64)) -> usize {
        let Some(largest) = self.tiles.iter().map(|t| t.area.size()).max() else {
            self.tiles.push(Tile { area: Area::FULL, window: None, keep: false });
            return 0;
        };
        let is_largest = |i: &usize| self.tiles.get(*i).is_some_and(|t| t.area.size() == largest);
        let i = Some(self.focus).filter(is_largest).or_else(|| self.reading().into_iter().find(is_largest)).unwrap();
        let [x0, x1, y0, y1] = self.tiles[i].area.0;
        let vertical = i64::from(x1 - x0) * w >= i64::from(y1 - y0) * h;
        let [a0, a1, b0, b1] = self.tiles[i].area.axes(vertical);
        let mid = a0 + (a1 - a0) / 2;
        self.tiles[i].area = Area::from_axes([a0, mid, b0, b1], vertical);
        self.tiles.push(Tile { area: Area::from_axes([mid, a1, b0, b1], vertical), window: None, keep: false });
        self.tiles.len() - 1
    }

    fn remove(&mut self, w: WindowId) -> bool {
        let Some(i) = self.find(w) else { return false };
        self.tiles[i].window = None;
        if !self.tiles[i].keep {
            self.collapse(i);
        }
        if self.tiles.iter().all(|t| t.window.is_none() && !t.keep) {
            self.tiles.clear();
            self.focus = 0;
        }
        true
    }

    fn collapse(&mut self, i: usize) {
        let takers = DIRS.into_iter().filter_map(|dir| {
            let e = self.side(i, dir)?;
            let (before, after) = self.touching(e);
            let takers = if axis(dir).1 { after } else { before };
            let inside = takers.iter().all(|&j| self.within(j, e));
            inside.then_some((takers.len(), dir, takers))
        });
        let Some((_, dir, takers)) = takers.min_by_key(|t| t.0) else { return };
        let (vertical, forward) = axis(dir);
        let gone = self.tiles[i].area.axes(vertical);
        let center = self.tiles[i].area.center();
        for &j in &takers {
            let mut a = self.tiles[j].area.axes(vertical);
            if forward {
                a[0] = gone[0]
            } else {
                a[1] = gone[1]
            }
            self.tiles[j].area = Area::from_axes(a, vertical);
        }
        let taker = takers.into_iter().min_by_key(|&j| distance(self.tiles[j].area.center(), center)).unwrap();
        self.tiles.remove(i);
        let focus = if self.focus == i { taker } else { self.focus };
        self.focus = if focus > i { focus - 1 } else { focus };
    }

    fn within(&self, j: usize, e: Edge) -> bool {
        let a = self.tiles[j].area.axes(e.vertical);
        e.from <= a[2] && a[3] <= e.to
    }

    fn side(&self, i: usize, dir: Dir) -> Option<Edge> {
        let (vertical, forward) = axis(dir);
        let [a0, a1, b0, b1] = self.tiles.get(i)?.area.axes(vertical);
        let at = if forward { a1 } else { a0 };
        (at != 0 && at != SIZE).then_some(Edge { vertical, at, from: b0, to: b1 })
    }

    fn touching(&self, e: Edge) -> (Vec<usize>, Vec<usize>) {
        let (mut before, mut after) = (vec![], vec![]);
        for (i, t) in self.tiles.iter().enumerate() {
            let a = t.area.axes(e.vertical);
            if a[2] < e.to && a[3] > e.from {
                if a[1] == e.at {
                    before.push(i);
                }
                if a[0] == e.at {
                    after.push(i);
                }
            }
        }
        (before, after)
    }

    fn neighbor(&self, i: usize, dir: Dir) -> Option<usize> {
        let (before, after) = self.touching(self.side(i, dir)?);
        let center = self.tiles[i].area.center();
        let candidates = if axis(dir).1 { after } else { before };
        candidates.into_iter().min_by_key(|&j| distance(self.tiles[j].area.center(), center))
    }

    fn axes(&self, vertical: bool) -> impl Iterator<Item = [i32; 4]> + '_ {
        self.tiles.iter().map(move |t| t.area.axes(vertical))
    }

    fn ends(&self, e: Edge, b: i32, forward: bool) -> bool {
        let beyond = |a: &[i32; 4]| if forward { a[2] <= b && b < a[3] } else { a[2] < b && b <= a[3] };
        b == if forward { SIZE } else { 0 } || self.axes(e.vertical).any(|a| a[0] < e.at && e.at < a[1] && beyond(&a))
    }

    fn next(&self, e: Edge, forward: bool, on: impl Fn(&[i32; 4]) -> bool) -> Option<i32> {
        let along = self.axes(e.vertical).filter(|a| (a[0] == e.at || a[1] == e.at) && on(a));
        if forward { along.map(|a| a[3]).max() } else { along.map(|a| a[2]).min() }
    }

    fn stop(&self, e: Edge, mut b: i32, forward: bool) -> i32 {
        while !self.ends(e, b, forward)
            && let Some(n) = self.next(e, forward, |a| a[2] < b && b < a[3])
        {
            b = n;
        }
        b
    }

    fn piece(&self, e: Edge) -> Edge {
        Edge { from: self.stop(e, e.from, false), to: self.stop(e, e.to, true), ..e }
    }

    fn extend(&self, e: Edge, forward: bool) -> Edge {
        let b = if forward { e.to } else { e.from };
        let starting = |a: &[i32; 4]| if forward { a[2] == b } else { a[3] == b };
        let Some(n) = self.next(e, forward, starting).filter(|_| !self.ends(e, b, forward)) else { return e };
        let n = self.stop(e, n, forward);
        if forward { Edge { to: n, ..e } } else { Edge { from: n, ..e } }
    }

    fn valid(&self, e: Edge) -> bool {
        let covers = |side: Vec<usize>| {
            let length: i32 = side.iter().map(|&i| self.tiles[i].area.axes(e.vertical)).map(|a| a[3] - a[2]).sum();
            !side.is_empty() && side.iter().all(|&i| self.within(i, e)) && length == e.to - e.from
        };
        let (before, after) = self.touching(e);
        e.from < e.to && covers(before) && covers(after)
    }

    fn selection(&self) -> Option<Edge> {
        self.sel.filter(|&e| self.valid(e))
    }

    fn next_edge(&self, e: Edge, dir: Dir) -> Option<Edge> {
        let (vertical, forward) = axis(dir);
        if vertical != e.vertical {
            let next = self.extend(e, forward);
            let piece = if forward { Edge { from: e.to, ..next } } else { Edge { to: e.from, ..next } };
            return (next != e).then_some(piece);
        }
        let ahead = |p: &Edge| {
            p.vertical == e.vertical
                && p.from < e.to
                && p.to > e.from
                && if forward { p.at > e.at } else { p.at < e.at }
        };
        let offset = |p: &Edge| ((p.at - e.at).abs(), (p.from + p.to - e.from - e.to).abs());
        self.pieces().into_iter().filter(ahead).min_by_key(offset)
    }

    fn resize_selection(&mut self, e: Edge, forward: bool) -> Edge {
        let inside = e.from <= self.anchor.0 && self.anchor.1 <= e.to;
        let (a0, a1) = if inside { self.anchor } else { (e.from, e.to) };
        self.anchor = (a0, a1);
        match forward {
            true if e.from < a0 => Edge { from: self.extend(Edge { to: e.from, ..e }, true).to, ..e },
            false if e.to > a1 => Edge { to: self.extend(Edge { from: e.to, ..e }, false).from, ..e },
            _ => self.extend(e, forward),
        }
    }

    fn beside(&self, e: Edge, dir: Dir) -> Option<usize> {
        let (vertical, forward) = axis(dir);
        let (before, after) = self.touching(e);
        let side = if forward { after } else { before };
        if vertical != e.vertical || side.contains(&self.focus) {
            return (vertical == e.vertical).then_some(self.focus);
        }
        let mid = e.mid();
        let mid = (2 * i64::from(mid.x), 2 * i64::from(mid.y));
        side.into_iter().min_by_key(|&j| distance(self.tiles[j].area.center(), mid))
    }

    fn pieces(&self) -> Vec<Edge> {
        let mut pieces = vec![];
        for e in (0..self.tiles.len()).flat_map(|i| DIRS.into_iter().filter_map(move |d| self.side(i, d))) {
            let p = self.piece(e);
            if !pieces.contains(&p) {
                pieces.push(p);
            }
        }
        pieces
    }

    fn push(&mut self, e: Edge, delta: i32) -> Edge {
        let (before, after) = self.touching(e);
        let ax = |i: usize| self.tiles[i].area.axes(e.vertical);
        let lo = before.iter().map(|&i| ax(i)[0] + MIN - e.at).max().unwrap_or(0);
        let hi = after.iter().map(|&i| ax(i)[1] - MIN - e.at).min().unwrap_or(0);
        let d = if delta > 0 { delta.min(hi).max(0) } else { delta.max(lo).min(0) };
        for (side, end) in [(before, 1), (after, 0)] {
            for i in side {
                let mut a = self.tiles[i].area.axes(e.vertical);
                a[end] += d;
                self.tiles[i].area = Area::from_axes(a, e.vertical);
            }
        }
        Edge { at: e.at + d, ..e }
    }

    fn rotate(&mut self, e: Edge) -> Option<Edge> {
        let (before, after) = self.touching(e);
        let ax = |i: usize| self.tiles[i].area.axes(e.vertical);
        let (a0, a1) = (before.iter().map(|&i| ax(i)[0]).min()?, after.iter().map(|&i| ax(i)[1]).max()?);
        let total: i64 = before.iter().chain(&after).map(|&i| self.tiles[i].area.size()).sum();
        if total != i64::from(a1 - a0) * i64::from(e.to - e.from) {
            return None;
        }
        let cut = lerp(e.at, (a0, a1), (e.from, e.to));
        let blocks = [(before, (a0, e.at), (e.from, cut)), (after, (e.at, a1), (cut, e.to))];
        for (side, across, along) in blocks {
            for i in side {
                let [p0, p1, q0, q1] = self.tiles[i].area.axes(e.vertical);
                let (p, q) = (|v| lerp(v, across, (a0, a1)), |v| lerp(v, (e.from, e.to), along));
                self.tiles[i].area = Area::from_axes([p(p0), p(p1), q(q0), q(q1)], e.vertical);
            }
        }
        Some(Edge { vertical: !e.vertical, at: cut, from: a0, to: a1 })
    }

    fn apply(&mut self, template: Option<&Template>, aspect: (i64, i64)) {
        let windows: Vec<WindowId> = self.reading().into_iter().filter_map(|i| self.tiles[i].window).collect();
        let focused = self.focused();
        let tiles = template.map(|t| t.0.iter().map(|&area| Tile { area, window: None, keep: true }).collect());
        self.tiles = tiles.unwrap_or_default();
        (self.focus, self.sel) = (0, None);
        for w in windows {
            self.insert(w, aspect);
        }
        if let Some(i) = focused.and_then(|w| self.find(w)) {
            self.focus = i;
        }
    }
}

pub struct TileWm {
    theme: Theme,
    templates: Vec<Template>,
    outputs: Vec<Output>,
    shown: HashMap<OutputId, usize>,
    homes: Vec<Option<OutputId>>,
    spaces: Vec<Space>,
    fullscreen: Vec<Option<WindowId>>,
    titles: HashMap<WindowId, Rc<str>>,
    history: Vec<WindowId>,
    urgent: Vec<WindowId>,
    active: usize,
    warps: u64,
}

impl TileWm {
    pub fn new(theme: Theme, templates: Vec<Template>) -> Self {
        Self {
            theme,
            templates,
            outputs: vec![],
            shown: HashMap::new(),
            homes: vec![None; WORKSPACES],
            spaces: (0..WORKSPACES).map(|_| Space::default()).collect(),
            fullscreen: vec![None; WORKSPACES],
            titles: HashMap::new(),
            history: vec![],
            urgent: vec![],
            active: 1,
            warps: 0,
        }
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.fullscreen[self.active].or_else(|| self.spaces[self.active].focused())
    }

    pub fn tiles(&self) -> Vec<(Rect, Option<WindowId>)> {
        let usable = self.usable(self.active);
        self.spaces[self.active].tiles.iter().map(|t| (t.area.pixels(usable), t.window)).collect()
    }

    pub fn selection(&self) -> Option<Rect> {
        self.spaces[self.active].selection().map(|e| e.line(self.usable(self.active)))
    }

    pub fn warp_pointer(&mut self) {
        self.warps += 1;
    }

    pub fn editing(&self) -> bool {
        self.spaces[self.active].selection().is_some()
    }

    pub fn navigate(&mut self, dir: Dir) {
        let space = &mut self.spaces[self.active];
        if let Some(e) = space.selection() {
            if let Some(next) = space.next_edge(e, dir) {
                (space.sel, space.anchor) = (Some(next), (next.from, next.to));
            }
            return;
        }
        self.warp_pointer();
        match self.neighbor(dir) {
            Some(n) => {
                self.spaces[self.active].focus = n;
                self.note_focus();
            }
            None => self.focus_output(dir),
        }
    }

    fn neighbor(&self, dir: Dir) -> Option<usize> {
        let space = &self.spaces[self.active];
        space.neighbor(space.focus, dir).filter(|_| self.fullscreen[self.active].is_none())
    }

    pub fn rearrange(&mut self, dir: Dir, step: i32) {
        let usable = self.usable(self.active);
        let space = &mut self.spaces[self.active];
        let Some(e) = space.selection() else { return self.move_window(dir) };
        let (vertical, forward) = axis(dir);
        let length = if vertical { usable.w } else { usable.h };
        let e = match vertical == e.vertical {
            true if length > 0 => {
                let step = (i64::from(step) * i64::from(SIZE) / i64::from(length)) as i32;
                space.push(e, if forward { step } else { -step })
            }
            true => e,
            false => space.resize_selection(e, forward),
        };
        space.sel = Some(e);
    }

    pub fn switch(&mut self, dir: Dir) {
        let space = &mut self.spaces[self.active];
        let Some(e) = space.selection() else {
            let sel =
                space.side(space.focus, dir).map(|e| space.piece(e)).filter(|_| self.fullscreen[self.active].is_none());
            (space.sel, space.anchor) = (sel, sel.map_or((0, 0), |e| (e.from, e.to)));
            return;
        };
        if let Some(i) = space.beside(e, dir) {
            (space.focus, space.sel) = (i, None);
            self.warp_pointer();
            self.note_focus();
        }
    }

    pub fn rotate(&mut self) {
        let space = &mut self.spaces[self.active];
        if let Some(e) = space.selection().and_then(|e| space.rotate(e)) {
            (space.sel, space.anchor) = (Some(e), (e.from, e.to));
        }
    }

    fn move_window(&mut self, dir: Dir) {
        self.warp_pointer();
        let Some(n) = self.neighbor(dir) else { return self.move_to_output(dir) };
        let space = &mut self.spaces[self.active];
        let i = space.focus;
        let Some(w) = space.focused() else { return };
        space.tiles[i].window = space.tiles[n].window.replace(w);
        space.focus = n;
        if space.tiles[i].window.is_none() && !space.tiles[i].keep {
            space.collapse(i);
        }
    }

    pub fn next_template(&mut self) {
        let aspect = self.aspect(self.active);
        let space = &mut self.spaces[self.active];
        space.template = (space.template + 1) % (self.templates.len() + 1);
        space.apply(space.template.checked_sub(1).and_then(|i| self.templates.get(i)), aspect);
        self.note_focus();
    }

    pub fn show(&mut self, workspace: usize) {
        self.warp_pointer();
        self.show_workspace(workspace);
    }

    fn show_workspace(&mut self, workspace: usize) {
        if self.output_showing(workspace).is_none() {
            let home = self.homes[workspace].filter(|&o| self.output(o).is_some());
            if let Some(output) = home.or_else(|| self.focused_output()) {
                self.shown.insert(output, workspace);
                self.homes[workspace] = Some(output);
            }
        }
        self.spaces[self.active].sel = None;
        self.active = workspace;
        self.note_focus();
    }

    pub fn focus_output(&mut self, dir: Dir) {
        self.warp_pointer();
        if let Some(o) = self.output_towards(dir) {
            self.activate_output(o);
        }
    }

    pub fn activate_output(&mut self, o: OutputId) {
        if let Some(&workspace) = self.shown.get(&o) {
            self.active = workspace;
            self.note_focus();
        }
    }

    pub fn move_to_output(&mut self, dir: Dir) {
        self.warp_pointer();
        let target = self.output_towards(dir).and_then(|o| self.shown.get(&o).copied());
        if let (Some(w), Some(workspace)) = (self.focused(), target) {
            self.remove(w);
            self.insert(workspace, w);
            self.active = workspace;
        }
    }

    pub fn move_to(&mut self, workspace: usize) {
        self.warp_pointer();
        if let Some(w) = self.focused().filter(|_| workspace != self.active && workspace < WORKSPACES) {
            self.remove(w);
            self.insert(workspace, w);
        }
    }

    pub fn toggle_fullscreen(&mut self) {
        if self.fullscreen[self.active].take().is_none() {
            self.fullscreen[self.active] = self.focused();
        }
    }

    pub fn focus_previous(&mut self) {
        self.warp_pointer();
        if let Some(&w) = self.history.iter().rev().nth(1) {
            self.focus_window(w);
        }
    }

    fn output(&self, id: OutputId) -> Option<&Output> {
        self.outputs.iter().find(|o| o.id == id)
    }

    fn output_showing(&self, workspace: usize) -> Option<OutputId> {
        self.shown.iter().find(|(_, w)| **w == workspace).map(|(o, _)| *o)
    }

    fn focused_output(&self) -> Option<OutputId> {
        self.output_showing(self.active).or_else(|| self.outputs.first().map(|o| o.id))
    }

    fn output_towards(&self, dir: Dir) -> Option<OutputId> {
        let from = self.output(self.focused_output()?)?.full;
        wm::neighbor(from, dir, self.outputs.iter().map(|o| (o.id, o.full)))
    }

    fn usable(&self, workspace: usize) -> Rect {
        self.output_showing(workspace).and_then(|o| self.output(o)).map_or_else(Rect::default, |o| o.usable)
    }

    fn aspect(&self, workspace: usize) -> (i64, i64) {
        let r = self.usable(workspace);
        if r.is_empty() { (1, 1) } else { (r.w.into(), r.h.into()) }
    }

    fn assign_outputs(&mut self) {
        let present = |o: &OutputId, outputs: &[Output]| outputs.iter().any(|x| x.id == *o);
        self.shown.retain(|o, _| present(o, &self.outputs));
        for home in &mut self.homes {
            *home = home.filter(|o| present(o, &self.outputs));
        }
        for output in self.outputs.clone() {
            for &workspace in &output.workspaces {
                if let Some(home) = self.homes.get_mut(workspace) {
                    home.get_or_insert(output.id);
                }
            }
            if self.shown.contains_key(&output.id) {
                continue;
            }
            let free = |w: &usize| !self.shown.values().any(|s| s == w);
            let configured = output.workspaces.iter().copied().filter(|w| *w < WORKSPACES).find(free);
            let homed = (0..WORKSPACES).filter(free).find(|&w| self.homes[w] == Some(output.id));
            let order = || [self.active].into_iter().chain(1..WORKSPACES).chain([0]).filter(free);
            let orphan = order().find(|&w| self.homes[w].is_none() && self.spaces[w].has_windows());
            let empty = order().find(|&w| !self.spaces[w].has_windows());
            if let Some(workspace) = configured.or(homed).or(orphan).or(empty) {
                self.shown.insert(output.id, workspace);
                self.homes[workspace] = Some(output.id);
            }
        }
        if self.output_showing(self.active).is_none()
            && let Some(&workspace) = self.outputs.first().and_then(|o| self.shown.get(&o.id))
        {
            self.active = workspace;
        }
    }

    fn insert(&mut self, workspace: usize, w: WindowId) {
        let aspect = self.aspect(workspace);
        self.spaces[workspace].insert(w, aspect);
        self.note_focus();
    }

    fn remove(&mut self, w: WindowId) {
        self.history.retain(|&h| h != w);
        self.fullscreen.iter_mut().filter(|f| **f == Some(w)).for_each(|f| *f = None);
        self.spaces.iter_mut().any(|s| s.remove(w));
    }

    fn focus_window(&mut self, w: WindowId) {
        let found = self.spaces.iter_mut().enumerate().find_map(|(i, s)| Some((i, s.find(w)?)));
        if let Some((workspace, tile)) = found {
            (self.spaces[workspace].focus, self.spaces[workspace].sel) = (tile, None);
            self.show_workspace(workspace);
        }
    }

    fn note_focus(&mut self) {
        if let Some(w) = self.focused() {
            self.history.retain(|&h| h != w);
            self.history.push(w);
            self.urgent.retain(|&u| u != w);
        }
    }

    fn workspace_of(&self, w: WindowId) -> Option<usize> {
        self.spaces.iter().position(|s| s.find(w).is_some())
    }

    fn empty(&self, workspace: usize) -> bool {
        !self.spaces[workspace].has_windows() && self.fullscreen[workspace].is_none()
    }

    fn frame(&self, r: Rect, color: u32, out: &mut Arrangement) {
        out.decorations.extend(wm::edges(r, self.theme.border_width).map(|edge| Deco::Fill(edge, color)));
    }

    fn place(&self, workspace: usize, usable: Rect, out: &mut Arrangement) {
        let (t, space, active) = (&self.theme, &self.spaces[workspace], workspace == self.active);
        for (i, tile) in space.tiles.iter().enumerate() {
            let r = tile.area.pixels(usable);
            let Some(window) = tile.window else {
                if active && i == space.focus {
                    self.frame(r, t.border_focused, out);
                }
                continue;
            };
            let activated = out.focus == Some(window);
            self.frame(r, if activated { t.border_focused } else { t.border }, out);
            let mut inner = r.inset(t.border_width);
            if t.show_titles {
                let (fg, bg) =
                    if activated { (t.title_text_focused, t.title_focused) } else { (t.title_text, t.title) };
                let text = self.titles.get(&window).cloned().unwrap_or_else(|| "".into());
                let rect = Rect { h: t.title_height, ..inner };
                out.decorations.push(Deco::Text { rect, text, font: t.font.clone(), fg, bg });
                inner = Rect { y: inner.y + t.title_height, h: inner.h - t.title_height, ..inner };
            }
            let rect = Rect { w: inner.w.max(1), h: inner.h.max(1), ..inner };
            out.windows.push(Placed { window, rect, activated, fullscreen: false });
        }
        if let Some(e) = space.selection().filter(|_| active) {
            let (line, width) = (e.line(usable), (2 * t.border_width).max(4));
            let rect = match e.vertical {
                true => Rect { x: line.x - width / 2, w: width, ..line },
                false => Rect { y: line.y - width / 2, h: width, ..line },
            };
            out.overlay.push(Deco::Fill(rect, t.selection));
        }
    }

    fn pointer_rect(&self) -> Option<Rect> {
        let output = self.output(self.output_showing(self.active)?)?;
        if self.fullscreen[self.active].is_some() {
            return Some(output.full);
        }
        let space = &self.spaces[self.active];
        Some(space.tiles.get(space.focus).map_or(output.usable, |t| t.area.pixels(output.usable)))
    }
}

impl WindowManager for TileWm {
    fn outputs_changed(&mut self, outputs: &[Output]) {
        self.outputs = outputs.to_vec();
        self.assign_outputs();
    }

    fn window_added(&mut self, w: WindowId, info: &WindowInfo) {
        self.titles.insert(w, info.title.as_str().into());
        self.spaces[self.active].sel = None;
        self.insert(self.active, w);
    }

    fn window_changed(&mut self, w: WindowId, info: &WindowInfo) -> bool {
        let changed = self.titles.get(&w).is_none_or(|t| **t != *info.title);
        if changed {
            self.titles.insert(w, info.title.as_str().into());
        }
        changed
    }

    fn window_removed(&mut self, w: WindowId) {
        self.titles.remove(&w);
        self.urgent.retain(|&u| u != w);
        self.remove(w);
    }

    fn focus(&mut self, w: WindowId, cause: Cause) {
        let visible = self.workspace_of(w).is_some_and(|i| self.output_showing(i).is_some());
        match cause {
            Cause::Pointer | Cause::Keyboard | Cause::User => self.focus_window(w),
            Cause::Activation if visible => self.focus_window(w),
            _ if self.focused() != Some(w) && !self.urgent.contains(&w) => self.urgent.push(w),
            _ => {}
        }
    }

    fn fullscreen(&mut self, w: WindowId, on: bool, output: Option<OutputId>) {
        let Some(mut i) = self.workspace_of(w) else { return };
        let target = output.and_then(|o| self.shown.get(&o).copied()).filter(|&t| on && t != i);
        if let Some(target) = target {
            let focused = self.focused() == Some(w);
            self.remove(w);
            self.insert(target, w);
            if focused {
                self.active = target;
            }
            i = target;
        }
        if on {
            self.fullscreen[i] = Some(w);
            if i == self.active {
                self.spaces[i].focus = self.spaces[i].find(w).unwrap_or(self.spaces[i].focus);
                self.note_focus();
            }
        } else if self.fullscreen[i] == Some(w) {
            self.fullscreen[i] = None;
        }
    }

    fn pointer(&mut self, at: Hit, _: &mut Cx) -> bool {
        match at {
            Hit::Window(w) if self.focused() != Some(w) => self.focus_window(w),
            Hit::Output(o)
                if self.focused_output() != Some(o) && self.shown.get(&o).is_some_and(|&w| self.empty(w)) =>
            {
                self.activate_output(o)
            }
            _ => return false,
        }
        true
    }

    fn button(&mut self, at: Hit, _: u32, pressed: bool, cx: &mut Cx) -> bool {
        if pressed && let Hit::Window(_) = at {
            self.pointer(at, cx);
        }
        false
    }

    fn workspaces(&self) -> Vec<WorkspaceInfo> {
        let shown = |i: usize| self.output_showing(i).is_some();
        let output = |i: usize| self.output_showing(i).or(self.homes[i]).or_else(|| self.focused_output());
        let urgent = |i: usize| self.urgent.iter().any(|&w| self.spaces[i].find(w).is_some());
        let workspace =
            |i: usize| WorkspaceInfo { name: i.to_string(), output: output(i), active: shown(i), urgent: urgent(i) };
        (1..WORKSPACES).chain([0]).filter(|&i| shown(i) || self.spaces[i].has_windows()).map(workspace).collect()
    }

    fn activate_workspace(&mut self, name: &str) {
        if let Some(i) = name.parse().ok().filter(|&i: &usize| i < WORKSPACES) {
            self.show_workspace(i);
        }
    }

    fn arrange(&self, out: &mut Arrangement) {
        out.background = self.theme.background;
        out.focus = self.focused();
        for output in &self.outputs {
            let Some(&workspace) = self.shown.get(&output.id) else { continue };
            match self.fullscreen[workspace] {
                Some(window) => {
                    let activated = out.focus == Some(window);
                    out.windows.push(Placed { window, rect: output.full, activated, fullscreen: true })
                }
                None => self.place(workspace, output.usable, out),
            }
        }
        out.pointer = self.pointer_rect();
        out.warps = self.warps;
    }
}
