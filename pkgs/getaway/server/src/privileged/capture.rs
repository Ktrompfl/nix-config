use crate::{
    ClientId, Key, State,
    buffer::Buffer,
    output,
    privileged::{foreign_toplevel, session_lock, workspaces},
    render,
};
use backend::OutputId;
use gfx::{Destination, Op, ReadbackId};
use rustix::event::epoll::{self, EventData, EventFlags};
use std::{os::fd::OwnedFd, rc::Rc};
use wire::*;
use wm::WindowId;

const FORMATS: [(u32, u32); 2] = [(0x3432_5258, wl_shm::format::XRGB8888), (0x3432_5241, wl_shm::format::ARGB8888)];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Output(OutputId),
    Window(WindowId),
    Workspace(u64),
    Cursor(Key),
    Gone,
}

pub struct Session {
    obj: Obj,
    source: Source,
    cursors: bool,
    size: (i32, i32),
    damage: Vec<wm::Rect>,
    tracker: output::Damage,
    frame: Option<u32>,
    readback: Option<(ReadbackId, (i32, i32))>,
}

pub struct Frame {
    session: u32,
    obj: Obj,
    buffer: Option<Rc<Buffer>>,
    captured: bool,
    reading: Option<Reading>,
}

struct Reading {
    id: ReadbackId,
    damage: Vec<wm::Rect>,
    fence: Option<(u64, OwnedFd)>,
}

impl ext_output_image_capture_source_manager_v1::Handler for State {
    fn create_source(&mut self, cx: Cx, source: Obj, output: u32) {
        let found = self.client(cx.client).output(output).map_or(Source::Gone, Source::Output);
        self.set((cx.client, source.id), found);
    }
}

impl ext_foreign_toplevel_image_capture_source_manager_v1::Handler for State {
    fn create_source(&mut self, cx: Cx, source: Obj, toplevel_handle: u32) {
        let found = foreign_toplevel::source_of(self, (cx.client, toplevel_handle));
        self.set((cx.client, source.id), found.unwrap_or(Source::Gone));
    }
}

impl blit_workspace_image_capture_source_manager_v1::Handler for State {
    fn create_source(&mut self, cx: Cx, source: Obj, handle: u32) {
        let found = workspaces::name_of(self, (cx.client, handle)).map(|name| workspace(&name));
        self.set((cx.client, source.id), found.unwrap_or(Source::Gone));
    }
}

pub fn workspace(name: &str) -> Source {
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(name, &mut hasher);
    Source::Workspace(std::hash::Hasher::finish(&hasher))
}

fn workspace_output(st: &State, source: Source) -> Option<&output::Output> {
    let w = st.shell.workspaces.iter().find(|w| workspace(&w.name) == source)?;
    output::find(st, w.output?).filter(|o| o.enabled)
}

pub fn shown_workspace(st: &State, o: OutputId) -> Option<Source> {
    st.shell.workspaces.iter().find(|w| w.active && w.output == Some(o)).map(|w| workspace(&w.name))
}

pub fn watched(st: &State, source: Source) -> bool {
    !sessions(st, |s| s.source == source).is_empty()
}

pub fn workspaces_changed(st: &mut State) {
    let moved = |s: &Session| source_size(st, s.source).is_some_and(|size| size != s.size);
    let resized = sessions(st, |s| matches!(s.source, Source::Workspace(_)) && moved(s));
    resized.into_iter().for_each(|k| constrain(st, k));
}

fn capture_source(st: &State, key: Key) -> Source {
    st.get(key).copied().unwrap_or(Source::Gone)
}

fn sessions(st: &State, f: impl Fn(&Session) -> bool) -> Vec<Key> {
    st.states::<Session>().filter(|s| f(s.2)).map(|(c, obj, _)| (c, obj.id)).collect()
}

impl ext_image_copy_capture_manager_v1::Handler for State {
    fn create_session(&mut self, cx: Cx, session: Obj, source: u32, options: u32) -> Res {
        use ext_image_copy_capture_manager_v1::options::PAINT_CURSORS;
        if options & !PAINT_CURSORS != 0 {
            return Err(cx.error(ext_image_copy_capture_manager_v1::error::INVALID_OPTION, "unknown capture options"));
        }
        create_session(self, cx, session, capture_source(self, (cx.client, source)), options & PAINT_CURSORS != 0);
        Ok(())
    }

    fn create_pointer_cursor_session(&mut self, cx: Cx, session: Obj, source: u32, _: u32) {
        let source = capture_source(self, (cx.client, source));
        let image = placement(self, source).and_then(|(_, scale)| render::cursor_ops(self, scale));
        let size = image.map_or((1, 1), |ops| ops.size());
        let cursor = CursorSession { obj: session, source, size, shown: None, captured: false };
        self.set((cx.client, session.id), cursor);
        self.render_dirty = true;
    }
}

pub struct CursorSession {
    obj: Obj,
    source: Source,
    size: (i32, i32),
    shown: Option<((i32, i32), (i32, i32))>,
    captured: bool,
}

impl ext_image_copy_capture_cursor_session_v1::Handler for State {
    fn get_capture_session(&mut self, cx: Cx, session: Obj) -> Res {
        let Some(cursor) = self.get_mut::<CursorSession>(cx.key()) else { return Ok(()) };
        if std::mem::replace(&mut cursor.captured, true) {
            let code = ext_image_copy_capture_cursor_session_v1::error::DUPLICATE_SESSION;
            return Err(cx.error(code, "capture session already created"));
        }
        create_session(self, cx, session, Source::Cursor(cx.key()), false);
        Ok(())
    }
}

pub fn cursors(st: &mut State) {
    let keys: Vec<Key> = st.states::<CursorSession>().map(|(c, obj, _)| (c, obj.id)).collect();
    if keys.is_empty() {
        return;
    }
    let locked = session_lock::locked(st);
    for key in keys {
        let Some(&CursorSession { source, .. }) = st.get(key) else { continue };
        let image = render::ops(st, Source::Cursor(key), &[]).filter(|_| !locked);
        let shown = image.as_ref().zip(st.seat.pointer()).and_then(|(i, (x, y))| {
            let (bounds, ((ox, oy), scale)) = (source_size(st, source)?, placement(st, source)?);
            let at = |v: f64, origin: i32| ((v - f64::from(origin)) * scale).round() as i32;
            let position = (at(x, ox), at(y, oy));
            let image = wm::Rect::new(position.0 - i.hotspot.0, position.1 - i.hotspot.1, i.size().0, i.size().1);
            let visible = !image.intersect(wm::Rect::new(0, 0, bounds.0, bounds.1)).is_empty();
            visible.then_some((position, i.hotspot))
        });
        let Some(cursor) = st.get_mut::<CursorSession>(key) else { continue };
        let (obj, old) = (cursor.obj, std::mem::replace(&mut cursor.shown, shown));
        cursor.size = image.as_ref().map_or(cursor.size, |i| i.size());
        st.send(key.0, |out| match (old, shown) {
            (Some(_), None) => ext_image_copy_capture_cursor_session_v1::leave(out, obj),
            (old, Some((position, hotspot))) => {
                if old.is_none() {
                    ext_image_copy_capture_cursor_session_v1::enter(out, obj);
                }
                if old.is_none_or(|o| o.0 != position) {
                    ext_image_copy_capture_cursor_session_v1::position(out, obj, position.0, position.1);
                }
                if old.is_none_or(|o| o.1 != hotspot) {
                    ext_image_copy_capture_cursor_session_v1::hotspot(out, obj, hotspot.0, hotspot.1);
                }
            }
            (None, None) => {}
        });
        if let Some(ops) = image {
            frames(st, Source::Cursor(key), &ops);
        }
    }
}

pub fn cursor_scale(st: &State, key: Key) -> Option<f64> {
    placement(st, st.get::<CursorSession>(key)?.source).map(|(_, scale)| scale)
}

fn create_session(st: &mut State, cx: Cx, obj: Obj, source: Source, cursors: bool) {
    let (damage, tracker) = Default::default();
    let session = Session { obj, source, cursors, size: (0, 0), damage, tracker, frame: None, readback: None };
    st.set((cx.client, obj.id), session);
    constrain(st, (cx.client, obj.id));
}

fn stop(st: &mut State, key: Key) {
    let Some(s) = st.get_mut::<Session>(key) else { return };
    s.source = Source::Gone;
    let obj = s.obj;
    st.send(key.0, |out| ext_image_copy_capture_session_v1::stopped(out, obj));
    if let Some((frame, _)) = pending(st, key) {
        finish(st, frame, Err(ext_image_copy_capture_frame_v1::failure_reason::STOPPED));
    }
}

fn source_size(st: &State, source: Source) -> Option<(i32, i32)> {
    match source {
        Source::Output(o) => output::find(st, o).filter(|o| o.enabled).map(|o| o.frame().logical_size()),
        Source::Window(w) => {
            let key = *st.windows.get(&w)?;
            let size = crate::scene::geometry(st, key).scaled(st.surfaces.get(&key)?.preferred_scale);
            Some((size.w, size.h))
        }
        Source::Workspace(_) => workspace_output(st, source).map(render::workspace_area).map(|r| (r.w, r.h)),
        Source::Cursor(key) => st.get::<CursorSession>(key).map(|c| c.size),
        Source::Gone => None,
    }
}

fn placement(st: &State, source: Source) -> Option<((i32, i32), f64)> {
    match source {
        Source::Output(o) => output::find(st, o).map(|o| ((o.rect.x, o.rect.y), o.scale)),
        Source::Window(w) => {
            let key = *st.windows.get(&w)?;
            Some((crate::scene::geometry_origin(st, key)?, st.surfaces.get(&key)?.preferred_scale))
        }
        Source::Workspace(_) => workspace_output(st, source).map(|o| ((o.usable.x, o.usable.y), o.scale)),
        _ => None,
    }
}

fn constrain(st: &mut State, key: Key) {
    let Some(&Session { obj, source, .. }) = st.get(key) else { return };
    let Some((w, h)) = source_size(st, source) else { return stop(st, key) };
    st.get_mut::<Session>(key).into_iter().for_each(|s| (s.size, s.damage) = ((w, h), vec![wm::Rect::new(0, 0, w, h)]));
    let device = st.renderer.render_node().to_ne_bytes();
    let modifiers = |format: u32| -> Vec<u8> {
        let formats = st.renderer.target_formats().iter().filter(|f| f.0 == format);
        formats.flat_map(|f| f.1.to_ne_bytes()).collect()
    };
    let formats: Vec<(u32, u32, Vec<u8>)> = FORMATS.iter().map(|&(drm, shm)| (drm, shm, modifiers(drm))).collect();
    st.send(key.0, |out| {
        ext_image_copy_capture_session_v1::buffer_size(out, obj, w as u32, h as u32);
        for (drm, shm, modifiers) in &formats {
            ext_image_copy_capture_session_v1::shm_format(out, obj, *shm);
            if !modifiers.is_empty() {
                ext_image_copy_capture_session_v1::dmabuf_format(out, obj, *drm, modifiers);
            }
        }
        ext_image_copy_capture_session_v1::dmabuf_device(out, obj, &device);
        ext_image_copy_capture_session_v1::done(out, obj);
    });
}

impl ext_image_copy_capture_session_v1::Handler for State {
    fn create_frame(&mut self, cx: Cx, frame: Obj) -> Res {
        let Some(s) = self.get_mut::<Session>(cx.key()) else { return Ok(()) };
        if s.frame.replace(frame.id).is_some() {
            let code = ext_image_copy_capture_session_v1::error::DUPLICATE_FRAME;
            return Err(cx.error(code, "a frame is already pending"));
        }
        let frame_state = Frame { session: cx.obj.id, obj: frame, buffer: None, captured: false, reading: None };
        self.set((cx.client, frame.id), frame_state);
        Ok(())
    }
}

pub fn session_gone(st: &mut State, c: ClientId, session: Session) {
    if let Some(frame) = session.frame {
        fail_frame(st, (c, frame), ext_image_copy_capture_frame_v1::failure_reason::STOPPED);
    }
    if let Some((id, _)) = session.readback {
        st.renderer.free_readback(id);
    }
}

pub fn frame_gone(st: &mut State, key: Key, frame: Frame) {
    if let Some(s) = st.get_mut::<Session>((key.0, frame.session)).filter(|s| s.frame == Some(key.1)) {
        s.frame = None;
    }
}

fn uncaptured(st: &mut State, cx: Cx) -> Result<Option<&mut Frame>, Error> {
    match st.get_mut::<Frame>(cx.key()) {
        Some(f) if f.captured => {
            Err(cx.error(ext_image_copy_capture_frame_v1::error::ALREADY_CAPTURED, "frame was already captured"))
        }
        frame => Ok(frame),
    }
}

impl ext_image_copy_capture_frame_v1::Handler for State {
    fn attach_buffer(&mut self, cx: Cx, buffer: u32) -> Res {
        let buffer = self.get::<Rc<Buffer>>((cx.client, buffer)).cloned();
        if let Some(frame) = uncaptured(self, cx)? {
            frame.buffer = buffer;
        }
        Ok(())
    }

    fn damage_buffer(&mut self, cx: Cx, x: i32, y: i32, width: i32, height: i32) -> Res {
        if uncaptured(self, cx)?.is_some() && (x < 0 || y < 0 || width <= 0 || height <= 0) {
            return Err(cx.error(ext_image_copy_capture_frame_v1::error::INVALID_BUFFER_DAMAGE, "invalid damage"));
        }
        Ok(())
    }

    fn capture(&mut self, cx: Cx) -> Res {
        use ext_image_copy_capture_frame_v1::failure_reason::{BUFFER_CONSTRAINTS, STOPPED};
        let Some(frame) = uncaptured(self, cx)? else { return Ok(()) };
        let Some(buffer) = frame.buffer.clone() else {
            return Err(cx.error(ext_image_copy_capture_frame_v1::error::NO_BUFFER, "no buffer attached"));
        };
        frame.captured = true;
        let owner = (cx.client, frame.session);
        let reason = match self.get::<Session>(owner).filter(|s| s.frame == Some(cx.obj.id)).map(|s| (s.source, s.size))
        {
            None | Some((Source::Gone, _)) => Some(STOPPED),
            Some((_, size)) if !fits(self, &buffer, size) => Some(BUFFER_CONSTRAINTS),
            Some(_) => None,
        };
        match reason {
            Some(reason) => finish(self, cx.key(), Err(reason)),
            None => self.render_dirty = true,
        }
        Ok(())
    }
}

fn fits(st: &State, buffer: &Buffer, size: (i32, i32)) -> bool {
    let formats = FORMATS.map(|f| f.0);
    buffer.size() == size
        && match (buffer.shm(), buffer.dmabuf()) {
            (Some(shm), _) => shm.stride() == size.0 as usize * 4,
            (_, Some(dmabuf)) => {
                formats.contains(&dmabuf.format)
                    && st.renderer.target_formats().contains(&(dmabuf.format, dmabuf.modifier))
                    && dmabuf.planes.len() == 1
            }
            _ => false,
        }
}

fn pending(st: &State, session: Key) -> Option<(Key, Rc<Buffer>)> {
    let key = (session.0, st.get::<Session>(session)?.frame?);
    let frame = st.get::<Frame>(key).filter(|f| f.captured && f.reading.is_none())?;
    Some((key, frame.buffer.clone()?))
}

fn finish(st: &mut State, key: Key, result: Result<Vec<wm::Rect>, u32>) {
    let Some(frame) = st.get_mut::<Frame>(key) else { return };
    let obj = frame.obj;
    frame.buffer = None;
    frame.reading = None;
    let (sec, nsec) = crate::monotonic();
    st.send(key.0, |out| match result {
        Ok(d) => {
            ext_image_copy_capture_frame_v1::transform(out, obj, wl_output::transform::NORMAL);
            d.iter().for_each(|d| ext_image_copy_capture_frame_v1::damage(out, obj, d.x, d.y, d.w, d.h));
            ext_image_copy_capture_frame_v1::presentation_time(out, obj, (sec >> 32) as u32, sec as u32, nsec);
            ext_image_copy_capture_frame_v1::ready(out, obj);
        }
        Err(reason) => ext_image_copy_capture_frame_v1::failed(out, obj, reason),
    });
}

fn fail_frame(st: &mut State, frame: Key, reason: u32) {
    if st.get::<Frame>(frame).is_some_and(|f| f.captured && f.buffer.is_some()) {
        finish(st, frame, Err(reason));
    }
}

fn deliver(st: &mut State, session: Key, ops: &[Op], size: (i32, i32)) {
    let Some((frame, buffer)) = pending(st, session) else { return };
    if st.get::<Session>(session).is_some_and(|s| s.size != size) {
        constrain(st, session);
        return finish(st, frame, Err(ext_image_copy_capture_frame_v1::failure_reason::BUFFER_CONSTRAINTS));
    }
    if buffer.shm().is_some() {
        return read_back(st, session, frame, ops, size);
    }
    let drawn = render::draw_into(st, ops, size, &buffer);
    let damage = st.get_mut::<Session>(session).map_or_else(Default::default, |s| std::mem::take(&mut s.damage));
    let failed = ext_image_copy_capture_frame_v1::failure_reason::UNKNOWN;
    finish(st, frame, if drawn { Ok(damage) } else { Err(failed) });
}

fn readback_target(st: &mut State, session: Key, size: (i32, i32)) -> Option<ReadbackId> {
    let current = st.get::<Session>(session)?.readback;
    if let Some((id, at)) = current {
        if at == size {
            return Some(id);
        }
        st.renderer.free_readback(id);
    }
    let id = st.renderer.readback(size).inspect_err(|e| log::warn!("cannot capture into memory: {e}")).ok();
    st.get_mut::<Session>(session)?.readback = id.map(|id| (id, size));
    id
}

fn read_back(st: &mut State, session: Key, frame: Key, ops: &[Op], size: (i32, i32)) {
    let failed = ext_image_copy_capture_frame_v1::failure_reason::UNKNOWN;
    let Some(id) = readback_target(st, session, size) else { return finish(st, frame, Err(failed)) };
    let target = gfx::Frame { size, transform: 0 };
    let rendered = st.renderer.render(ops, target, Destination::Readback(id), None);
    let Ok(fence) = rendered.inspect_err(|e| log::warn!("cannot capture into memory: {e}")) else {
        return finish(st, frame, Err(failed));
    };
    let damage = st.get_mut::<Session>(session).map_or_else(Default::default, |s| std::mem::take(&mut s.damage));
    let fence = fence.and_then(|fence| {
        let token = st.next_id();
        let flags = EventFlags::IN | EventFlags::ONESHOT;
        epoll::add(&st.epoll, &fence, EventData::new_u64(token), flags)
            .inspect_err(|e| log::warn!("cannot watch capture fence: {e}"))
            .ok()
            .map(|()| (token, fence))
    });
    let watched = fence.is_some();
    if let Some(f) = st.get_mut::<Frame>(frame) {
        f.reading = Some(Reading { id, damage, fence });
    }
    if !watched {
        readbacks(st);
    }
}

pub fn is_fence(st: &State, token: u64) -> bool {
    st.states::<Frame>()
        .any(|(_, _, f)| f.reading.as_ref().and_then(|r| r.fence.as_ref()).is_some_and(|f| f.0 == token))
}

pub fn readbacks(st: &mut State) {
    st.renderer.poll();
    let renderer = &st.renderer;
    let done: Vec<Key> = st
        .states::<Frame>()
        .filter(|(_, _, f)| f.reading.as_ref().is_some_and(|r| renderer.read(r.id).is_some()))
        .map(|(c, obj, _)| (c, obj.id))
        .collect();
    for key in done {
        let Some(frame) = st.get_mut::<Frame>(key) else { continue };
        let (Some(reading), Some(buffer)) = (frame.reading.take(), frame.buffer.clone()) else { continue };
        let written = buffer
            .shm()
            .zip(st.renderer.read(reading.id))
            .is_some_and(|(shm, pixels)| shm.write_from(pixels, buffer.size().0 as usize, 0, 0));
        let failed = ext_image_copy_capture_frame_v1::failure_reason::UNKNOWN;
        finish(st, key, if written { Ok(reading.damage) } else { Err(failed) });
    }
}

pub fn gpu_lost(st: &mut State) {
    st.each(|_, _, s: &mut Session| {
        (s.readback, s.damage) = (None, vec![wm::Rect::new(0, 0, s.size.0, s.size.1)]);
    });
    let reading = st.states::<Frame>().filter(|(_, _, f)| f.reading.is_some()).map(|(c, obj, _)| (c, obj.id));
    for frame in reading.collect::<Vec<_>>() {
        finish(st, frame, Err(ext_image_copy_capture_frame_v1::failure_reason::UNKNOWN));
    }
}

fn due(st: &State, key: Key) -> bool {
    st.get::<Session>(key).is_some_and(|s| !s.damage.is_empty()) && pending(st, key).is_some()
}

fn on(st: &State, output: OutputId) -> Vec<Key> {
    let workspace = shown_workspace(st, output);
    sessions(st, |s| s.source == Source::Output(output) || Some(s.source) == workspace)
}

pub fn wants(st: &State, output: OutputId) -> bool {
    on(st, output).into_iter().any(|k| due(st, k))
}

pub fn pending_on(st: &State, output: OutputId) -> bool {
    on(st, output).into_iter().any(|k| pending(st, k).is_some())
}

pub fn frames(st: &mut State, source: Source, ops: &render::Ops) {
    track(st, source, ops);
    deliver_due(st, source, ops);
}

pub fn track(st: &mut State, source: Source, ops: &render::Ops) {
    for key in sessions(st, |s| s.source == source) {
        let Some(s) = st.get_mut::<Session>(key) else { continue };
        let (_, contents) = ops.shown(s.cursors);
        let mut tracker = std::mem::take(&mut s.tracker);
        let changed = tracker.update(contents, |i, version| render::partial(st, ops, i, version));
        let Some(s) = st.get_mut::<Session>(key) else { continue };
        s.tracker = tracker;
        s.damage.extend(changed);
        s.damage = output::disjoint(std::mem::take(&mut s.damage));
    }
}

pub fn deliver_due(st: &mut State, source: Source, ops: &render::Ops) {
    for key in sessions(st, |s| s.source == source) {
        let Some(&Session { cursors, .. }) = st.get(key) else { continue };
        if due(st, key) {
            deliver(st, key, ops.shown(cursors).0, ops.size());
        }
    }
}

pub fn window_frames(st: &mut State) {
    if session_lock::locked(st) {
        return;
    }
    let mut due = vec![];
    for key in sessions(st, |s| matches!(s.source, Source::Window(_))) {
        let Some(&Session { source: source @ Source::Window(window), .. }) = st.get(key) else { continue };
        if !st.windows.contains_key(&window) {
            constrain(st, key);
        } else if pending(st, key).is_some() && !due.contains(&source) {
            due.push(source);
        }
    }
    for source in due {
        if let Some(ops) = render::ops(st, source, &[]) {
            frames(st, source, &ops);
        }
    }
}

pub fn outputs_changed(st: &mut State) {
    let gone = sessions(st, |s| matches!(s.source, Source::Output(_)) && source_size(st, s.source).is_none());
    gone.into_iter().for_each(|k| constrain(st, k));
}

pub fn source_gone(st: &mut State, source: Source) {
    sessions(st, |s| s.source == source).into_iter().for_each(|k| constrain(st, k));
}

pub fn toplevel_closed(st: &mut State, w: WindowId) {
    let gone = Source::Window(w);
    st.each(|_, _, s: &mut Source| {
        if *s == gone {
            *s = Source::Gone;
        }
    });
    sessions(st, |s| s.source == gone).into_iter().for_each(|k| stop(st, k));
}
