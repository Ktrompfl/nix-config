use crate::{
    Key, State,
    backend::{Cursor, CursorUpdate, Frame, Result, Shown, Target},
    base, client, cursor, output,
    privileged::{
        capture::{self, Source},
        session_lock,
    },
    scene::{self, Item},
    surface::{self, Role},
};
use backend::OutputId;
use gfx::{Destination, Dmabuf, Op, Renderer, TexId};
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    os::fd::AsFd,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant},
};
use wm::Rect;

pub fn render(st: &mut State) {
    render_outputs(st);
    let floating = Floating::of(st);
    request_vblanks(st, &floating);
}

const RECOVERIES: u32 = 40;
const RECOVERY_PAUSE: Duration = Duration::from_millis(250);

pub fn recover(st: &mut State) -> Result<()> {
    log::error!("the GPU was reset, restarting the renderer");
    st.uploader = crate::upload::Uploader::new();
    let mut attempts = 1;
    while let Err(e) = st.renderer.recover() {
        if attempts == RECOVERIES {
            return Err(format!("cannot restart the renderer: {e}").into());
        }
        attempts += 1;
        std::thread::sleep(RECOVERY_PAUSE);
    }
    st.scanout_targets.clear();
    st.capture_targets.clear();
    for o in &mut st.outputs {
        (o.damage, o.frozen, o.gpu_frame, o.retry) = Default::default();
    }
    capture::gpu_lost(st);
    st.render_dirty = true;
    Ok(())
}

fn free_garbage(st: &mut State) {
    let (dead, stages) = {
        let mut bin = st.garbage.borrow_mut();
        (std::mem::take(&mut bin.buffers), std::mem::take(&mut bin.stages))
    };
    for &(serial, texture) in &dead {
        texture.into_iter().chain(st.capture_targets.remove(&serial)).for_each(|t| st.renderer.free(t));
    }
    st.backend.forget(&dead.iter().map(|d| d.0).collect::<Vec<_>>());
    let (done, copying): (Vec<_>, Vec<_>) =
        stages.into_iter().partition(|s| s.done.load(std::sync::atomic::Ordering::Acquire));
    done.iter().for_each(|s| st.renderer.unstage(s.stage));
    st.garbage.borrow_mut().stages.extend(copying);
}

fn render_outputs(st: &mut State) {
    free_garbage(st);
    gpu_done(st);
    capture::readbacks(st);
    capture::window_frames(st);
    capture::cursors(st);
    if std::mem::take(&mut st.render_dirty) {
        st.outputs.iter_mut().for_each(|o| o.dirty = true);
    }
    let now = Instant::now();
    cursor_sync(st);
    let floating = Floating::of(st);
    hidden_surfaces(st, now, &floating);
    let due: Vec<OutputId> = schedule(st).filter(|o| o.1.is_none_or(|t| t <= now)).map(|o| o.0).collect();
    let dark = |o: &&output::Output| o.enabled && o.off && o.mirror.is_none() && capture::pending_on(st, o.id);
    let dark: Vec<OutputId> = st.outputs.iter().filter(dark).map(|o| o.id).collect();
    if due.is_empty() && dark.is_empty() {
        return;
    }
    crate::dmabuf::refresh_feedback(st);
    let mut items = scene::build(st, true);
    items.extend(crate::dnd::icon(st));
    for id in dark {
        if let Some(ops) = ops(st, Source::Output(id), &items) {
            capture::frames(st, Source::Output(id), &ops);
        }
    }
    if due.is_empty() {
        return;
    }
    let presented: Vec<OutputId> =
        due.into_iter().filter(|&output| render_output(st, output, &items, &floating)).collect();
    if presented.is_empty() {
        return;
    }
    st.profile.all_latched();
    let mut discarded = vec![];
    let hidden: HashSet<Key> = st.surfaces.keys().copied().filter(|&k| session_lock::hides(st, k)).collect();
    let scanouts: Vec<(OutputId, u64)> = st.outputs.iter().filter_map(|o| Some((o.id, o.scanout?))).collect();
    for (&key, surface) in st.surfaces.iter_mut().filter(|(k, _)| !hidden.contains(k)) {
        let Some(output) = presented.iter().copied().find(|&o| floating.on(key, surface, o)) else { continue };
        st.presented.extend(surface.callbacks.drain(..).map(|id| ((key.0, id), output)));
        match !surface.outputs.is_empty() {
            true => {
                let serial = surface.buffer.as_ref().map(|b| b.serial);
                let zero_copy = scanouts.iter().any(|&(o, s)| o == output && Some(s) == serial);
                st.presented_feedback.extend(surface.feedbacks.drain(..).map(|id| ((key.0, id), output, zero_copy)));
            }
            false => discarded.push((key.0, std::mem::take(&mut surface.feedbacks))),
        }
    }
    for (c, feedbacks) in discarded {
        surface::discard(st, c, feedbacks);
    }
    session_lock::update(st);
    disconnect_faulted(st);
}

fn gpu_done(st: &mut State) {
    st.renderer.poll();
    for (seq, gpu) in st.renderer.gpu_times() {
        let Some(o) = st.outputs.iter_mut().find(|o| o.gpu_frame.is_some_and(|f| f.0 == seq)) else { continue };
        let Some((_, start)) = o.gpu_frame.take() else { continue };
        o.gpu_cost = gpu;
        st.profile.gpu(o.id, start, gpu);
    }
    surface::release_retired(st);
}

fn render_output(st: &mut State, id: OutputId, scene: &[Item], floating: &Floating) -> bool {
    let start = Instant::now();
    let Some(output) = output::find(st, id) else { return false };
    let (frame, mirror, cursor_shown, direct) =
        (output.frame(), output.mirror, output.cursor_shown, output.cursor_direct);
    let plane_cursor =
        st.backend.cursor_size(id).filter(|_| mirror.is_none()).and_then(|size| cursor_image(st, id, size));
    let framed_cursor = plane_cursor.as_ref().filter(|_| !direct);
    let cursor_state = framed_cursor.map(|c| (c.0, c.2));
    let Some(ops) = ops(st, Source::Output(id), scene) else { return false };
    let shown = ops.len(plane_cursor.is_none());
    let candidate = scanout_candidate(&ops, shown, frame);
    let overlay = match (&candidate, mirror) {
        (None, None) => {
            let found = overlay_candidate(st, id, &ops, shown, frame);
            let why = found.as_ref().err().copied();
            if let Some(o) = output::find_mut(st, id)
                && o.overlay_why != why
            {
                let state = why.map_or("in use".into(), |w| format!("unused: {w}"));
                log::debug!("{}: overlay plane {state}", o.info.name);
                o.overlay_why = why;
            }
            found.ok()
        }
        _ => None,
    };
    let holed = overlay.as_ref().map(|(i, ..)| ops.with_hole(*i));
    let composed = holed.as_ref().unwrap_or(&ops);
    let overlay_state = overlay.as_ref().map(|(_, b, at)| (b.serial, *at));
    let overlay_changed = overlay_state != output::find(st, id).and_then(|o| o.overlay_shown);
    let mut damage = output::find_mut(st, id).map(|o| std::mem::take(&mut o.damage)).unwrap_or_default();
    let changed = damage.update(&composed.contents[..shown], |i, version| partial(st, composed, i, version));
    if let Some(o) = output::find_mut(st, id) {
        o.damage = damage;
    }
    let workspace = capture::shown_workspace(st, id)
        .filter(|&w| capture::watched(st, w))
        .and_then(|w| Some((w, workspace_ops(st, id, &ops)?)));
    capture::track(st, Source::Output(id), &ops);
    if let Some((w, cropped)) = &workspace {
        capture::track(st, *w, cropped);
    }
    let unchanged = changed.is_empty() && !overlay_changed;
    let cursor_refresh = output::find(st, id).is_some_and(|o| o.cursor_refresh);
    let cursor_moved = cursor_shown != cursor_state || cursor_refresh;
    if unchanged && !waiting(st, id, floating) && !cursor_moved && !st.backend.needs_commit(id) {
        output::find_mut(st, id).into_iter().for_each(|o| o.dirty = false);
        return false;
    }
    let idle = (unchanged && st.profile.stats()).then(|| match cursor_moved {
        true => vec!["cursor".into()],
        false => idle_reasons(st, id, floating),
    });
    let drawn = &composed.ops[..shown];
    let cursor = framed_cursor.map(|(key, pixels, position)| Cursor {
        key: *key,
        pixels: &pixels.data,
        size: (pixels.width, pixels.height),
        position: *position,
    });
    let scanout = candidate.as_ref().and_then(|(b, at)| Some((b.serial, b.dmabuf()?, *at)));
    let overlay_frame = overlay.as_ref().and_then(|(_, b, at)| Some((b.serial, b.dmabuf()?, *at)));
    let tearing = tearing(st, id) && overlay.is_none();
    let frame_info = Frame { scanout, overlay: overlay_frame, keep: changed.is_empty(), cursor, tearing };
    let submitted = st.renderer.submitted();
    let o = st.outputs.iter_mut().find(|o| o.id == id).expect("rendered output exists");
    let (renderer, targets, damage) = (&mut st.renderer, &mut st.scanout_targets, &mut o.damage);
    let mut compose = |target: Target| match target {
        Target::Memory(pixels) => renderer.render(drawn, frame, Destination::Memory(pixels), None).map(|_| None),
        Target::Dmabuf(serial, dmabuf) => {
            let target = self::target(renderer, targets, serial, dmabuf)?;
            let fence =
                renderer.render(drawn, frame, Destination::Texture(target), damage.region(serial).as_deref())?;
            damage.drawn(serial);
            Ok(fence)
        }
    };
    let presented = st.backend.show(id, frame_info, &mut compose);
    let rendered = Some(st.renderer.submitted()).filter(|&s| s > submitted);
    o.retry = None;
    let result = match presented {
        Ok(Shown::Nothing) => false,
        Err(e)
            if overlay
                .as_ref()
                .is_some_and(|(_, b, at)| b.dmabuf().is_none_or(|d| !st.backend.can_overlay(id, b.serial, d, *at))) =>
        {
            log::debug!("{}: overlay plane refused a buffer, composing it: {e}", o.info.name);
            o.damage = Default::default();
            render_output(st, id, scene, floating)
        }
        Ok(shown) => {
            st.profile.rendered(id, &o.info.name, start, shown == Shown::Scanout);
            if overlay.is_some() {
                st.profile.overlay(id);
            }
            (o.overlay_shown, o.cursor_refresh) = (overlay_state, false);
            if let Some(waiters) = idle {
                st.profile.idle(id, waiters);
            }
            let on_plane = |s: &Shown| *s == Shown::Scanout;
            o.scanout =
                candidate.as_ref().filter(|_| on_plane(&shown)).map(|(b, _)| b.serial).or(overlay_state.map(|s| s.0));
            o.dirty = false;
            o.cursor_shown = cursor_state;
            if rendered.is_none() {
                o.gpu_cost = Duration::ZERO;
            }
            o.latch.rendered(start.elapsed() + o.gpu_cost);
            o.gpu_frame = rendered.map(|seq| (seq, start)).or(o.gpu_frame);
            o.aimed = o.next_vblank.filter(|&vblank| !o.vrr && !tearing && start <= vblank);
            true
        }
        Err(e) => {
            log::error!("cannot present on output {id}: {e}");
            o.retry = Some(Instant::now() + o.period());
            false
        }
    };
    capture::deliver_due(st, Source::Output(id), &ops);
    if let Some((w, cropped)) = &workspace {
        capture::deliver_due(st, *w, cropped);
    }
    result
}

fn push_items(st: &mut State, items: &[Item], (origin, scale): (Rect, f64), ops: &mut Ops) {
    let local = |r: Rect| Rect { x: r.x - origin.x, y: r.y - origin.y, ..r }.scaled(scale);
    for item in items {
        match *item {
            Item::Fill(rect, color) => ops.push(Op::Fill(local(rect), color), u64::from(color)),
            Item::Surface { key, origin: at, clip } => push_surface(st, key, at, local(clip), (origin, scale), ops),
            Item::Ghost { window, rect } => {
                if let Some(buffer) = st.shell.ghosts.get(&window)
                    && let Some(tex) = buffer.texture(&mut st.renderer)
                {
                    ops.texture(tex, buffer.size(), local(rect), (1 << 62) | buffer.serial);
                }
            }
            Item::Image { ref image, dst } => {
                if let Some(tex) = image.texture(&mut st.renderer) {
                    ops.texture(tex, (image.pixels.width, image.pixels.height), dst, image.id);
                }
            }
        }
    }
}

pub fn ops(st: &mut State, source: Source, scene: &[Item]) -> Option<Ops> {
    match source {
        Source::Output(id) => output_ops(st, id, scene),
        Source::Window(window) => window_ops(st, *st.windows.get(&window)?),
        Source::Workspace(_) => None,
        Source::Cursor(key) => cursor_ops(st, capture::cursor_scale(st, key)?),
        Source::Gone => None,
    }
}

fn output_ops(st: &mut State, id: OutputId, scene: &[Item]) -> Option<Ops> {
    let o = output::find(st, id)?;
    let (view, (w, h), mirror, frozen) = ((o.rect, o.scale), o.frame().logical_size(), o.mirror, o.frozen);
    let mut ops = Ops::new(Rect::new(0, 0, w, h));
    if let Some(source) = mirror {
        ops.push(Op::Fill(ops.bounds, 0xff000000), 0);
        let frozen = frozen.filter(|_| !session_lock::locked(st)).map(|(tex, (w, h), content)| {
            let mut frozen = Ops::new(Rect::new(0, 0, w, h));
            frozen.texture(tex, (w, h), frozen.bounds, content);
            frozen
        });
        if let Some(shown) = frozen.or_else(|| output_ops(st, source, scene)) {
            let (target, size) = (ops.bounds, shown.bounds);
            let scale = (f64::from(target.w) / f64::from(size.w)).min(f64::from(target.h) / f64::from(size.h));
            let fitted = size.scaled(scale);
            let (dx, dy) = ((target.w - fitted.w) / 2, (target.h - fitted.h) / 2);
            ops.extend(shown, |r| {
                let r = r.scaled(scale);
                Rect { x: r.x + dx, y: r.y + dy, ..r }
            });
        }
        return Some(ops);
    }
    push_items(st, scene, view, &mut ops);
    ops.split = ops.ops.len();
    ops.cull();
    let cursor = cursor::item(st, id);
    push_items(st, cursor.as_slice(), view, &mut ops);
    Some(ops)
}

pub fn workspace_area(o: &output::Output) -> Rect {
    Rect { x: o.usable.x - o.rect.x, y: o.usable.y - o.rect.y, ..o.usable }.scaled(o.scale)
}

fn workspace_ops(st: &State, id: OutputId, ops: &Ops) -> Option<Ops> {
    let area = workspace_area(output::find(st, id)?);
    let mut cropped = Ops::new(Rect::new(0, 0, area.w, area.h));
    let shift = |r: Rect| Rect { x: r.x - area.x, y: r.y - area.y, ..r };
    for (i, mut op) in ops.ops.iter().copied().enumerate() {
        if i == ops.split {
            cropped.split = cropped.ops.len();
        }
        match &mut op {
            Op::Fill(rect, _) => *rect = shift(*rect).intersect(cropped.bounds),
            Op::Texture { dst, clip, .. } => (*dst, *clip) = (shift(*dst), shift(*clip).intersect(cropped.bounds)),
        }
        cropped.push_from(op, ops.contents[i].1, ops.sources[i].clone(), ops.opaque[i]);
    }
    Some(cropped)
}

fn window_ops(st: &mut State, key: Key) -> Option<Ops> {
    let scale = st.surfaces.get(&key)?.preferred_scale;
    let g = scene::geometry(st, key);
    let size = g.scaled(scale);
    let mut ops = Ops::new(Rect::new(0, 0, size.w, size.h));
    push_surface(st, key, (-g.x, -g.y), ops.bounds, (Rect::default(), scale), &mut ops);
    ops.split = ops.ops.len();
    if let Some(((wx, wy), (px, py))) = scene::geometry_origin(st, key).zip(st.seat.pointer())
        && let Some(pointer) = cursor_ops(st, scale)
    {
        let at = |p: f64, w: i32, h: i32| ((p - f64::from(w)) * scale).round() as i32 - h;
        let (dx, dy) = (at(px, wx, pointer.hotspot.0), at(py, wy, pointer.hotspot.1));
        ops.extend(pointer, |r| Rect { x: r.x + dx, y: r.y + dy, ..r });
    }
    Some(ops)
}

pub fn cursor_ops(st: &mut State, scale: f64) -> Option<Ops> {
    st.seat.pointer()?;
    match st.cursor {
        cursor::Cursor::Hidden => None,
        cursor::Cursor::Named(name) => {
            let image = st.cursor_theme.image(name, scale)?;
            let mut ops = Ops::new(Rect::new(0, 0, image.pixels.width, image.pixels.height));
            ops.hotspot = image.hotspot;
            push_items(st, &[Item::Image { image, dst: ops.bounds }], (Rect::default(), 1.0), &mut ops);
            Some(ops)
        }
        cursor::Cursor::Surface { key, hotspot } => {
            let s = st.surfaces.get(&key)?;
            let size = Rect::new(0, 0, s.size().0, s.size().1).scaled(scale);
            let mut ops = Ops::new(Rect::new(0, 0, size.w, size.h));
            push_surface(st, key, (0, 0), ops.bounds, (Rect::default(), scale), &mut ops);
            let hotspot = Rect::new(hotspot.0, hotspot.1, 0, 0).scaled(scale);
            ops.hotspot = (hotspot.x, hotspot.y);
            Some(ops)
        }
    }
}

pub fn freeze_mirrors(st: &mut State, freeze: bool) {
    let mirrors: Vec<(OutputId, OutputId)> =
        st.outputs.iter().filter_map(|o| Some((o.id, o.mirror?))).filter(|_| freeze).collect();
    for o in &mut st.outputs {
        if let Some((tex, ..)) = o.frozen.take() {
            st.renderer.free(tex);
        }
    }
    let scene = scene::build(st, false);
    for (id, source) in mirrors {
        let captured = output_ops(st, source, &scene).and_then(|ops| {
            let (w, h) = ops.size();
            let mut pixels = vec![0; (w * h) as usize];
            let frame = gfx::Frame { size: (w, h), transform: 0 };
            st.renderer.render(&ops.ops, frame, Destination::Memory(&mut pixels), None).ok()?;
            let tex = st.renderer.upload(None, &gfx::Pixels { data: pixels, width: w, height: h }).ok()?;
            Some((tex, (w, h), content_id()))
        });
        if let Some(o) = output::find_mut(st, id) {
            o.frozen = captured;
        }
    }
    st.render_dirty = true;
}

pub fn draw_into(st: &mut State, ops: &[Op], (w, h): (i32, i32), buffer: &crate::buffer::Buffer) -> bool {
    let frame = gfx::Frame { size: (w, h), transform: 0 };
    let Some(dmabuf) = buffer.dmabuf() else { return false };
    let target = target(&mut st.renderer, &mut st.capture_targets, buffer.serial, dmabuf);
    let Ok(target) = target.inspect_err(|e| log::warn!("cannot capture into dmabuf: {e}")) else { return false };
    let rendered = st.renderer.render(ops, frame, Destination::Texture(target), None);
    rendered.map(|fence| fence.into_iter().for_each(|f| gfx::attach_fence(dmabuf, f.as_fd()))).is_ok()
}

pub fn content_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    (1 << 63) | (NEXT.fetch_add(1, Relaxed) + 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Content {
    pub id: u64,
    pub version: u64,
    surface: Option<Key>,
}

impl Content {
    fn of(id: u64) -> Self {
        Self { id, version: 0, surface: None }
    }
}

pub fn partial(st: &State, ops: &Ops, i: usize, version: u64) -> Option<Rect> {
    let (area, content) = *ops.contents.get(i)?;
    let changed = st.surfaces.get(&content.surface?)?.changed_since(version)?;
    let Op::Texture { source: [sx, sy, sw, sh], dst, transform: 0, .. } = ops.ops[i] else { return None };
    if changed.is_empty() {
        return Some(changed);
    }
    let (fx, fy) = (f64::from(dst.w) / sw, f64::from(dst.h) / sh);
    let margin = if fx == 1.0 && fy == 1.0 { 0 } else { 1 };
    let x = |v: i32, f: fn(f64) -> f64| dst.x + f((f64::from(v) - sx) * fx) as i32;
    let y = |v: i32, f: fn(f64) -> f64| dst.y + f((f64::from(v) - sy) * fy) as i32;
    let (x0, y0) = (x(changed.x, f64::floor) - margin, y(changed.y, f64::floor) - margin);
    let (x1, y1) = (x(changed.right(), f64::ceil) + margin, y(changed.bottom(), f64::ceil) + margin);
    Some(Rect::new(x0, y0, x1 - x0, y1 - y0).intersect(area))
}

pub struct Ops {
    bounds: Rect,
    ops: Vec<Op>,
    contents: Vec<(Rect, Content)>,
    sources: Vec<Option<Rc<crate::buffer::Buffer>>>,
    opaque: Vec<bool>,
    split: usize,
    pub hotspot: (i32, i32),
}

impl Ops {
    fn new(bounds: Rect) -> Self {
        let (ops, contents, sources, opaque) = (vec![], vec![], vec![], vec![]);
        Self { bounds, ops, contents, sources, opaque, split: usize::MAX, hotspot: (0, 0) }
    }

    pub fn size(&self) -> (i32, i32) {
        (self.bounds.w, self.bounds.h)
    }

    fn with_hole(&self, i: usize) -> Self {
        const HOLE: u64 = u64::MAX - 1;
        let mut holed = Self {
            bounds: self.bounds,
            ops: self.ops.clone(),
            contents: self.contents.clone(),
            sources: self.sources.clone(),
            opaque: self.opaque.clone(),
            split: self.split,
            hotspot: self.hotspot,
        };
        if let (Some(op), Some(content)) = (holed.ops.get_mut(i), holed.contents.get_mut(i)) {
            let area = match *op {
                Op::Fill(rect, _) => rect,
                Op::Texture { dst, clip, .. } => dst.intersect(clip),
            };
            *op = Op::Fill(area, 0xff00_0000);
            *content = (content.0, Content::of(HOLE));
            holed.sources[i] = None;
        }
        holed
    }

    fn len(&self, cursor: bool) -> usize {
        if cursor { self.ops.len() } else { self.split.min(self.ops.len()) }
    }

    pub fn shown(&self, cursor: bool) -> (&[Op], &[(Rect, Content)]) {
        let len = self.len(cursor);
        (&self.ops[..len], &self.contents[..len])
    }

    fn extend(&mut self, other: Ops, place: impl Fn(Rect) -> Rect) {
        let all = other.ops.into_iter().zip(other.contents).zip(other.sources).zip(other.opaque);
        for (((mut op, content), source), opaque) in all {
            match &mut op {
                Op::Fill(rect, _) => *rect = place(*rect).intersect(self.bounds),
                Op::Texture { dst, clip, .. } => (*dst, *clip) = (place(*dst), place(*clip).intersect(self.bounds)),
            }
            self.push_from(op, content.1, source, opaque);
        }
    }

    fn push(&mut self, op: Op, content: u64) {
        let opaque = matches!(op, Op::Fill(_, color) if color >> 24 == 0xff);
        self.push_from(op, Content::of(content), None, opaque);
    }

    fn cull(&mut self) {
        const JOINT: usize = 64;
        const OCCLUDERS: usize = 16;
        let end = self.split.min(self.ops.len());
        let mut occluders: Vec<Rect> = vec![];
        let mut above = geom::Region::default();
        let mut keep = vec![true; self.ops.len()];
        for i in (0..end).rev() {
            let area = self.contents[i].0;
            let alone = occluders.iter().any(|o| o.intersect(area) == area);
            if alone || end <= JOINT && above.covers(area) {
                keep[i] = false;
            } else if self.opaque[i] && occluders.len() < OCCLUDERS {
                occluders.push(area);
                above.add(area);
            }
        }
        fn retain<T>(v: &mut Vec<T>, keep: &[bool]) {
            let mut keep = keep.iter().copied();
            v.retain(|_| keep.next().unwrap_or(true));
        }
        retain(&mut self.ops, &keep);
        retain(&mut self.contents, &keep);
        retain(&mut self.sources, &keep);
        retain(&mut self.opaque, &keep);
        self.split = self.split.saturating_sub(keep[..end].iter().filter(|k| !**k).count());
    }

    fn texture(&mut self, tex: TexId, (w, h): (i32, i32), dst: Rect, content: u64) {
        let source = [0.0, 0.0, f64::from(w), f64::from(h)];
        self.push(Op::Texture { tex, source, transform: 0, dst, clip: dst, alpha: 1.0, opaque: false }, content);
    }

    fn push_from(&mut self, op: Op, content: Content, source: Option<Rc<crate::buffer::Buffer>>, opaque: bool) {
        let area = match op {
            Op::Fill(rect, _) => rect,
            Op::Texture { dst, clip, .. } => dst.intersect(clip),
        };
        let area = area.intersect(self.bounds);
        if area.is_empty() {
            return;
        }
        self.sources.push(source);
        self.opaque.push(opaque);
        self.ops.push(op);
        self.contents.push((area, content));
    }
}

enum Reason {
    Capture,
    Lock,
    Feedback(Key),
    Frame(Key),
    Fifo(Key),
}

fn reasons<'a>(st: &'a State, output: OutputId, floating: &'a Floating) -> impl Iterator<Item = Reason> + 'a {
    let mirror = output::find(st, output).is_none_or(|o| o.mirror.is_some());
    let vblanks = st.backend.vblank_events(output);
    let global = [(capture::wants(st, output), Reason::Capture), (session_lock::announcing(st), Reason::Lock)];
    let surfaces = st.surfaces.iter().filter(move |_| !mirror).filter_map(move |(&k, s)| {
        if !floating.on(k, s, output) || session_lock::hides(st, k) {
            return None;
        }
        match () {
            () if !s.feedbacks.is_empty() => Some(Reason::Feedback(k)),
            () if !vblanks && !s.callbacks.is_empty() => Some(Reason::Frame(k)),
            () if !vblanks && s.barrier.iter().any(|b| b.0 == output) => Some(Reason::Fifo(k)),
            () => None,
        }
    });
    global.into_iter().filter_map(|(on, reason)| on.then_some(reason)).chain(surfaces)
}

fn waiting(st: &State, output: OutputId, floating: &Floating) -> bool {
    reasons(st, output, floating).next().is_some()
}

fn idle_reasons(st: &State, output: OutputId, floating: &Floating) -> Vec<String> {
    let exe = |k: Key| {
        let exe = st.clients.get(&k.0).map_or("?", |c| c.exe.as_str());
        exe.rsplit('/').next().unwrap_or(exe).to_owned()
    };
    let mut names: Vec<String> = reasons(st, output, floating)
        .map(|reason| match reason {
            Reason::Capture => "capture".into(),
            Reason::Lock => "lock".into(),
            Reason::Feedback(k) => format!("{}[feedback]", exe(k)),
            Reason::Frame(k) => format!("{}[frame]", exe(k)),
            Reason::Fifo(k) => format!("{}[fifo]", exe(k)),
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    if names.is_empty() {
        names.push("other".into());
    }
    names
}

pub struct Floating {
    keys: Vec<Key>,
    pointer: Option<OutputId>,
}

impl Floating {
    pub fn of(st: &State) -> Self {
        let cursor = match st.cursor {
            cursor::Cursor::Surface { key, .. } => Some(key),
            _ => None,
        };
        let roleless = st.surfaces.iter().filter(|(_, s)| matches!(s.role, Role::None)).map(|(&k, _)| k);
        let keys = cursor.into_iter().chain(crate::dnd::icon_key(st)).chain(roleless).collect();
        let under = st.seat.pointer().and_then(|(x, y)| output::at(st, x, y));
        let pointer = under.or_else(|| st.outputs.iter().find(|o| o.in_layout())).map(|o| o.id);
        Self { keys, pointer }
    }

    fn on(&self, key: Key, s: &surface::Surface, output: OutputId) -> bool {
        match s.outputs.is_empty() {
            false => s.outputs.contains(&output),
            true => self.pointer == Some(output) && self.keys.contains(&key),
        }
    }

    fn hidden(&self, key: Key, s: &surface::Surface) -> bool {
        s.outputs.is_empty() && !self.keys.contains(&key)
    }
}

type Overlay = (usize, Rc<crate::buffer::Buffer>, (i32, i32));

const OVERLAY_MIN: i32 = 256 * 256;

fn overlay_candidate(
    st: &State,
    id: OutputId,
    ops: &Ops,
    len: usize,
    frame: gfx::Frame,
) -> std::result::Result<Overlay, &'static str> {
    if frame.transform != 0 {
        return Err("output transformed");
    }
    let full = Rect::new(0, 0, frame.size.0, frame.size.1);
    let mut above: Vec<Rect> = vec![];
    let mut why = "no dmabuf";
    for i in (0..len).rev() {
        let area = match ops.ops[i] {
            Op::Fill(rect, _) => rect,
            Op::Texture { dst, clip, .. } => dst.intersect(clip),
        };
        let found = || {
            let buffer = ops.sources[i].clone().ok_or("no buffer")?;
            let dmabuf = buffer.dmabuf().ok_or("not a dmabuf")?;
            let Op::Texture { dst, clip, alpha, source, transform, .. } = ops.ops[i] else {
                return Err("not a texture");
            };
            let (w, h) = buffer.size();
            let checks = [
                (transform == 0, "transformed"),
                (source == [0.0, 0.0, f64::from(w), f64::from(h)], "cropped"),
                ((dst.w, dst.h) == (w, h), "scaled"),
                (ops.opaque[i] && alpha >= 1.0, "translucent"),
                (clip.intersect(dst) == dst, "clipped"),
                (full.intersect(dst) == dst && dst != full, "off or covering the output"),
                (above.iter().all(|r| r.intersect(dst).is_empty()), "covered"),
                (w * h >= OVERLAY_MIN, "small"),
            ];
            if let Some(&(_, why)) = checks.iter().find(|c| !c.0) {
                return Err(why);
            }
            let at = (dst.x, dst.y);
            match st.backend.can_overlay(id, buffer.serial, dmabuf, at) {
                true => Ok((i, buffer.clone(), at)),
                false => Err("refused by the plane"),
            }
        };
        match found() {
            Ok(found) => return Ok(found),
            Err("no buffer" | "not a dmabuf" | "not a texture") => {}
            Err(e) => why = e,
        }
        if !area.is_empty() {
            above.push(area);
        }
    }
    Err(why)
}

fn scanout_candidate(ops: &Ops, len: usize, frame: gfx::Frame) -> Option<(Rc<crate::buffer::Buffer>, (i32, i32))> {
    let (op, buffer) = ops.ops[..len].last().zip(ops.sources[..len].last())?;
    let opaque = ops.opaque[len - 1];
    let buffer = buffer.clone().filter(|b| opaque && b.dmabuf().is_some() && frame.transform == 0)?;
    let Op::Texture { dst, clip, alpha, source, transform: 0, .. } = *op else { return None };
    let full = Rect::new(0, 0, frame.size.0, frame.size.1);
    let (w, h) = buffer.size();
    let whole = source == [0.0, 0.0, f64::from(w), f64::from(h)];
    if !(whole && alpha >= 1.0 && clip.intersect(dst) == dst && full.intersect(dst) == dst) {
        return None;
    }
    if dst == full {
        return Some((buffer, (0, 0)));
    }
    let black = |op: &Op| match *op {
        Op::Fill(rect, color) => color & 0x00ff_ffff == 0 || dst.intersect(rect) == rect,
        Op::Texture { dst: d, clip: c, .. } => dst.intersect(d.intersect(c)) == d.intersect(c),
    };
    let unscaled = (dst.w, dst.h) == (w, h);
    (unscaled && ops.ops[..len - 1].iter().all(black)).then_some((buffer, (dst.x, dst.y)))
}

fn cursor_image(st: &mut State, id: OutputId, (cw, ch): (i32, i32)) -> Option<(u64, Rc<gfx::Pixels>, (i32, i32))> {
    let o = output::find(st, id).filter(|o| o.transform == 0)?;
    let (rect, scale) = (o.rect, o.scale);
    let fits = |w: i32, h: i32| w <= cw && h <= ch;
    match cursor::item(st, id)? {
        Item::Image { image, dst }
            if (dst.w, dst.h) == (image.pixels.width, image.pixels.height) && fits(dst.w, dst.h) =>
        {
            Some((image.id, image.pixels.clone(), (dst.x, dst.y)))
        }
        Item::Surface { key, origin, .. } => {
            let s = st.surfaces.get(&key).filter(|s| s.transform == 0)?;
            let buffer = s.buffer.clone()?;
            let ((w, h), (sw, sh)) = (buffer.size(), s.size());
            let physical = |v: i32| (f64::from(v) * scale).round() as i32;
            if (physical(sw), physical(sh)) != (w, h) || !fits(w, h) {
                return None;
            }
            let content = content_key(key, s.drawn);
            let pixels = match &st.cursor_cache {
                Some((cached, pixels)) if *cached == content => pixels.clone(),
                _ => {
                    let shm = buffer.shm()?;
                    let mut data = vec![0; (w * h) as usize];
                    data.chunks_mut(w as usize).zip(0..).for_each(|(row, y)| gfx::Source::read_row(shm, 0, y, row));
                    let pixels = Rc::new(gfx::Pixels { data, width: w, height: h });
                    st.cursor_cache = Some((content, pixels.clone()));
                    pixels
                }
            };
            Some((content, pixels, (physical(origin.0 - rect.x), physical(origin.1 - rect.y))))
        }
        _ => None,
    }
}

fn target(renderer: &mut Renderer, targets: &mut HashMap<u64, TexId>, serial: u64, dmabuf: &Dmabuf) -> Result<TexId> {
    Ok(match targets.entry(serial) {
        Entry::Occupied(e) => *e.get(),
        Entry::Vacant(e) => *e.insert(renderer.import(dmabuf, true)?),
    })
}

pub fn content_key(key: Key, drawn: u64) -> u64 {
    (key.0 << 40) ^ (u64::from(key.1) << 20) ^ drawn
}

fn push_surface(st: &mut State, key: Key, (x, y): (i32, i32), clip: Rect, view: (Rect, f64), ops: &mut Ops) {
    let Some(surface) = st.surfaces.get(&key) else { return };
    let ((w, h), source, transform, alpha) = (surface.size(), surface.source(), surface.transform, surface.alpha);
    let content = Content { id: content_key(key, 0), version: surface.drawn, surface: Some(key) };
    let (children, below) = (surface.children.clone(), surface.below.min(surface.children.len()));
    let (buffer, opaque) = (surface.buffer.clone(), surface.opaque());
    let push_children = |st: &mut State, ops: &mut Ops, children: &[u32]| {
        for &child in children {
            let child = (key.0, child);
            if let Some(&Role::Subsurface { x: cx, y: cy, .. }) = st.role(child) {
                push_surface(st, child, (x + cx, y + cy), clip, view, ops);
            }
        }
    };
    push_children(st, ops, &children[..below]);
    if let Some(tex) = buffer.as_ref().and_then(|buffer| buffer.texture(&mut st.renderer)) {
        let dst = Rect::new(x - view.0.x, y - view.0.y, w, h).scaled(view.1);
        ops.push_from(Op::Texture { tex, source, transform, dst, clip, alpha, opaque }, content, buffer, opaque);
    }
    push_children(st, ops, &children[below..]);
}

fn disconnect_faulted(st: &mut State) {
    let faulted: Vec<_> =
        st.surfaces.iter().filter(|(_, s)| s.buffer.as_ref().is_some_and(|b| b.faulted())).map(|(k, _)| k.0).collect();
    for c in faulted {
        client::fail(st, c, wire::Error::new(1, wire::wl_display::error::IMPLEMENTATION, "shm pool was truncated"));
    }
}

pub fn deadline(st: &State) -> Option<Instant> {
    schedule(st).filter_map(|o| o.1).chain(st.hidden_tick).min()
}

fn cursor_sync(st: &mut State) {
    let moved = st.seat.moved_at.take();
    let ids: Vec<(OutputId, bool)> =
        st.outputs.iter().map(|o| (o.id, o.enabled && !o.off && o.mirror.is_none())).collect();
    for (id, live) in ids {
        let Some(size) = st.backend.cursor_size(id) else { continue };
        let image = cursor_image(st, id, size).filter(|_| live);
        let cursor = image.as_ref().map(|(key, pixels, position)| Cursor {
            key: *key,
            pixels: &pixels.data,
            size: (pixels.width, pixels.height),
            position: *position,
        });
        let update = st.backend.set_cursor(id, cursor);
        let Some(o) = st.outputs.iter_mut().find(|o| o.id == id) else { continue };
        o.cursor_direct = live && update != CursorUpdate::Atomic;
        if matches!(update, CursorUpdate::Updated(_)) && o.vrr && live {
            (o.cursor_refresh, o.dirty) = (true, true);
        }
        if update == CursorUpdate::Deferred {
            st.seat.moved_at = st.seat.moved_at.or(moved);
        }
        if let CursorUpdate::Updated(took) = update {
            st.profile.cursor(id, &o.info.name, moved.map_or(took, |m| m.elapsed()));
        }
    }
}

const HIDDEN_PERIOD: Duration = Duration::from_millis(25);

fn hidden_surfaces(st: &mut State, now: Instant, floating: &Floating) {
    let pending = |s: &surface::Surface| !s.callbacks.is_empty() || !s.feedbacks.is_empty() || !s.barrier.is_empty();
    let hidden: Vec<Key> =
        st.surfaces.iter().filter(|&(&k, s)| floating.hidden(k, s) && pending(s)).map(|(&k, _)| k).collect();
    let hidden: Vec<Key> = hidden.into_iter().filter(|&k| !session_lock::hides(st, k)).collect();
    let mut waiting = vec![];
    for key in hidden {
        let configuring = crate::xdg::configuring(st, key);
        let Some(s) = st.surfaces.get_mut(&key) else { continue };
        let feedbacks = std::mem::take(&mut s.feedbacks);
        if !s.barrier.is_empty() || (configuring && !s.callbacks.is_empty()) {
            waiting.push((key, configuring));
        }
        if !feedbacks.is_empty() {
            surface::discard(st, key.0, feedbacks);
        }
    }
    if waiting.is_empty() {
        st.hidden_tick = None;
        return;
    }
    if now < *st.hidden_tick.get_or_insert(now + HIDDEN_PERIOD) {
        return;
    }
    st.hidden_tick = None;
    let time = st.time();
    for (key, configuring) in waiting {
        let callbacks = match st.surfaces.get_mut(&key) {
            Some(s) if configuring => std::mem::take(&mut s.callbacks),
            _ => vec![],
        };
        callbacks.into_iter().for_each(|callback| base::callback_done(st, key.0, callback, time));
        crate::commit::lift(st, key);
    }
}

fn request_vblanks(st: &mut State, floating: &Floating) {
    let ids: Vec<OutputId> =
        st.outputs.iter().filter(|o| o.enabled && !o.off && o.mirror.is_none()).map(|o| o.id).collect();
    for id in ids {
        let waits = |(&k, s): (&Key, &surface::Surface)| {
            let refresh = !s.callbacks.is_empty() || s.barrier.iter().any(|b| b.0 == id);
            refresh && floating.on(k, s, id) && !session_lock::hides(st, k)
        };
        if st.backend.vblank_events(id) && st.surfaces.iter().any(waits) && !st.backend.request_vblank(id) {
            output::find_mut(st, id).into_iter().for_each(|o| o.dirty = true);
        }
    }
}

pub fn vblank(st: &mut State, output: OutputId, vblank: backend::Flip) {
    let (now_sec, now_nsec) = crate::monotonic();
    let at = Instant::now() - std::time::Duration::new(now_sec, now_nsec).saturating_sub(vblank.time);
    if let Some(o) = output::find_mut(st, output) {
        o.next_vblank = Some(at + o.period());
    }
    let floating = Floating::of(st);
    let keys: Vec<Key> = st
        .surfaces
        .iter()
        .filter(|&(&k, s)| !s.callbacks.is_empty() && floating.on(k, s, output))
        .map(|(&k, _)| k)
        .filter(|&k| !session_lock::hides(st, k))
        .collect();
    let time = st.time();
    for key in keys {
        let callbacks = st.surfaces.get_mut(&key).map(|s| std::mem::take(&mut s.callbacks)).unwrap_or_default();
        callbacks.into_iter().for_each(|callback| base::callback_done(st, key.0, callback, time));
    }
    crate::commit::vblank(st, output);
}

fn schedule(st: &State) -> impl Iterator<Item = (OutputId, Option<Instant>)> {
    let dirty = st.outputs.iter().filter(|o| o.enabled && !o.off && o.dirty && st.backend.ready(o.id));
    dirty.map(|o| (o.id, o.render_at(tearing(st, o.id))))
}

fn tearing(st: &State, output: OutputId) -> bool {
    let Some(rect) = output::find(st, output).map(|o| o.rect) else { return false };
    let tears = |w| st.windows.get(w).is_some_and(|&k| tree_tears(st, k));
    st.shell.shown.windows.iter().any(|p| p.fullscreen && p.rect.intersect(rect) == p.rect && tears(&p.window))
}

fn tree_tears(st: &State, key: Key) -> bool {
    let Some(s) = st.surfaces.get(&key) else { return false };
    s.tearing || s.children.iter().any(|&c| tree_tears(st, (key.0, c)))
}

pub fn frame_done(st: &mut State, output: OutputId, flip: Option<backend::Flip>) {
    use wire::wp_presentation_feedback::{self as feedback, kind};
    gpu_done(st);
    let (now_sec, now_nsec) = crate::monotonic();
    let now = std::time::Duration::new(now_sec, now_nsec);
    let flipped = flip.map(|flip| Instant::now() - now.saturating_sub(flip.time));
    let late = |o: &mut output::Output| o.aimed.take().zip(flipped).is_some_and(|(a, f)| f > a + o.period() / 2);
    let missed = output::find_mut(st, output).is_some_and(late);
    st.profile.presented(output, missed);
    let Some(o) = output::find_mut(st, output) else { return };
    o.frames += 1;
    let period = o.period();
    o.latch.flipped(missed, period);
    let margins = o.latch.margins();
    st.profile.latch(output, margins);
    let Some(o) = output::find_mut(st, output) else { return };
    if let Some(flipped) = flipped {
        o.next_vblank = Some(flipped + o.period());
    }
    let msc = flip.map_or(o.frames, |f| f.sequence);
    let (refresh, vrr) = (1_000_000_000_000u64.checked_div(o.info.mode.refresh.into()).unwrap_or(0) as u32, o.vrr);
    let pacing = match (refresh, vrr) {
        (0, _) => 0,
        (_, true) => kind::VARIABLE_RATE,
        (_, false) => kind::FIXED_RATE,
    };
    let vsync = if tearing(st, output) { 0 } else { kind::VSYNC };
    let hardware = flip.map_or(0, |_| vsync | kind::HW_CLOCK | kind::HW_COMPLETION);
    callbacks_done(st, output);
    let presented = flip.map_or(now, |f| f.time);
    let (sec, nsec) = (presented.as_secs(), presented.subsec_nanos());
    for ((c, id), _, zero_copy) in st.presented_feedback.extract_if(.., |p| p.1 == output) {
        let Some(client) = st.clients.get_mut(&c) else { continue };
        let Some(fb) = client.get(id).map(|o| o.obj) else { continue };
        for (wl_output, _) in client.outputs().into_iter().filter(|o| o.1 == Some(output)) {
            feedback::sync_output(&mut client.out, fb, wl_output.id);
        }
        let flags = hardware | if fb.version >= 3 { pacing } else { 0 } | if zero_copy { kind::ZERO_COPY } else { 0 };
        let refresh = if fb.version == 1 && vrr { 0 } else { refresh };
        let ((hi, lo), (msc_hi, msc_lo)) = (((sec >> 32) as u32, sec as u32), ((msc >> 32) as u32, msc as u32));
        feedback::presented(&mut client.out, fb, hi, lo, nsec, refresh, msc_hi, msc_lo, flags);
        client.delete(id);
    }
    crate::commit::presented(st, output);
}

pub fn callbacks_done(st: &mut State, output: OutputId) {
    let time = st.time();
    for ((c, callback), _) in st.presented.extract_if(.., |p| p.1 == output).collect::<Vec<_>>() {
        base::callback_done(st, c, callback, time);
    }
}
