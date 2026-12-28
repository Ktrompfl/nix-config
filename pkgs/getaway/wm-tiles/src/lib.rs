#![forbid(unsafe_code)]

use geom::Rect;
use std::collections::HashMap;
use wm::{
    Arrangement, Cause, Deco, Dir, Hit, Mods, Output, OutputId, Pick, Picked, Placed, Request, SHIFT, Theme, WindowId,
    WindowInfo, WindowManager, WorkspaceInfo,
};

const SIZE: i32 = 1 << 20;
const MIN: i32 = SIZE / 20;
const GRAB: i32 = 8;
const SNAP: i32 = 12;
const CLICK: i32 = 4;
const BTN_LEFT: u32 = 0x110;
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

fn unscale(px: i32, origin: i32, len: i32) -> i32 {
    let len = i64::from(len.max(1));
    ((i64::from(px - origin) * i64::from(SIZE) + len / 2) / len) as i32
}

fn span((ax, ay): (i32, i32), (bx, by): (i32, i32)) -> Rect {
    Rect::new(ax.min(bx), ay.min(by), (ax - bx).abs(), (ay - by).abs())
}

fn lerp(v: i32, (a, b): (i32, i32), (c, d): (i32, i32)) -> i32 {
    c + (i64::from(v - a) * i64::from(d - c) / i64::from((b - a).max(1))) as i32
}

fn distance((ax, ay): (i64, i64), (bx, by): (i64, i64)) -> i64 {
    (ax - bx).pow(2) + (ay - by).pow(2)
}

fn opposite(dir: Dir) -> Dir {
    match dir {
        Dir::Left => Dir::Right,
        Dir::Right => Dir::Left,
        Dir::Up => Dir::Down,
        Dir::Down => Dir::Up,
    }
}

fn distance_to((px, py): (i32, i32), r: Rect) -> i64 {
    let dx = i64::from((r.x - px).max(px - r.right()).max(0));
    let dy = i64::from((r.y - py).max(py - r.bottom()).max(0));
    dx * dx + dy * dy
}

fn entry((px, py): (i32, i32), dir: Dir, r: Rect) -> (i32, i32) {
    let (x, y) = (px.clamp(r.x, r.right()), py.clamp(r.y, r.bottom()));
    match dir {
        Dir::Left => (r.right(), y),
        Dir::Right => (r.x, y),
        Dir::Up => (x, r.bottom()),
        Dir::Down => (x, r.y),
    }
}

fn towards(vertical: bool, forward: bool) -> Dir {
    match (vertical, forward) {
        (true, false) => Dir::Left,
        (true, true) => Dir::Right,
        (false, false) => Dir::Up,
        (false, true) => Dir::Down,
    }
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

    fn point(self, along: i32, r: Rect) -> (i32, i32) {
        match self.vertical {
            true => (scale(self.at, r.x, r.w), scale(along, r.y, r.h)),
            false => (scale(along, r.x, r.w), scale(self.at, r.y, r.h)),
        }
    }

    fn contains(self, o: Edge) -> bool {
        self.vertical == o.vertical && self.at == o.at && self.from <= o.from && o.to <= self.to
    }

    fn mid(self) -> Rect {
        let m = self.from + (self.to - self.from) / 2;
        if self.vertical { Rect::new(self.at, m, 0, 0) } else { Rect::new(m, self.at, 0, 0) }
    }
}

#[derive(Clone, Debug)]
struct Tile {
    area: Area,
    window: Option<WindowId>,
}

#[derive(Default)]
struct Space {
    tiles: Vec<Tile>,
    focus: usize,
    sel: Option<Edge>,
    anchor: (i32, i32),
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
        if self.tiles.is_empty() {
            self.tiles.push(Tile { area: Area::FULL, window: None });
            return 0;
        }
        let cut = |area: Area| {
            let [x0, x1, y0, y1] = area.0;
            let vertical = i64::from(x1 - x0) * w >= i64::from(y1 - y0) * h;
            (vertical, area.axes(vertical))
        };
        let splittable = |i: &usize| self.tiles.get(*i).map(|t| cut(t.area).1).is_some_and(|a| a[1] - a[0] >= 2 * MIN);
        let largest = || (0..self.tiles.len()).max_by_key(|&i| (self.tiles[i].area.size(), std::cmp::Reverse(i)));
        let i = Some(self.focus).filter(splittable).or_else(largest).unwrap_or(0);
        let (vertical, [a0, a1, b0, b1]) = cut(self.tiles[i].area);
        let mid = a0 + (a1 - a0) / 2;
        self.tiles[i].area = Area::from_axes([a0, mid, b0, b1], vertical);
        self.tiles.push(Tile { area: Area::from_axes([mid, a1, b0, b1], vertical), window: None });
        self.tiles.len() - 1
    }

    fn remove(&mut self, w: WindowId, rank: &impl Fn(Option<WindowId>) -> usize) -> bool {
        let Some(i) = self.find(w) else { return false };
        self.tiles[i].window = None;
        self.collapse(i, rank);
        if self.tiles.iter().all(|t| t.window.is_none()) {
            self.tiles.clear();
            self.focus = 0;
        }
        true
    }

    fn collapse(&mut self, i: usize, rank: &impl Fn(Option<WindowId>) -> usize) {
        let recency = |takers: &[usize]| takers.iter().map(|&j| rank(self.tiles[j].window)).min();
        let takers = DIRS.into_iter().filter_map(|dir| {
            let e = self.side(i, dir)?;
            let (before, after) = self.touching(e);
            let takers = if axis(dir).1 { after } else { before };
            let inside = takers.iter().all(|&j| self.within(j, e));
            inside.then_some((takers.len(), recency(&takers), dir, takers))
        });
        let Some((.., dir, takers)) = takers.min_by_key(|t| (t.0, t.1)) else { return };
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
        let taker = takers
            .into_iter()
            .min_by_key(|&j| (rank(self.tiles[j].window), distance(self.tiles[j].area.center(), center)))
            .unwrap();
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

    fn step(&self, e: Edge, b: i32, forward: bool) -> Option<i32> {
        if self.ends(e, b, forward) {
            return None;
        }
        let along = self.axes(e.vertical).filter(|a| a[0] == e.at || a[1] == e.at);
        match forward {
            true => along.filter(|a| a[2] <= b && b < a[3]).map(|a| a[3]).min(),
            false => along.filter(|a| a[2] < b && b <= a[3]).map(|a| a[2]).max(),
        }
    }

    fn extend(&self, e: Edge, forward: bool) -> Edge {
        let b = if forward { e.to } else { e.from };
        match self.step(e, b, forward) {
            Some(n) if forward => Edge { to: n, ..e },
            Some(n) => Edge { from: n, ..e },
            None => e,
        }
    }

    fn covers(&self, side: &[usize], e: Edge) -> bool {
        let length: i32 = side.iter().map(|&i| self.tiles[i].area.axes(e.vertical)).map(|a| a[3] - a[2]).sum();
        !side.is_empty() && side.iter().all(|&i| self.within(i, e)) && length == e.to - e.from
    }

    fn smooth(&self, e: Edge) -> bool {
        let (before, after) = self.touching(e);
        e.from < e.to && self.covers(&before, e) && self.covers(&after, e)
    }

    fn through(&self, e: Edge, forward: bool) -> Option<usize> {
        let (before, after) = self.touching(e);
        let (far, near) = if forward { (after, before) } else { (before, after) };
        let [x] = far[..] else { return None };
        let [_, _, q0, q1] = self.tiles[x].area.axes(e.vertical);
        let flush = (q0 == e.from) != (q1 == e.to);
        (e.from < e.to && flush && q0 <= e.from && e.to <= q1 && self.covers(&near, e)).then_some(x)
    }

    fn selectable(&self, e: Edge) -> bool {
        self.smooth(e) || self.through(e, false).is_some() || self.through(e, true).is_some()
    }

    fn widen(&self, mut e: Edge) -> Option<Edge> {
        loop {
            if self.selectable(e) {
                return Some(e);
            }
            let wider = self.extend(self.extend(e, false), true);
            if wider == e {
                return None;
            }
            e = wider;
        }
    }

    fn selection(&self) -> Option<Edge> {
        self.sel.filter(|&e| self.selectable(e))
    }

    fn push_through(&mut self, e: Edge, forward: bool) -> Option<Edge> {
        let x = self.through(e, forward)?;
        let (before, after) = self.touching(e);
        let near = if forward { before } else { after };
        let [p0, p1, q0, q1] = self.tiles[x].area.axes(e.vertical);
        let far = if forward { p1 } else { p0 };
        for i in near {
            let mut a = self.tiles[i].area.axes(e.vertical);
            a[usize::from(forward)] = far;
            self.tiles[i].area = Area::from_axes(a, e.vertical);
        }
        let (q0, q1) = if q0 == e.from { (e.to, q1) } else { (q0, e.from) };
        self.tiles[x].area = Area::from_axes([p0, p1, q0, q1], e.vertical);
        let moved = Edge { at: far, ..e };
        let rest = self.side(x, towards(e.vertical, !forward));
        Some(moved).filter(|&m| self.selectable(m)).or_else(|| rest.and_then(|r| self.widen(r))).or(Some(moved))
    }

    fn next_edge(&self, e: Edge, dir: Dir) -> Option<Edge> {
        let (vertical, forward) = axis(dir);
        if vertical != e.vertical {
            let mut b = if forward { e.to } else { e.from };
            while let Some(n) = self.step(e, b, forward) {
                let s = if forward { Edge { from: b, to: n, ..e } } else { Edge { from: n, to: b, ..e } };
                if self.selectable(s) {
                    return Some(s);
                }
                b = n;
            }
            let around = Edge { vertical: !e.vertical, at: b, from: e.at, to: e.at };
            return self.widen(self.extend(self.extend(around, false), true));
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

    fn end_stretch(&self, e: Edge, forward: bool) -> Edge {
        match forward {
            true => Edge { to: self.extend(Edge { to: e.from, ..e }, true).to.min(e.to), ..e },
            false => Edge { from: self.extend(Edge { from: e.to, ..e }, false).from.max(e.from), ..e },
        }
    }

    fn resize_selection(&mut self, e: Edge, forward: bool) -> Edge {
        let anchor = self.anchor;
        let mut current = e;
        for _ in 0..=self.tiles.len() {
            let r = self.resize_once(current, forward);
            if r == current {
                break;
            }
            if self.selectable(r) {
                return r;
            }
            current = r;
        }
        self.anchor = anchor;
        e
    }

    fn resize_once(&mut self, e: Edge, forward: bool) -> Edge {
        let inside = e.from <= self.anchor.0 && self.anchor.1 <= e.to;
        let (a0, a1) = if inside { self.anchor } else { (e.from, e.to) };
        let shrink = |e: Edge| match forward {
            true => Edge { from: self.end_stretch(e, true).to, ..e },
            false => Edge { to: self.end_stretch(e, false).from, ..e },
        };
        let past_other_end = if forward { e.from < a0 } else { e.to > a1 };
        let grown = self.extend(e, forward);
        let r = if past_other_end || grown == e { shrink(e) } else { grown };
        let r = if r.from < r.to { r } else { e };
        self.anchor = match r.from <= a0 && a1 <= r.to {
            true => (a0, a1),
            false => {
                let s = self.end_stretch(r, !forward);
                (s.from, s.to)
            }
        };
        r
    }

    fn beyond(&self, e: Edge, forward: bool) -> Option<usize> {
        let b = if forward { e.to } else { e.from };
        let center = self.tiles.get(self.focus).map(|t| t.area.center());
        let candidates = self.tiles.iter().enumerate().filter(|(_, t)| {
            let [a0, a1, b0, b1] = t.area.axes(e.vertical);
            a0 <= e.at && e.at <= a1 && if forward { b0 == b } else { b1 == b }
        });
        candidates.min_by_key(|(_, t)| center.map_or(0, |c| distance(t.area.center(), c))).map(|(i, _)| i)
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
            let Some(p) = self.widen(e) else { continue };
            if !pieces.contains(&p) {
                pieces.push(p);
            }
        }
        pieces
    }

    fn whole(&self, e: Edge) -> Edge {
        let mut line = e;
        loop {
            let longer = self.extend(self.extend(line, false), true);
            if longer == line {
                break;
            }
            line = longer;
        }
        if self.selectable(line) { line } else { e }
    }

    fn range(&self, e: Edge) -> (i32, i32) {
        let (before, after) = self.touching(e);
        let ax = |i: usize| self.tiles[i].area.axes(e.vertical);
        let lo = before.iter().map(|&i| ax(i)[0] + MIN).max().unwrap_or(e.at);
        let hi = after.iter().map(|&i| ax(i)[1] - MIN).min().unwrap_or(e.at);
        (lo.min(e.at), hi.max(e.at))
    }

    fn snaps(&self, e: Edge) -> Vec<i32> {
        let (before, after) = self.touching(e);
        let ax = |i: usize| self.tiles[i].area.axes(e.vertical);
        let ends: Vec<i32> = after.iter().map(|&i| ax(i)[1]).chain([SIZE]).collect();
        let starts = before.iter().map(|&i| ax(i)[0]).chain([0]);
        let mut snaps: Vec<i32> = starts.flat_map(|s| ends.iter().map(move |&t| s + (t - s) / 2)).collect();
        snaps.extend([SIZE / 3, SIZE - SIZE / 3]);
        snaps.extend(self.axes(e.vertical).flat_map(|a| [a[0], a[1]]));
        let (lo, hi) = self.range(e);
        snaps.retain(|&v| lo <= v && v <= hi);
        snaps.sort_unstable();
        snaps.dedup();
        snaps
    }

    fn push(&mut self, e: Edge, delta: i32) -> Edge {
        let (lo, hi) = self.range(e);
        let d = (e.at + delta).clamp(lo, hi) - e.at;
        let (before, after) = self.touching(e);
        for (side, end) in [(before, 1), (after, 0)] {
            for i in side {
                let mut a = self.tiles[i].area.axes(e.vertical);
                a[end] += d;
                self.tiles[i].area = Area::from_axes(a, e.vertical);
            }
        }
        Edge { at: e.at + d, ..e }
    }

    fn block(&self, e: Edge) -> Option<Block> {
        let (before, after) = self.touching(e);
        let ax = |i: usize| self.tiles[i].area.axes(e.vertical);
        let (a0, a1) = (before.iter().map(|&i| ax(i)[0]).min()?, after.iter().map(|&i| ax(i)[1]).max()?);
        let total: i64 = before.iter().chain(&after).map(|&i| self.tiles[i].area.size()).sum();
        (total == i64::from(a1 - a0) * i64::from(e.to - e.from)).then_some((before, after, (a0, a1)))
    }

    fn place_side(&mut self, side: &[usize], vertical: bool, from: [(i32, i32); 2], to: [(i32, i32); 2]) {
        for &i in side {
            let [p0, p1, q0, q1] = self.tiles[i].area.axes(vertical);
            let (p, q) = (|v| lerp(v, from[0], to[0]), |v| lerp(v, from[1], to[1]));
            self.tiles[i].area = Area::from_axes([p(p0), p(p1), q(q0), q(q1)], vertical);
        }
    }

    fn rotate(&mut self, e: Edge, clockwise: bool) -> Option<Edge> {
        let (before, after, (a0, a1)) = self.block(e)?;
        let swap = clockwise != e.vertical;
        let first = if swap { a1 - e.at + a0 } else { e.at };
        let cut = lerp(first, (a0, a1), (e.from, e.to));
        let (b, a) = match swap {
            false => ((e.from, cut), (cut, e.to)),
            true => ((cut, e.to), (e.from, cut)),
        };
        let along = (e.from, e.to);
        self.place_side(&before, e.vertical, [(a0, e.at), along], [(a0, a1), b]);
        self.place_side(&after, e.vertical, [(e.at, a1), along], [(a0, a1), a]);
        Some(Edge { vertical: !e.vertical, at: cut, from: a0, to: a1 })
    }

    fn flip(&mut self, e: Edge) -> Option<Edge> {
        let (before, after, (a0, a1)) = self.block(e)?;
        let at = a0 + a1 - e.at;
        let along = (e.from, e.to);
        self.place_side(&before, e.vertical, [(a0, e.at), along], [(at, a1), along]);
        self.place_side(&after, e.vertical, [(e.at, a1), along], [(a0, at), along]);
        Some(Edge { at, ..e })
    }
}

type Block = (Vec<usize>, Vec<usize>, (i32, i32));

fn recency(history: &[WindowId], w: Option<WindowId>) -> usize {
    w.and_then(|w| history.iter().rev().position(|&h| h == w)).unwrap_or(usize::MAX)
}

type Selected = (usize, Edge);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag {
    Edge { workspace: usize, edge: Edge, grab: i32, at: i32 },
    Tile { window: WindowId, over: Hit },
    Region { from: (i32, i32), to: (i32, i32) },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picking {
    Window,
    Workspace,
    Output,
    Point,
}

pub struct TileWm {
    theme: Theme,
    outputs: Vec<Output>,
    shown: HashMap<OutputId, usize>,
    homes: Vec<Option<OutputId>>,
    spaces: Vec<Space>,
    fullscreen: Vec<Option<WindowId>>,
    history: Vec<WindowId>,
    urgent: Vec<WindowId>,
    dialogs: HashMap<WindowId, (WindowId, bool)>,
    picking: Option<Picking>,
    pick_region: bool,
    drag: Option<Drag>,
    at: (i32, i32),
    mods: Mods,
    hovered: bool,
    active: usize,
    last: Option<usize>,
    warps: u64,
    modifier: Mods,
    held: bool,
    back: Option<(Dir, Selected, Selected)>,
}

impl TileWm {
    pub fn new(theme: Theme, modifier: Mods) -> Self {
        Self {
            theme,
            outputs: vec![],
            shown: HashMap::new(),
            homes: vec![None; WORKSPACES],
            spaces: (0..WORKSPACES).map(|_| Space::default()).collect(),
            fullscreen: vec![None; WORKSPACES],
            history: vec![],
            urgent: vec![],
            dialogs: HashMap::new(),
            picking: None,
            pick_region: false,
            drag: None,
            at: (0, 0),
            mods: 0,
            hovered: false,
            active: 1,
            last: None,
            warps: 0,
            back: None,
            modifier,
            held: false,
        }
    }

    pub fn configure(&mut self, theme: Theme, modifier: Mods) {
        (self.theme, self.modifier) = (theme, modifier);
        self.modifiers(self.mods);
    }

    pub fn focused(&self) -> Option<WindowId> {
        let editing = self.spaces[self.active].selection().is_some();
        self.fullscreen[self.active].or_else(|| self.spaces[self.active].focused()).filter(|_| !editing)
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

    pub fn picking(&self) -> bool {
        self.picking.is_some()
    }

    pub fn pick_toggle(&mut self, forward: bool) {
        const ORDER: [Picking; 3] = [Picking::Window, Picking::Workspace, Picking::Output];
        let step = if forward { 1 } else { ORDER.len() - 1 };
        let next = |p| match ORDER.iter().position(|&o| o == p) {
            Some(i) => ORDER[(i + step) % ORDER.len()],
            None => p,
        };
        self.picking = self.picking.map(next);
    }

    pub fn pick_target(&self) -> Option<Picked> {
        match self.picking? {
            Picking::Window => self.focused().map(Picked::Window),
            Picking::Workspace => Some(self.focused_workspace()),
            Picking::Output => self.focused_output().map(Picked::Output),
            Picking::Point => Some(Picked::Point),
        }
    }

    pub fn navigate(&mut self, dir: Dir) {
        if matches!(self.picking, Some(Picking::Workspace | Picking::Output)) {
            return self.focus_output(dir, self.exit_point(dir));
        }
        if let Some(e) = self.spaces[self.active].selection() {
            return self.navigate_edges(e, dir);
        }
        self.warp_pointer();
        match self.neighbor(dir) {
            Some(n) => {
                self.spaces[self.active].focus = n;
                self.note_focus();
            }
            None => self.focus_output(dir, self.exit_point(dir)),
        }
    }

    fn navigate_edges(&mut self, e: Edge, dir: Dir) {
        let here = (self.active, e);
        let back = self.back.and_then(|(d, from, to)| (d == opposite(dir) && to == here).then_some(from));
        let back = back.filter(|&(w, edge)| self.output_showing(w).is_some() && self.spaces[w].selectable(edge));
        let next = back.or_else(|| match self.spaces[self.active].next_edge(e, dir) {
            Some(next) => Some((self.active, next)),
            None => {
                let usable = self.usable(self.active);
                let (vertical, forward) = axis(dir);
                let along = if vertical == e.vertical {
                    e.from + (e.to - e.from) / 2
                } else if forward {
                    e.to
                } else {
                    e.from
                };
                self.edge_on_output(dir, e.point(along, usable), e.vertical)
            }
        });
        if let Some(next) = next {
            self.select(next);
            self.back = Some((dir, here, next));
        }
    }

    fn edge_on_output(&self, dir: Dir, from: (i32, i32), vertical: bool) -> Option<(usize, Edge)> {
        let workspace = *self.shown.get(&self.output_towards(dir)?)?;
        let usable = self.usable(workspace);
        let at = entry(from, dir, usable);
        let pieces = self.spaces[workspace].pieces().into_iter().filter(|_| self.fullscreen[workspace].is_none());
        let next = pieces.min_by_key(|p| (p.vertical != vertical, distance_to(at, p.line(usable))))?;
        Some((workspace, next))
    }

    fn select(&mut self, (workspace, e): (usize, Edge)) {
        self.set_active(workspace);
        let space = &mut self.spaces[workspace];
        (space.sel, space.anchor) = (Some(e), (e.from, e.to));
        self.hovered = false;
        self.warp_pointer();
    }

    fn set_active(&mut self, workspace: usize) {
        if workspace != self.active {
            self.spaces[self.active].sel = None;
            self.last = Some(std::mem::replace(&mut self.active, workspace));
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
            true if length > 0 && space.smooth(e) => {
                let step = (i64::from(step) * i64::from(SIZE) / i64::from(length)) as i32;
                let target = if forward { e.at + step } else { e.at - step };
                let px = |v: i32| scale(v, 0, length);
                let ahead = |&v: &i32| {
                    px(v) != px(e.at) && if forward { e.at < v && v <= target } else { target <= v && v < e.at }
                };
                let snaps = space.snaps(e).into_iter().filter(ahead);
                let stop = if forward { snaps.min() } else { snaps.max() };
                space.push(e, stop.unwrap_or(target) - e.at)
            }
            true => match space.push_through(e, forward) {
                Some(moved) => {
                    space.anchor = (moved.from, moved.to);
                    moved
                }
                None => e,
            },
            false => space.resize_selection(e, forward),
        };
        space.sel = Some(e).filter(|&e| space.selectable(e));
        self.warp_pointer();
    }

    pub fn switch(&mut self, dir: Dir) {
        let (vertical, forward) = axis(dir);
        let space = &self.spaces[self.active];
        let Some(e) = space.selection() else {
            let fullscreen = self.fullscreen[self.active].is_some();
            let side = space.side(space.focus, dir).filter(|_| !fullscreen);
            let next = match side {
                Some(side) => space.widen(side).map(|e| (self.active, e)),
                None => self.edge_on_output(dir, self.exit_point(dir), vertical),
            };
            if let Some(next) = next {
                self.select(next);
            }
            return;
        };
        let target = match vertical == e.vertical {
            true => space.beside(e, dir),
            false => match space.beyond(e, forward) {
                Some(i) => Some(i),
                None => {
                    let end = e.point(if forward { e.to } else { e.from }, self.usable(self.active));
                    return self.focus_output(dir, end);
                }
            },
        };
        if let Some(i) = target {
            let space = &mut self.spaces[self.active];
            (space.focus, space.sel) = (i, None);
            self.warp_pointer();
            self.note_focus();
        }
    }

    pub fn rotate(&mut self, clockwise: bool) {
        self.edit(|space, e| space.rotate(e, clockwise));
    }

    pub fn flip(&mut self) {
        self.edit(Space::flip);
    }

    fn edit(&mut self, f: impl FnOnce(&mut Space, Edge) -> Option<Edge>) {
        let space = &mut self.spaces[self.active];
        if let Some(e) = space.selection().and_then(|e| f(space, e)) {
            (space.sel, space.anchor) = (Some(e), (e.from, e.to));
            self.warp_pointer();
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
        if space.tiles[i].window.is_none() {
            let history = &self.history;
            space.collapse(i, &|w| recency(history, w));
        }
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
        self.set_active(workspace);
        self.note_focus();
    }

    fn focus_output(&mut self, dir: Dir, from: (i32, i32)) {
        self.warp_pointer();
        let Some(o) = self.output_towards(dir) else { return };
        let Some(&workspace) = self.shown.get(&o) else { return };
        let usable = self.usable(workspace);
        let at = entry(from, dir, usable);
        let recency = |w: WindowId| self.history.iter().rev().position(|&h| h == w).unwrap_or(usize::MAX);
        let space = &self.spaces[workspace];
        let windows = space.tiles.iter().enumerate().filter_map(|(i, t)| Some((i, t.window?, t.area.pixels(usable))));
        let nearest = windows.min_by_key(|&(_, w, r)| (distance_to(at, r), recency(w))).map(|(i, ..)| i);
        if let Some(i) = nearest.filter(|_| self.fullscreen[workspace].is_none()) {
            self.spaces[workspace].focus = i;
        }
        self.activate_output(o);
    }

    fn exit_point(&self, dir: Dir) -> (i32, i32) {
        let usable = self.usable(self.active);
        let space = &self.spaces[self.active];
        let tile = space.tiles.get(space.focus).filter(|_| self.fullscreen[self.active].is_none());
        let r = tile.map_or(usable, |t| t.area.pixels(usable));
        let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
        match dir {
            Dir::Left => (r.x, y),
            Dir::Right => (r.right(), y),
            Dir::Up => (x, r.y),
            Dir::Down => (x, r.bottom()),
        }
    }

    pub fn activate_output(&mut self, o: OutputId) {
        if let Some(&workspace) = self.shown.get(&o) {
            self.set_active(workspace);
            self.note_focus();
        }
    }

    pub fn move_to_output(&mut self, dir: Dir) {
        self.warp_pointer();
        let target = self.output_towards(dir).and_then(|o| self.shown.get(&o).copied());
        if let (Some(w), Some(workspace)) = (self.focused(), target) {
            self.remove(w);
            self.insert(workspace, w);
            self.set_active(workspace);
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
        self.spaces[self.active].sel = None;
        if self.fullscreen[self.active].take().is_none() {
            self.fullscreen[self.active] = self.focused();
        }
    }

    pub fn cycle_workspaces(&mut self, forward: bool) {
        let output = self.focused_output();
        let home = |w: usize| self.homes[w].filter(|&o| self.output(o).is_some());
        let mut cycle: Vec<usize> = (0..WORKSPACES)
            .filter(|&w| w == self.active || (!self.empty(w) && home(w).is_none_or(|o| Some(o) == output)))
            .collect();
        cycle.sort_by_key(|&w| (w + WORKSPACES - 1) % WORKSPACES);
        let Some(i) = cycle.iter().position(|&w| w == self.active) else { return };
        let step = if forward { 1 } else { cycle.len() - 1 };
        self.show(cycle[(i + step) % cycle.len()]);
    }

    pub fn show_last(&mut self) {
        self.last.into_iter().for_each(|workspace| self.show(workspace));
    }

    pub fn focused_rect(&self) -> Option<Rect> {
        let full = self.output(self.output_showing(self.active)?)?.full;
        if self.fullscreen[self.active].is_some() {
            return Some(full);
        }
        let space = &self.spaces[self.active];
        space.focused().and_then(|_| space.tiles.get(space.focus)).map(|t| t.area.pixels(self.usable(self.active)))
    }

    pub fn screen(&self) -> Option<(Rect, Rect)> {
        let output = self.output(self.focused_output()?)?;
        Some((output.full, output.usable))
    }

    fn output(&self, id: OutputId) -> Option<&Output> {
        self.outputs.iter().find(|o| o.id == id)
    }

    fn output_showing(&self, workspace: usize) -> Option<OutputId> {
        self.shown.iter().find(|(_, w)| **w == workspace).map(|(o, _)| *o)
    }

    pub fn focused_workspace(&self) -> Picked {
        Picked::Workspace(self.active.to_string())
    }

    pub fn focused_output(&self) -> Option<OutputId> {
        self.output_showing(self.active).or_else(|| self.outputs.first().map(|o| o.id))
    }

    fn output_towards(&self, dir: Dir) -> Option<OutputId> {
        let from = self.output(self.focused_output()?)?.full;
        neighbor(from, dir, self.outputs.iter().map(|o| (o.id, o.full)))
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
        let history = &self.history;
        self.spaces.iter_mut().any(|s| s.remove(w, &|w| recency(history, w)));
    }

    fn focus_window(&mut self, w: WindowId) {
        let found = self.spaces.iter_mut().enumerate().find_map(|(i, s)| Some((i, s.find(w)?)));
        if let Some((workspace, tile)) = found {
            (self.spaces[workspace].focus, self.spaces[workspace].sel) = (tile, None);
            self.show_workspace(workspace);
        }
    }

    fn modal_child(&self, parent: WindowId) -> Option<WindowId> {
        let child = self.dialogs.iter().find(|(_, d)| **d == (parent, true)).map(|(&c, _)| c);
        child.filter(|&c| self.workspace_of(c).is_some())
    }

    fn note_focus(&mut self) {
        for _ in 0..self.dialogs.len() {
            let Some(dialog) = self.focused().and_then(|w| self.modal_child(w)) else { break };
            let space = &mut self.spaces[self.active];
            match space.find(dialog) {
                Some(tile) => space.focus = tile,
                None => return self.focus_window(dialog),
            }
        }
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

    fn separator(line: Rect, vertical: bool, width: i32) -> Rect {
        match vertical {
            true => Rect { x: line.x - width / 2, w: width, ..line },
            false => Rect { y: line.y - width / 2, h: width, ..line },
        }
    }

    fn highlight(&self) -> i32 {
        (2 * self.theme.border_width).max(4)
    }

    fn focus_frame(&self, out: &mut Arrangement) {
        let Some(output) = self.output_showing(self.active).and_then(|o| self.output(o)) else { return };
        let space = &self.spaces[self.active];
        let rect = match out.focus {
            Some(w) => out.windows.iter().find(|p| p.window == w).map(|p| p.rect),
            None if space.selection().is_none() => {
                Some(space.tiles.get(space.focus).map_or(output.usable, |t| t.area.pixels(output.usable)))
            }
            None => None,
        };
        let rect = match self.picking {
            Some(Picking::Workspace) => Some(output.usable),
            Some(Picking::Output) => Some(output.full),
            Some(Picking::Point) => None,
            _ => rect,
        };
        let rect = rect.filter(|_| !matches!(self.drag, Some(Drag::Region { .. })));
        if let Some(r) = rect.filter(|_| self.held || self.picking.is_some()) {
            let color = self.theme.border_focused;
            out.overlay.extend(edges(r, self.highlight()).map(|edge| Deco::Fill(edge, color)));
        }
    }

    fn place(&self, workspace: usize, usable: Rect, out: &mut Arrangement) {
        let (t, space, active) = (&self.theme, &self.spaces[workspace], workspace == self.active);
        for tile in &space.tiles {
            let r = tile.area.pixels(usable);
            let Some(window) = tile.window else { continue };
            let activated = out.focus == Some(window);
            let rect = Rect { w: r.w.max(1), h: r.h.max(1), ..r };
            out.windows.push(Placed { window, rect, activated, fullscreen: false });
        }
        let line = match self.drag {
            Some(Drag::Edge { workspace: w, edge, at, .. }) if w == workspace => Some(Edge { at, ..edge }),
            _ => space.selection().filter(|_| active),
        };
        if let Some(e) = line {
            let rect = Self::separator(e.line(usable), e.vertical, self.highlight());
            out.overlay.push(Deco::Fill(rect, t.selection));
        }
    }

    fn pointer_rect(&self) -> Option<Rect> {
        let output = self.output(self.output_showing(self.active)?)?;
        if self.fullscreen[self.active].is_some() {
            return Some(output.full);
        }
        let space = &self.spaces[self.active];
        if let Some(e) = space.selection() {
            return Some(e.line(output.usable));
        }
        Some(space.tiles.get(space.focus).map_or(output.usable, |t| t.area.pixels(output.usable)))
    }

    fn follow(&mut self, at: Hit) -> bool {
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

    fn edge_at(&self, (x, y): (i32, i32)) -> Option<(usize, Edge)> {
        let output = self.outputs.iter().find(|o| o.full.contains(f64::from(x), f64::from(y)))?;
        let workspace = *self.shown.get(&output.id)?;
        if self.fullscreen[workspace].is_some() {
            return None;
        }
        let space = &self.spaces[workspace];
        let near = |e: &Edge| distance_to((x, y), e.line(output.usable));
        let piece = space.pieces().into_iter().filter(|e| near(e) <= i64::from(GRAB * GRAB)).min_by_key(near)?;
        let kept = space.selection().filter(|s| workspace == self.active && s.contains(piece));
        Some((workspace, kept.unwrap_or(piece)))
    }

    fn hover(&mut self, (workspace, e): (usize, Edge)) -> bool {
        if workspace == self.active && self.spaces[workspace].sel == Some(e) {
            return false;
        }
        self.set_active(workspace);
        let space = &mut self.spaces[workspace];
        (space.sel, space.anchor, self.hovered) = (Some(e), (e.from, e.to), true);
        true
    }

    fn unhover(&mut self) -> bool {
        std::mem::take(&mut self.hovered) && self.spaces[self.active].sel.take().is_some()
    }

    fn grab(&mut self, at: Hit) -> Option<Drag> {
        if let Some((workspace, e)) = self.edge_at(self.at) {
            let e = if self.mods & SHIFT != 0 { self.spaces[workspace].whole(e) } else { e };
            self.hover((workspace, e));
            let line = e.line(self.usable(workspace));
            let grab = if e.vertical { self.at.0 - line.x } else { self.at.1 - line.y };
            return Some(Drag::Edge { workspace, edge: e, grab, at: e.at });
        }
        let Hit::Window(window) = at else { return None };
        let workspace = self.workspace_of(window)?;
        if self.fullscreen[workspace].is_some() {
            return None;
        }
        self.focus_window(window);
        Some(Drag::Tile { window, over: at })
    }

    fn edge_target(&self, workspace: usize, e: Edge, grab: i32) -> i32 {
        let usable = self.usable(workspace);
        let (p, origin, len) =
            if e.vertical { (self.at.0, usable.x, usable.w) } else { (self.at.1, usable.y, usable.h) };
        let space = &self.spaces[workspace];
        let px = p - grab;
        if !space.smooth(e) {
            return unscale(px, origin, len).clamp(0, SIZE);
        }
        let near = |v: &i32| (scale(*v, origin, len) - px).abs();
        let snapped = space.snaps(e).into_iter().filter(|v| near(v) <= SNAP).min_by_key(near);
        let (lo, hi) = space.range(e);
        snapped.unwrap_or_else(|| unscale(px, origin, len)).clamp(lo, hi)
    }

    fn dragged(&self, drag: Drag, over: Hit) -> Drag {
        match drag {
            Drag::Edge { workspace, edge, grab, .. } => {
                Drag::Edge { workspace, edge, grab, at: self.edge_target(workspace, edge, grab) }
            }
            Drag::Tile { window, .. } => Drag::Tile { window, over },
            Drag::Region { from, .. } => Drag::Region { from, to: self.at },
        }
    }

    fn drop(&mut self, drag: Drag) {
        match drag {
            Drag::Edge { workspace, edge, at, .. } => {
                let usable = self.usable(workspace);
                let len = if edge.vertical { usable.w } else { usable.h };
                let space = &mut self.spaces[workspace];
                if !space.selectable(edge) {
                    return;
                }
                let moved = match space.smooth(edge) {
                    true => space.push(edge, at - edge.at),
                    false if (scale(at, 0, len) - scale(edge.at, 0, len)).abs() > GRAB => {
                        space.push_through(edge, at > edge.at).unwrap_or(edge)
                    }
                    false => edge,
                };
                space.sel = Some(moved).filter(|&m| space.selectable(m));
                space.anchor = (moved.from, moved.to);
            }
            Drag::Tile { window, over } => self.drop_tile(window, over),
            Drag::Region { .. } => {}
        }
    }

    fn drop_tile(&mut self, window: WindowId, over: Hit) {
        let Some(from) = self.workspace_of(window) else { return };
        match over {
            Hit::Window(target) if target != window => {
                let Some(to) = self.workspace_of(target).filter(|&to| self.fullscreen[to].is_none()) else { return };
                let (Some(i), Some(j)) = (self.spaces[from].find(window), self.spaces[to].find(target)) else { return };
                self.spaces[from].tiles[i].window = Some(target);
                self.spaces[to].tiles[j].window = Some(window);
            }
            Hit::Output(o) => match self.shown.get(&o).copied() {
                Some(to) if to != from && self.fullscreen[to].is_none() => {
                    self.remove(window);
                    self.insert(to, window);
                }
                _ => return,
            },
            _ => return,
        }
        self.focus_window(window);
    }

    fn pick_button(&mut self, at: Hit, pressed: bool, requests: &mut Vec<Request>) -> bool {
        if pressed {
            self.follow(at);
            let source = matches!(self.picking, Some(Picking::Window | Picking::Workspace | Picking::Output));
            match self.pick_target() {
                _ if source && self.pick_region => self.drag = Some(Drag::Region { from: self.at, to: self.at }),
                Some(target) => requests.push(Request::Pick(Some(target))),
                None => {}
            }
            return true;
        }
        if let Some(Drag::Region { from, to }) = self.drag.take() {
            let r = span(from, to);
            match r.w.max(r.h) >= CLICK {
                true => requests.push(Request::Pick(Some(Picked::Region(Rect { w: r.w.max(1), h: r.h.max(1), ..r })))),
                false => requests.push(Request::Pick(self.pick_target())),
            }
        }
        true
    }

    fn drag_frame(&self, out: &mut Arrangement) {
        let rect = match self.drag {
            Some(Drag::Tile { window, over: Hit::Window(target) }) if target != window => {
                out.windows.iter().find(|p| p.window == target).map(|p| p.rect)
            }
            Some(Drag::Tile { window, over: Hit::Output(o) }) => {
                let to = self.shown.get(&o).copied();
                self.output(o).filter(|_| to.is_some() && to != self.workspace_of(window)).map(|o| o.usable)
            }
            Some(Drag::Region { from, to }) => {
                let r = span(from, to);
                let width = (self.highlight() / 2).max(1);
                let r = Rect { w: r.w.max(width), h: r.h.max(width), ..r };
                return out.overlay.extend(edges(r, width).map(|edge| Deco::Fill(edge, self.theme.selection)));
            }
            _ => None,
        };
        if let Some(r) = rect {
            out.overlay.extend(edges(r, self.highlight()).map(|edge| Deco::Fill(edge, self.theme.selection)));
        }
    }

    fn cursor(&self) -> Option<&'static str> {
        let resize = |e: Edge| if e.vertical { "col-resize" } else { "row-resize" };
        match self.drag {
            Some(Drag::Edge { edge, .. }) => Some(resize(edge)),
            Some(Drag::Tile { .. }) => Some("grabbing"),
            Some(Drag::Region { .. }) => Some("crosshair"),
            None if self.picking.is_some() => Some("crosshair"),
            None if self.held => self.edge_at(self.at).map(|(_, e)| resize(e)),
            None => None,
        }
    }
}

impl WindowManager for TileWm {
    fn outputs_changed(&mut self, outputs: &[Output]) {
        self.outputs = outputs.to_vec();
        self.assign_outputs();
    }

    fn window_added(&mut self, w: WindowId, info: &WindowInfo) {
        self.spaces[self.active].sel = None;
        let parent = info.parent.and_then(|p| Some((self.workspace_of(p)?, p)));
        let workspace = parent.map_or(self.active, |(i, p)| {
            let space = &mut self.spaces[i];
            space.focus = space.find(p).unwrap_or(space.focus);
            i
        });
        self.window_changed(w, info);
        self.insert(workspace, w);
        if workspace != self.active {
            self.urgent.push(w);
        }
    }

    fn window_changed(&mut self, w: WindowId, info: &WindowInfo) -> bool {
        let entry = info.parent.map(|p| (p, info.modal));
        if self.dialogs.get(&w).copied() == entry {
            return false;
        }
        match entry {
            Some(entry) => self.dialogs.insert(w, entry),
            None => self.dialogs.remove(&w),
        };
        self.note_focus();
        true
    }

    fn window_removed(&mut self, w: WindowId) {
        let focused = self.focused() == Some(w);
        let parent = self.dialogs.remove(&w).map(|d| d.0);
        self.dialogs.retain(|_, d| d.0 != w);
        self.urgent.retain(|&u| u != w);
        self.remove(w);
        if let Some(parent) = parent.filter(|&p| focused && self.workspace_of(p).is_some()) {
            self.focus_window(parent);
        }
    }

    fn bell(&mut self, w: WindowId) {
        if self.focused() != Some(w) && !self.urgent.contains(&w) {
            self.urgent.push(w);
        }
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
                self.set_active(target);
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

    fn pointer(&mut self, at: Hit, (x, y): (f64, f64), _: &mut Vec<Request>) -> bool {
        self.at = (x.floor() as i32, y.floor() as i32);
        if let Some(drag) = self.drag {
            let next = self.dragged(drag, at);
            return self.drag.replace(next) != Some(drag);
        }
        let mut changed = false;
        if self.held && self.picking.is_none() {
            match self.edge_at(self.at) {
                Some(target) => return self.hover(target),
                None => changed = self.unhover(),
            }
        }
        self.follow(at) || changed
    }

    fn button(&mut self, at: Hit, (x, y): (f64, f64), button: u32, pressed: bool, requests: &mut Vec<Request>) -> bool {
        self.at = (x.floor() as i32, y.floor() as i32);
        if self.picking.is_some() {
            return self.pick_button(at, pressed, requests);
        }
        if !pressed {
            let Some(drag) = self.drag.take_if(|_| button == BTN_LEFT) else { return false };
            self.drop(drag);
            if !self.held {
                self.unhover();
            }
            return true;
        }
        if self.drag.is_some() {
            return true;
        }
        if self.held && button == BTN_LEFT {
            self.drag = self.grab(at);
            if self.drag.is_some() {
                return true;
            }
        }
        if let Hit::Window(_) = at {
            self.follow(at);
        }
        false
    }

    fn pick(&mut self, pick: Option<Pick>) {
        self.spaces[self.active].sel = None;
        self.drag = None;
        self.pick_region = matches!(pick, Some(Pick::Source { region: true }));
        self.picking = pick.map(|p| match p {
            Pick::Source { .. } => Picking::Window,
            Pick::Point => Picking::Point,
        });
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

    fn modifiers(&mut self, mods: Mods) -> bool {
        self.mods = mods;
        let held = mods & self.modifier == self.modifier;
        let changed = std::mem::replace(&mut self.held, held) != held;
        changed | (!held && self.drag.is_none() && self.unhover())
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
        self.focus_frame(out);
        self.drag_frame(out);
        out.pointer = self.pointer_rect();
        out.warps = self.warps;
        out.pointer_held = self.held || self.picking.is_some() || self.drag.is_some();
        out.cursor = self.cursor();
    }
}

fn neighbor<T>(from: Rect, dir: Dir, candidates: impl IntoIterator<Item = (T, Rect)>) -> Option<T> {
    let (fx, fy) = from.center();
    let distance = |r: Rect| {
        let (x, y) = r.center();
        let (along, across) = match dir {
            Dir::Left => (fx - x, y - fy),
            Dir::Right => (x - fx, y - fy),
            Dir::Up => (fy - y, x - fx),
            Dir::Down => (y - fy, x - fx),
        };
        (along > 0).then_some(along + 2 * across.abs())
    };
    candidates.into_iter().filter_map(|(w, r)| Some((distance(r)?, w))).min_by_key(|c| c.0).map(|(_, w)| w)
}

pub fn edges(r: Rect, width: i32) -> [Rect; 4] {
    [
        Rect { h: width, ..r },
        Rect { y: r.bottom() - width, h: width, ..r },
        Rect { w: width, ..r },
        Rect { x: r.right() - width, w: width, ..r },
    ]
}
