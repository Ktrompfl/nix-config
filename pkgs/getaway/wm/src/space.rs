use crate::{Dir, Rect, WindowId};

pub const SIZE: i32 = 1 << 20;
pub const MIN: i32 = SIZE / 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area(pub [i32; 4]);

impl Area {
    const FULL: Area = Area([0, SIZE, 0, SIZE]);

    pub fn axes(self, vertical: bool) -> [i32; 4] {
        let [x0, x1, y0, y1] = self.0;
        if vertical { [x0, x1, y0, y1] } else { [y0, y1, x0, x1] }
    }

    pub fn from_axes(a: [i32; 4], vertical: bool) -> Area {
        Area(Area(a).axes(vertical))
    }

    pub fn size(self) -> i64 {
        let [x0, x1, y0, y1] = self.0;
        i64::from(x1 - x0) * i64::from(y1 - y0)
    }

    pub fn center(self) -> (i64, i64) {
        let [x0, x1, y0, y1] = self.0.map(i64::from);
        (x0 + x1, y0 + y1)
    }

    pub fn pixels(self, r: Rect) -> Rect {
        let [x0, x1, y0, y1] = self.0;
        let (x0, x1, y0, y1) = (scale(x0, r.x, r.w), scale(x1, r.x, r.w), scale(y0, r.y, r.h), scale(y1, r.y, r.h));
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
}

pub fn scale(v: i32, origin: i32, len: i32) -> i32 {
    origin + ((i64::from(v) * i64::from(len) + i64::from(SIZE / 2)) / i64::from(SIZE)) as i32
}

pub fn unscale(px: i32, origin: i32, len: i32) -> i32 {
    let len = i64::from(len.max(1));
    ((i64::from(px - origin) * i64::from(SIZE) + len / 2) / len) as i32
}

pub fn span((ax, ay): (i32, i32), (bx, by): (i32, i32)) -> Rect {
    Rect::new(ax.min(bx), ay.min(by), (ax - bx).abs(), (ay - by).abs())
}

pub fn lerp(v: i32, (a, b): (i32, i32), (c, d): (i32, i32)) -> i32 {
    c + (i64::from(v - a) * i64::from(d - c) / i64::from((b - a).max(1))) as i32
}

pub fn distance((ax, ay): (i64, i64), (bx, by): (i64, i64)) -> i64 {
    (ax - bx).pow(2) + (ay - by).pow(2)
}

pub fn opposite(dir: Dir) -> Dir {
    match dir {
        Dir::Left => Dir::Right,
        Dir::Right => Dir::Left,
        Dir::Up => Dir::Down,
        Dir::Down => Dir::Up,
    }
}

pub fn distance_to((px, py): (i32, i32), r: Rect) -> i64 {
    let dx = i64::from((r.x - px).max(px - r.right()).max(0));
    let dy = i64::from((r.y - py).max(py - r.bottom()).max(0));
    dx * dx + dy * dy
}

pub fn entry((px, py): (i32, i32), dir: Dir, r: Rect) -> (i32, i32) {
    let (x, y) = (px.clamp(r.x, r.right()), py.clamp(r.y, r.bottom()));
    match dir {
        Dir::Left => (r.right(), y),
        Dir::Right => (r.x, y),
        Dir::Up => (x, r.bottom()),
        Dir::Down => (x, r.y),
    }
}

pub fn towards(vertical: bool, forward: bool) -> Dir {
    match (vertical, forward) {
        (true, false) => Dir::Left,
        (true, true) => Dir::Right,
        (false, false) => Dir::Up,
        (false, true) => Dir::Down,
    }
}

pub fn axis(dir: Dir) -> (bool, bool) {
    match dir {
        Dir::Left => (true, false),
        Dir::Right => (true, true),
        Dir::Up => (false, false),
        Dir::Down => (false, true),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub vertical: bool,
    pub at: i32,
    pub from: i32,
    pub to: i32,
}

impl Edge {
    pub fn line(self, r: Rect) -> Rect {
        let along = |v| if self.vertical { scale(v, r.y, r.h) } else { scale(v, r.x, r.w) };
        let (from, to) = (along(self.from), along(self.to));
        match self.vertical {
            true => Rect::new(scale(self.at, r.x, r.w), from, 0, to - from),
            false => Rect::new(from, scale(self.at, r.y, r.h), to - from, 0),
        }
    }

    pub fn point(self, along: i32, r: Rect) -> (i32, i32) {
        match self.vertical {
            true => (scale(self.at, r.x, r.w), scale(along, r.y, r.h)),
            false => (scale(along, r.x, r.w), scale(self.at, r.y, r.h)),
        }
    }

    pub fn contains(self, o: Edge) -> bool {
        self.vertical == o.vertical && self.at == o.at && self.from <= o.from && o.to <= self.to
    }

    pub fn mid(self) -> Rect {
        let m = self.from + (self.to - self.from) / 2;
        if self.vertical { Rect::new(self.at, m, 0, 0) } else { Rect::new(m, self.at, 0, 0) }
    }
}

#[derive(Clone, Debug)]
pub struct Tile {
    pub area: Area,
    pub window: Option<WindowId>,
}

#[derive(Default)]
pub struct Space {
    pub tiles: Vec<Tile>,
    pub focus: usize,
    pub sel: Option<Edge>,
    pub anchor: (i32, i32),
}

impl Space {
    pub fn find(&self, w: WindowId) -> Option<usize> {
        self.tiles.iter().position(|t| t.window == Some(w))
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.tiles.get(self.focus)?.window
    }

    pub fn has_windows(&self) -> bool {
        self.tiles.iter().any(|t| t.window.is_some())
    }

    pub fn reading(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.tiles.len()).collect();
        order.sort_by_key(|&i| (self.tiles[i].area.0[2], self.tiles[i].area.0[0]));
        order
    }

    pub fn insert(&mut self, w: WindowId, aspect: (i64, i64)) {
        let empty = |i: &usize| self.tiles.get(*i).is_some_and(|t| t.window.is_none());
        let target = Some(self.focus).filter(empty).or_else(|| self.reading().into_iter().find(empty));
        let i = target.unwrap_or_else(|| self.split(aspect));
        self.tiles[i].window = Some(w);
        self.focus = i;
    }

    pub fn split(&mut self, (w, h): (i64, i64)) -> usize {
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

    pub fn remove(&mut self, w: WindowId, rank: &impl Fn(Option<WindowId>) -> usize) -> bool {
        let Some(i) = self.find(w) else { return false };
        self.tiles[i].window = None;
        self.collapse(i, rank);
        if self.tiles.iter().all(|t| t.window.is_none()) {
            self.tiles.clear();
            self.focus = 0;
        }
        true
    }

    pub fn collapse(&mut self, i: usize, rank: &impl Fn(Option<WindowId>) -> usize) {
        let recency = |takers: &[usize]| takers.iter().map(|&j| rank(self.tiles[j].window)).min();
        let takers = Dir::ALL.into_iter().filter_map(|dir| {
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

    pub fn within(&self, j: usize, e: Edge) -> bool {
        let a = self.tiles[j].area.axes(e.vertical);
        e.from <= a[2] && a[3] <= e.to
    }

    pub fn side(&self, i: usize, dir: Dir) -> Option<Edge> {
        let (vertical, forward) = axis(dir);
        let [a0, a1, b0, b1] = self.tiles.get(i)?.area.axes(vertical);
        let at = if forward { a1 } else { a0 };
        (at != 0 && at != SIZE).then_some(Edge { vertical, at, from: b0, to: b1 })
    }

    pub fn touching(&self, e: Edge) -> (Vec<usize>, Vec<usize>) {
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

    pub fn neighbor(&self, i: usize, dir: Dir) -> Option<usize> {
        let (before, after) = self.touching(self.side(i, dir)?);
        let center = self.tiles[i].area.center();
        let candidates = if axis(dir).1 { after } else { before };
        candidates.into_iter().min_by_key(|&j| distance(self.tiles[j].area.center(), center))
    }

    pub fn axes(&self, vertical: bool) -> impl Iterator<Item = [i32; 4]> + '_ {
        self.tiles.iter().map(move |t| t.area.axes(vertical))
    }

    pub fn ends(&self, e: Edge, b: i32, forward: bool) -> bool {
        let beyond = |a: &[i32; 4]| if forward { a[2] <= b && b < a[3] } else { a[2] < b && b <= a[3] };
        b == if forward { SIZE } else { 0 } || self.axes(e.vertical).any(|a| a[0] < e.at && e.at < a[1] && beyond(&a))
    }

    pub fn step(&self, e: Edge, b: i32, forward: bool) -> Option<i32> {
        if self.ends(e, b, forward) {
            return None;
        }
        let along = self.axes(e.vertical).filter(|a| a[0] == e.at || a[1] == e.at);
        match forward {
            true => along.filter(|a| a[2] <= b && b < a[3]).map(|a| a[3]).min(),
            false => along.filter(|a| a[2] < b && b <= a[3]).map(|a| a[2]).max(),
        }
    }

    pub fn extend(&self, e: Edge, forward: bool) -> Edge {
        let b = if forward { e.to } else { e.from };
        match self.step(e, b, forward) {
            Some(n) if forward => Edge { to: n, ..e },
            Some(n) => Edge { from: n, ..e },
            None => e,
        }
    }

    pub fn covers(&self, side: &[usize], e: Edge) -> bool {
        let length: i32 = side.iter().map(|&i| self.tiles[i].area.axes(e.vertical)).map(|a| a[3] - a[2]).sum();
        !side.is_empty() && side.iter().all(|&i| self.within(i, e)) && length == e.to - e.from
    }

    pub fn smooth(&self, e: Edge) -> bool {
        let (before, after) = self.touching(e);
        e.from < e.to && self.covers(&before, e) && self.covers(&after, e)
    }

    pub fn through(&self, e: Edge, forward: bool) -> Option<usize> {
        let (before, after) = self.touching(e);
        let (far, near) = if forward { (after, before) } else { (before, after) };
        let [x] = far[..] else { return None };
        let [_, _, q0, q1] = self.tiles[x].area.axes(e.vertical);
        let flush = (q0 == e.from) != (q1 == e.to);
        (e.from < e.to && flush && q0 <= e.from && e.to <= q1 && self.covers(&near, e)).then_some(x)
    }

    pub fn selectable(&self, e: Edge) -> bool {
        self.smooth(e) || self.through(e, false).is_some() || self.through(e, true).is_some()
    }

    pub fn widen(&self, mut e: Edge) -> Option<Edge> {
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

    pub fn selection(&self) -> Option<Edge> {
        self.sel.filter(|&e| self.selectable(e))
    }

    pub fn push_through(&mut self, e: Edge, forward: bool) -> Option<Edge> {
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

    pub fn next_edge(&self, e: Edge, dir: Dir) -> Option<Edge> {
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

    pub fn end_stretch(&self, e: Edge, forward: bool) -> Edge {
        match forward {
            true => Edge { to: self.extend(Edge { to: e.from, ..e }, true).to.min(e.to), ..e },
            false => Edge { from: self.extend(Edge { from: e.to, ..e }, false).from.max(e.from), ..e },
        }
    }

    pub fn resize_selection(&mut self, e: Edge, forward: bool) -> Edge {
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

    pub fn resize_once(&mut self, e: Edge, forward: bool) -> Edge {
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

    pub fn beyond(&self, e: Edge, forward: bool) -> Option<usize> {
        let b = if forward { e.to } else { e.from };
        let center = self.tiles.get(self.focus).map(|t| t.area.center());
        let candidates = self.tiles.iter().enumerate().filter(|(_, t)| {
            let [a0, a1, b0, b1] = t.area.axes(e.vertical);
            a0 <= e.at && e.at <= a1 && if forward { b0 == b } else { b1 == b }
        });
        candidates.min_by_key(|(_, t)| center.map_or(0, |c| distance(t.area.center(), c))).map(|(i, _)| i)
    }

    pub fn beside(&self, e: Edge, dir: Dir) -> Option<usize> {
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

    pub fn pieces(&self) -> Vec<Edge> {
        let mut pieces = vec![];
        for e in (0..self.tiles.len()).flat_map(|i| Dir::ALL.into_iter().filter_map(move |d| self.side(i, d))) {
            let Some(p) = self.widen(e) else { continue };
            if !pieces.contains(&p) {
                pieces.push(p);
            }
        }
        pieces
    }

    pub fn whole(&self, e: Edge) -> Edge {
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

    pub fn range(&self, e: Edge) -> (i32, i32) {
        let (before, after) = self.touching(e);
        let ax = |i: usize| self.tiles[i].area.axes(e.vertical);
        let lo = before.iter().map(|&i| ax(i)[0] + MIN).max().unwrap_or(e.at);
        let hi = after.iter().map(|&i| ax(i)[1] - MIN).min().unwrap_or(e.at);
        (lo.min(e.at), hi.max(e.at))
    }

    pub fn snaps(&self, e: Edge) -> Vec<i32> {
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

    pub fn push(&mut self, e: Edge, delta: i32) -> Edge {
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

    pub fn block(&self, e: Edge) -> Option<Block> {
        let (before, after) = self.touching(e);
        let ax = |i: usize| self.tiles[i].area.axes(e.vertical);
        let (a0, a1) = (before.iter().map(|&i| ax(i)[0]).min()?, after.iter().map(|&i| ax(i)[1]).max()?);
        let total: i64 = before.iter().chain(&after).map(|&i| self.tiles[i].area.size()).sum();
        (total == i64::from(a1 - a0) * i64::from(e.to - e.from)).then_some((before, after, (a0, a1)))
    }

    pub fn place_side(&mut self, side: &[usize], vertical: bool, from: [(i32, i32); 2], to: [(i32, i32); 2]) {
        for &i in side {
            let [p0, p1, q0, q1] = self.tiles[i].area.axes(vertical);
            let (p, q) = (|v| lerp(v, from[0], to[0]), |v| lerp(v, from[1], to[1]));
            self.tiles[i].area = Area::from_axes([p(p0), p(p1), q(q0), q(q1)], vertical);
        }
    }

    pub fn rotate(&mut self, e: Edge, clockwise: bool) -> Option<Edge> {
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

    pub fn flip(&mut self, e: Edge) -> Option<Edge> {
        let (before, after, (a0, a1)) = self.block(e)?;
        let at = a0 + a1 - e.at;
        let along = (e.from, e.to);
        self.place_side(&before, e.vertical, [(a0, e.at), along], [(at, a1), along]);
        self.place_side(&after, e.vertical, [(e.at, a1), along], [(a0, at), along]);
        Some(Edge { at, ..e })
    }
}

type Block = (Vec<usize>, Vec<usize>, (i32, i32));

pub fn neighbor<T>(from: Rect, dir: Dir, candidates: impl IntoIterator<Item = (T, Rect)>) -> Option<T> {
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
