#![forbid(unsafe_code)]

mod backend;
mod event;
mod inputs;
mod outputs;
mod session;

pub use backend::*;
use drm::Device as _;
use drm::control::{AtomicCommitFlags, Device as _, Event as DrmEvent, connector, framebuffer, plane, property};
pub use event::*;
pub use inputs::*;
use outputs::*;
pub use outputs::{Scanout, edid_identity};
use rustix::event::{PollFd, PollFlags, Timespec};
use session::Shared;
use std::{
    collections::{HashMap, HashSet},
    error::Error,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    path::Path,
    time::{Duration, Instant},
};

mod planes;
pub use planes::{Client, Layer, Planes, assign};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Kms {
    session: Shared,
    card: Card,
    gbm: gbm::Device<Card>,
    input: Option<Inputs>,
    seat_fd: Option<OwnedFd>,
    uevents: Option<OwnedFd>,
    device: u64,
    formats: Vec<(u32, u64)>,
    outputs: Vec<Output>,
    events: Vec<Event>,
    active: bool,
    next_id: OutputId,
    next_serial: u64,
    clients: HashMap<u64, planes::ClientFb>,
    handles: planes::Handles,
    rejected: HashSet<u64>,
    overlay_rejected: HashSet<u64>,
    dead: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Front {
    Slot(usize),
    Client(u64),
}

pub enum Primary<'a> {
    Slot(usize, Option<OwnedFd>),
    Client(Client<'a>),
    Keep,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CursorUpdate {
    Atomic,
    Unchanged,
    Deferred,
    Updated(Duration),
}

#[derive(Clone, Copy)]
pub struct CursorImage<'a> {
    pub key: u64,
    pub pixels: &'a [u32],
    pub size: (i32, i32),
    pub position: (i32, i32),
}

impl Kms {
    pub fn open(config: Config, render_node: u64, formats: &[(u32, u64)], use_seat: bool) -> Result<Self> {
        Self::open_card(config, &card_path(render_node)?, formats, use_seat)
    }

    pub fn open_card(config: Config, path: &Path, formats: &[(u32, u64)], use_seat: bool) -> Result<Self> {
        let session = Shared::default();
        let card = match use_seat {
            true => Card(session.open_seat(path)?),
            false => Card(rustix::fs::open(path, rustix::fs::OFlags::RDWR | rustix::fs::OFlags::CLOEXEC, 0.into())?),
        };
        rustix::fs::fcntl_setfl(&card.0, rustix::fs::fcntl_getfl(&card.0)? | rustix::fs::OFlags::NONBLOCK)?;
        card.set_client_capability(drm::ClientCapability::UniversalPlanes, true)?;
        card.set_client_capability(drm::ClientCapability::Atomic, true)?;
        let gbm = gbm::Device::new(Card(card.0.try_clone()?))?;
        let input = use_seat.then(|| Inputs::open(session.clone(), config)).transpose()?;
        let seat_fd = session.fd();
        let uevents = session::uevent_socket().inspect_err(|e| log::warn!("no hotplug events: {e}")).ok();
        let (outputs, events, formats) = (vec![], vec![], formats.to_vec());
        let device = rustix::fs::fstat(&card.0).map_or(0, |s| s.st_rdev);
        let mut kms = Self {
            device,
            session,
            card,
            gbm,
            input,
            seat_fd,
            uevents,
            formats,
            outputs,
            events,
            active: true,
            next_id: 0,
            next_serial: 0,
            clients: HashMap::new(),
            handles: HashMap::new(),
            rejected: HashSet::new(),
            overlay_rejected: HashSet::new(),
            dead: vec![],
        };
        kms.scan()?;
        Ok(kms)
    }

    fn output(&self, id: OutputId) -> Option<&Output> {
        self.outputs.iter().find(|o| o.id == id)
    }

    pub fn size(&self, id: OutputId) -> (i32, i32) {
        self.output(id).map_or((0, 0), |o| (o.mode.size().0.into(), o.mode.size().1.into()))
    }

    pub fn next_buffer(&self, id: OutputId) -> Option<(usize, &Scanout)> {
        let o = self.output(id)?;
        let free = |i: usize| ![o.front, o.pending].contains(&Some(Front::Slot(i)));
        (0..o.buffers.len()).find(|&i| free(i)).map(|i| (i, &o.buffers[i]))
    }

    pub fn present(
        &mut self,
        id: OutputId,
        primary: Primary,
        cursor: Option<CursorImage>,
        overlay: Option<Client>,
        tearing: bool,
    ) -> Result<()> {
        let index = self.outputs.iter().position(|o| o.id == id).ok_or("unknown output")?;
        let overlay_fb = match overlay {
            Some(image) => Some((self.import(image.key, image.dmabuf, true)?, image)),
            None => None,
        };
        let placed = match &primary {
            Primary::Client(client) => Some((client.at, size(client.dmabuf))),
            Primary::Keep => Some(self.outputs[index].primary_rect),
            Primary::Slot(..) => None,
        };
        let (framebuffer, shown, fence) = self.primary(index, primary)?;
        let in_fence = fence.as_ref().map(|f| property::Value::SignedRange(f.as_raw_fd().into()));
        let modeset = self.outputs[index].modeset;
        let others = if modeset { self.foreign_planes(index) } else { vec![] };
        let o = &mut self.outputs[index];
        let cursor = match (cursor, o.cursor.as_mut()) {
            (Some(c), Some(plane)) => Some((plane.framebuffer(c.key, c.pixels, c.size)?, c.position)),
            _ => None,
        };
        let gamma = o.pending_gamma.take();
        let (w, h) = o.mode.size();
        let rect = placed.unwrap_or(((0, 0), (w.into(), h.into())));
        let overlay_state = overlay.map(|image| (image.key, image.at));
        let planes_kept = rect == o.primary_rect && overlay_state.is_none() && o.overlay_shown.is_none();
        if tearing && !modeset && planes_kept && cursor == o.committed_cursor && gamma.is_none() {
            match flip_async(&self.card, o, framebuffer, in_fence) {
                Ok(()) => {
                    o.pending = Some(shown);
                    return Ok(());
                }
                Err(e) => log::debug!("async flip refused, flipping on vblank: {e}"),
            }
        }
        let mut request = Request::new(o);
        let mut flags = AtomicCommitFlags::PAGE_FLIP_EVENT | AtomicCommitFlags::NONBLOCK;
        let mut blobs = vec![];
        if modeset {
            let blob = match mode_blob(&self.card, &o.mode) {
                Ok(blob) => blob,
                Err(e) => {
                    o.pending_gamma = gamma;
                    return Err(e);
                }
            };
            blobs.push(blob);
            request.modeset(o, blob, o.vrr);
            request.set(o.crtc, "DEGAMMA_LUT", property::Value::Blob(0));
            request.set(o.crtc, "CTM", property::Value::Blob(0));
            request.set(o.crtc, "GAMMA_LUT", property::Value::Blob(o.gamma_blob.into()));
            for &(plane, fb, crtc) in &others {
                request.0.add_property(plane, fb, property::Value::Framebuffer(None));
                request.0.add_property(plane, crtc, property::Value::CRTC(None));
            }
            flags |= AtomicCommitFlags::ALLOW_MODESET;
        }
        request.place(o.plane, Some((framebuffer, o.crtc)), rect.0, rect.1);
        if let Some(fence) = in_fence {
            request.set(o.plane, "IN_FENCE_FD", fence);
        }
        if let Some(plane) = &o.overlay {
            match overlay_fb {
                Some((fb, image)) => {
                    request.place(plane.plane, Some((fb, o.crtc)), image.at, size(image.dmabuf));
                    if let Some(none) = plane.blend_none {
                        request.set(plane.plane, "pixel blend mode", property::Value::UnsignedRange(none));
                    }
                }
                None if modeset || o.overlay_shown.is_some() => request.place(plane.plane, None, (0, 0), (0, 0)),
                None => {}
            }
        }
        let legacy = o.legacy_cursor.usable;
        if let Some(plane) = o.cursor.as_ref().filter(|_| !legacy || modeset) {
            let (fb, position) = cursor.map_or((None, (0, 0)), |(fb, position)| (Some((fb, o.crtc)), position));
            request.place(plane.plane, fb, position, plane.size);
        }
        let gamma_blob = match &gamma {
            Some(ramps) => match gamma_blob(&self.card, o.gamma_size, ramps.as_deref()) {
                Ok(blob) => Some(blob),
                Err(e) => {
                    log::warn!("cannot set gamma on output {}: {e}", o.id);
                    self.events.push(Event::Output(OutputEvent::GammaFailed(o.id)));
                    None
                }
            },
            None => None,
        };
        if let Some(blob) = gamma_blob {
            request.set(o.crtc, "GAMMA_LUT", property::Value::Blob(blob.into()));
            blobs.extend(Some(u64::from(blob)).filter(|&b| b != 0));
        }
        if let Err(e) = self.card.atomic_commit(flags, request.0) {
            let errno = e.raw_os_error().map(rustix::io::Errno::from_raw_os_error);
            let invalid = matches!(errno, Some(rustix::io::Errno::INVAL | rustix::io::Errno::RANGE));
            match (overlay, shown) {
                (_, _) if !invalid || modeset => {}
                (Some(image), _) => drop(self.overlay_rejected.insert(image.key)),
                (None, Front::Client(key)) => drop(self.rejected.insert(key)),
                (None, Front::Slot(_)) => {}
            }
            blobs.into_iter().for_each(|b| drop(self.card.destroy_property_blob(b)));
            match gamma_blob.is_some() && invalid {
                true => self.events.push(Event::Output(OutputEvent::GammaFailed(o.id))),
                false => o.pending_gamma = o.pending_gamma.take().or(gamma),
            }
            return Err(e.into());
        }
        if let Some(blob) = gamma_blob {
            let old = std::mem::replace(&mut o.gamma_blob, blob);
            if old != 0 {
                let _ = self.card.destroy_property_blob(old.into());
            }
        }
        if modeset {
            let old = std::mem::replace(&mut o.mode_blob, blobs[0]);
            if old != 0 {
                let _ = self.card.destroy_property_blob(old);
            }
        }
        if (!legacy || modeset)
            && let Some(plane) = o.cursor.as_mut()
        {
            plane.committed(cursor.is_some());
        }
        if legacy && modeset {
            o.legacy_cursor = LegacyCursor { usable: true, unknown: cursor.is_some(), ..Default::default() };
        }
        let client = |s: Option<Front>| matches!(s, Some(Front::Client(_)));
        let overlay_at = |s: Option<(u64, (i32, i32))>| s.map(|s| s.1);
        o.reconfiguring = modeset
            || rect != o.primary_rect
            || client(Some(shown)) != client(o.front)
            || overlay_at(overlay_state) != overlay_at(o.overlay_shown);
        if modeset || overlay_state != o.overlay_shown {
            o.overlay_pending = Some(overlay_state.map(|s| s.0));
        }
        if modeset {
            (o.vblank_requested, o.vblanks_broken) = (false, false);
        }
        (o.pending, o.modeset, o.committed_cursor) = (Some(shown), false, cursor);
        (o.primary_rect, o.overlay_shown) = (rect, overlay_state);
        Ok(())
    }

    fn foreign_planes(&self, index: usize) -> Vec<(plane::Handle, property::Handle, property::Handle)> {
        let o = &self.outputs[index];
        let ours = self
            .outputs
            .iter()
            .flat_map(|o| [Some(o.plane), o.cursor.as_ref().map(|c| c.plane), o.overlay.as_ref().map(|p| p.plane)]);
        let ours: Vec<plane::Handle> = ours.flatten().collect();
        let planes = self.card.plane_handles().unwrap_or_default();
        let attached = |p: &plane::Handle| self.card.get_plane(*p).is_ok_and(|i| i.crtc() == Some(o.crtc));
        let handles =
            |p: plane::Handle| Some((p, property(&self.card, p, "FB_ID")?.0, property(&self.card, p, "CRTC_ID")?.0));
        planes.into_iter().filter(|p| !ours.contains(p) && attached(p)).filter_map(handles).collect()
    }

    fn import(&mut self, key: u64, dmabuf: &gfx::Dmabuf, overlay: bool) -> Result<framebuffer::Handle> {
        if let Some(fb) = self.clients.get(&key) {
            return Ok(fb.framebuffer);
        }
        let fb = planes::import(&self.card, dmabuf, &mut self.handles).inspect_err(|_| {
            match overlay {
                true => self.overlay_rejected.insert(key),
                false => self.rejected.insert(key),
            };
        })?;
        let framebuffer = fb.framebuffer;
        self.clients.insert(key, fb);
        Ok(framebuffer)
    }

    fn primary(&mut self, index: usize, primary: Primary) -> Result<(framebuffer::Handle, Front, Option<OwnedFd>)> {
        let (shown, fence) = match primary {
            Primary::Slot(slot, fence) => (Front::Slot(slot), fence),
            Primary::Client(client) => {
                self.import(client.key, client.dmabuf, false)?;
                (Front::Client(client.key), None)
            }
            Primary::Keep => (self.outputs[index].front.ok_or("nothing on screen")?, None),
        };
        let o = &self.outputs[index];
        let framebuffer = match shown {
            Front::Slot(slot) => o.buffers.get(slot).ok_or("unknown buffer")?.framebuffer,
            Front::Client(key) => self.clients.get(&key).ok_or("unknown client buffer")?.framebuffer,
        };
        let fence = match (fence, shown) {
            (Some(fence), Front::Slot(slot)) if !o.properties.contains_key(&(o.plane.into(), "IN_FENCE_FD")) => {
                gfx::attach_fence(&o.buffers[slot].dmabuf, fence.as_fd());
                None
            }
            (fence, _) => fence,
        };
        Ok((framebuffer, shown, fence))
    }

    pub fn can_scanout(&self, id: OutputId, Client { key, dmabuf, at }: Client) -> bool {
        self.output(id).is_some_and(|o| fits(o, dmabuf, at) && o.formats.contains(&(dmabuf.format, dmabuf.modifier)))
            && !self.rejected.contains(&key)
    }

    pub fn scanout_formats(&self, id: OutputId) -> Option<(u64, &[(u32, u64)])> {
        let o = self.output(id).filter(|o| o.enabled)?;
        Some((self.device, &o.formats))
    }

    pub fn has_front(&self, id: OutputId) -> bool {
        self.output(id).is_some_and(|o| o.front.is_some())
    }

    pub fn forget_clients(&mut self, dead: impl IntoIterator<Item = u64>) {
        self.dead.extend(dead);
        if self.dead.is_empty() {
            return;
        }
        let busy = self.scanned_out();
        for key in self.dead.extract_if(.., |k| !busy.contains(k)) {
            if let Some(fb) = self.clients.remove(&key) {
                planes::release(&self.card, fb, &mut self.handles);
            }
            self.rejected.remove(&key);
            self.overlay_rejected.remove(&key);
        }
    }

    fn disable(&mut self, index: usize) -> Result<()> {
        let o = &mut self.outputs[index];
        let mut request = Request::new(o);
        request.set(o.connector, "CRTC_ID", property::Value::CRTC(None));
        request.set(o.crtc, "ACTIVE", property::Value::Boolean(false));
        request.set(o.crtc, "MODE_ID", property::Value::Blob(0));
        let planes = [Some(o.plane), o.cursor.as_ref().map(|c| c.plane), o.overlay.as_ref().map(|p| p.plane)];
        for plane in planes.into_iter().flatten() {
            request.place(plane, None, (0, 0), (0, 0));
        }
        let request = request.0;
        o.committed_cursor = None;
        o.legacy_cursor = LegacyCursor { usable: o.legacy_cursor.usable, ..Default::default() };
        o.forget_planes();
        o.enabled = false;
        if self.active {
            self.card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, request)?;
        }
        let blob = std::mem::take(&mut o.mode_blob);
        if blob != 0 {
            let _ = self.card.destroy_property_blob(blob);
        }
        Ok(())
    }

    fn install(&mut self, index: usize, mut buffers: Vec<Scanout>) {
        let o = &mut self.outputs[index];
        destroy_buffers(&self.card, o);
        if o.cursor.is_none()
            && let Some(plane) = o.cursor_plane
        {
            let cap = |c| self.card.get_driver_capability(c).ok().map(|v| v as u32);
            let size = (
                cap(drm::DriverCapability::CursorWidth).unwrap_or(64),
                cap(drm::DriverCapability::CursorHeight).unwrap_or(64),
            );
            o.cursor = planes::CursorPlane::new(&self.card, &self.gbm, plane, size)
                .inspect_err(|e| log::warn!("{}: no cursor plane: {e}", o.name))
                .ok();
        }
        if self.outputs[index].overlay.is_none() {
            let claimed: Vec<plane::Handle> =
                self.outputs.iter().filter_map(|o| Some(o.overlay.as_ref()?.plane)).collect();
            let o = &mut self.outputs[index];
            if let Some(plane) = find_overlay(&self.card, o.crtc, &claimed) {
                collect_properties(&self.card, plane, &PLANE_PROPERTIES, &mut o.properties);
                collect_properties(&self.card, plane, &["pixel blend mode"], &mut o.properties);
                let blend_none = enum_value(&self.card, plane, "pixel blend mode", "None");
                o.overlay = Some(OverlayPlane { plane, formats: planes::formats(&self.card, plane), blend_none });
            }
        }
        let o = &mut self.outputs[index];
        for buffer in &mut buffers {
            self.next_serial += 1;
            buffer.serial = self.next_serial;
        }
        (o.buffers, o.front, o.pending, o.modeset) = (buffers, None, None, true);
    }

    fn readable(&self) -> [bool; 4] {
        let sources = [
            Some(self.card.as_fd()),
            self.input.as_ref().map(|i| i.as_fd()),
            self.seat_fd.as_ref().map(|fd| fd.as_fd()),
            self.uevents.as_ref().map(|fd| fd.as_fd()),
        ];
        let mut fds: Vec<PollFd> = sources.iter().flatten().map(|fd| PollFd::new(fd, PollFlags::IN)).collect();
        if rustix::event::poll(&mut fds, Some(&Timespec { tv_sec: 0, tv_nsec: 0 })).is_err() {
            return [true; 4];
        }
        let mut ready = fds.iter().map(|fd| !fd.revents().is_empty());
        sources.map(|fd| fd.is_some() && ready.next().unwrap_or(false))
    }

    fn scan(&mut self) -> Result<()> {
        let resources = self.card.resource_handles()?;
        let connected: Vec<connector::Info> = resources
            .connectors()
            .iter()
            .filter_map(|&c| self.card.get_connector(c, true).ok())
            .filter(|c| c.state() == connector::State::Connected && !c.modes().is_empty())
            .collect();
        for index in (0..self.outputs.len()).rev() {
            let o = &self.outputs[index];
            let same = |c: &&connector::Info| {
                c.handle() == o.connector && c.modes() == o.modes && edid(&self.card, c.handle()) == o.edid
            };
            if !connected.iter().any(|c| same(&c)) {
                let _ = self.disable(index);
                let output = self.outputs.remove(index);
                self.events.push(Event::Output(OutputEvent::Removed(output.id)));
                release(&self.card, output);
            }
        }
        for info in connected {
            if self.outputs.iter().any(|o| o.connector == info.handle()) {
                continue;
            }
            let used: Vec<_> = self.outputs.iter().map(|o| o.crtc).collect();
            match new_output(&self.card, &resources, &info, &used) {
                Ok(mut output) => {
                    self.next_id += 1;
                    output.id = self.next_id;
                    let info = output.info();
                    log::info!(
                        "output {} {} ({} {} {}): {:?}",
                        info.id,
                        info.name,
                        info.make,
                        info.model,
                        info.serial,
                        info.mode
                    );
                    self.events.push(Event::Output(OutputEvent::Added(info)));
                    self.outputs.push(output);
                }
                Err(e) => log::warn!("cannot use connector {:?}: {e}", info.handle()),
            }
        }
        Ok(())
    }

    fn dispatch_seat(&mut self, events: &mut Vec<Event>) {
        for active in self.session.changes() {
            self.active = active;
            self.input.iter_mut().for_each(|input| input.activate(active));
            for o in &mut self.outputs {
                o.forget_planes();
                o.modeset |= active;
            }
            events.push(Event::Session(active));
        }
    }

    pub fn outputs(&self) -> Vec<OutputInfo> {
        self.outputs.iter().map(Output::info).collect()
    }
}

impl Drop for Kms {
    fn drop(&mut self) {
        for o in self.outputs.drain(..) {
            release(&self.card, o);
        }
        for (_, fb) in self.clients.drain() {
            planes::release(&self.card, fb, &mut self.handles);
        }
        self.session.close();
    }
}

impl Backend for Kms {
    fn fds(&self) -> Vec<BorrowedFd<'_>> {
        let mut fds = vec![self.card.as_fd()];
        fds.extend(self.input.as_ref().map(|i| i.as_fd()));
        fds.extend(self.seat_fd.as_ref().map(|fd| fd.as_fd()));
        fds.extend(self.uevents.as_ref().map(|fd| fd.as_fd()));
        fds
    }

    fn dispatch(&mut self, readable: bool, events: &mut Vec<Event>) {
        events.append(&mut self.events);
        if !readable {
            return;
        }
        let ready = self.readable();
        if ready[2] {
            self.dispatch_seat(events);
        }
        if ready[0]
            && let Ok(drm_events) = self.card.receive_events()
        {
            for event in drm_events {
                match event {
                    DrmEvent::PageFlip(flip) => {
                        if let Some(o) = self.outputs.iter_mut().find(|o| o.crtc == flip.crtc) {
                            o.front = o.pending.take().or(o.front);
                            o.overlay_front = o.overlay_pending.take().unwrap_or(o.overlay_front);
                            let flip = Flip { time: flip.duration, sequence: flip.frame.into() };
                            events.push(Event::Frame { output: o.id, flip: Some(flip) });
                        }
                    }
                    DrmEvent::Vblank(vblank) => {
                        if let Some(o) = self.outputs.iter_mut().find(|o| o.crtc == vblank.crtc) {
                            o.vblank_requested = false;
                            let vblank = Flip { time: vblank.time, sequence: vblank.frame.into() };
                            events.push(Event::Vblank { output: o.id, vblank });
                        }
                    }
                    DrmEvent::Unknown(_) => {}
                }
            }
        }
        if ready[3] && self.uevents.as_ref().is_some_and(session::hotplugged) {
            if let Err(e) = self.scan() {
                log::error!("cannot read the connected outputs: {e}");
            }
            events.append(&mut self.events);
        }
        if ready[1]
            && let Some(Err(e)) = self.input.as_mut().map(|input| input.dispatch(events))
        {
            log::error!("cannot read input events: {e}");
        }
    }

    fn ready(&self, id: OutputId) -> bool {
        self.active && self.output(id).is_some_and(|o| o.enabled && o.pending.is_none() && !o.buffers.is_empty())
    }

    fn show(&mut self, id: OutputId, frame: Frame, compose: Compose) -> Result<Shown> {
        let overlay = match frame.planes {
            Planes::Scanout(client) if self.can_scanout(id, client) => {
                match self.present(id, Primary::Client(client), frame.cursor, None, frame.tearing) {
                    Ok(()) => return Ok(Shown::Scanout),
                    Err(e) => log::debug!("direct scanout refused, compositing: {e}"),
                }
                None
            }
            Planes::Overlay(_, client) => Some(client),
            Planes::Scanout(_) | Planes::Composed(_) => None,
        };
        if frame.keep && self.has_front(id) {
            return self.present(id, Primary::Keep, frame.cursor, overlay, frame.tearing).map(|()| Shown::Kept);
        }
        let Some((slot, scanout)) = self.next_buffer(id) else { return Ok(Shown::Nothing) };
        let fence = compose(Target::Dmabuf(scanout.serial, &scanout.dmabuf))?;
        self.present(id, Primary::Slot(slot, fence), frame.cursor, overlay, frame.tearing).map(|()| Shown::Composited)
    }

    fn forget(&mut self, serials: &[u64]) {
        self.forget_clients(serials.iter().copied())
    }

    fn configure(&mut self, id: OutputId, wanted: Option<Mode>, vrr: bool, enabled: bool) -> Result<()> {
        let Some(index) = self.outputs.iter().position(|o| o.id == id) else { return Ok(()) };
        let o = &self.outputs[index];
        let chosen = choose(o, wanted);
        let resized = chosen.size() != o.mode.size() || o.buffers.is_empty();
        let changed = mode(&chosen) != mode(&o.mode);
        let modeset = resized || changed || vrr != o.vrr || !o.enabled;
        if !enabled {
            (self.outputs[index].mode, self.outputs[index].vrr) = (chosen, vrr);
            if self.outputs[index].enabled {
                self.disable(index)?;
            }
            return Ok(());
        }
        let buffers = match resized {
            true => Some(allocate(&self.card, &self.gbm, o, chosen, &self.formats)?),
            false => None,
        };
        if modeset && self.active {
            let framebuffer = buffers.as_ref().unwrap_or(&o.buffers)[0].framebuffer;
            if let Err(e) = test_mode(&self.card, o, chosen, vrr, framebuffer) {
                buffers.into_iter().flatten().for_each(|b| drop(self.card.destroy_framebuffer(b.framebuffer)));
                return Err(format!("mode {:?} refused: {e}", mode(&chosen)).into());
            }
        }
        let o = &mut self.outputs[index];
        (o.mode, o.vrr) = (chosen, vrr);
        if let Some(buffers) = buffers {
            self.install(index, buffers);
        }
        let o = &mut self.outputs[index];
        o.enabled = true;
        o.modeset |= modeset;
        if changed {
            let info = o.info();
            self.events.push(Event::Output(OutputEvent::Changed(info)));
        }
        Ok(())
    }

    fn test(&self, id: OutputId, wanted: Option<Mode>, vrr: bool) -> Result<()> {
        let Some(o) = self.outputs.iter().find(|o| o.id == id) else { return Ok(()) };
        let chosen = choose(o, wanted);
        if !self.active || (o.enabled && mode(&chosen) == mode(&o.mode) && vrr == o.vrr) {
            return Ok(());
        }
        let buffers = match chosen.size() != o.mode.size() || o.buffers.is_empty() {
            true => Some(allocate(&self.card, &self.gbm, o, chosen, &self.formats)?),
            false => None,
        };
        let result = test_mode(&self.card, o, chosen, vrr, buffers.as_ref().unwrap_or(&o.buffers)[0].framebuffer);
        buffers.into_iter().flatten().for_each(|b| drop(self.card.destroy_framebuffer(b.framebuffer)));
        result.map_err(|e| format!("mode {:?} refused: {e}", mode(&chosen)).into())
    }

    fn cursor_size(&self, id: OutputId) -> Option<(i32, i32)> {
        let plane = self.output(id)?.cursor.as_ref()?;
        Some((plane.size.0 as i32, plane.size.1 as i32))
    }

    fn set_cursor(&mut self, id: OutputId, cursor: Option<CursorImage>) -> CursorUpdate {
        let active = self.active;
        let Some(o) = self.outputs.iter_mut().find(|o| o.id == id) else { return CursorUpdate::Atomic };
        let Some(plane) = o.cursor.as_mut().filter(|_| active && o.enabled && !o.modeset && o.legacy_cursor.usable)
        else {
            return CursorUpdate::Atomic;
        };
        let was = o.legacy_cursor;
        let (image, position) = match &cursor {
            Some(c) => (Some(c.key), Some(c.position)),
            None if was.image.is_none() && !was.unknown => return CursorUpdate::Unchanged,
            None => (was.image, None),
        };
        if !was.unknown && image == was.image && position == was.position {
            return CursorUpdate::Unchanged;
        }
        if o.reconfiguring && o.pending.is_some() {
            return CursorUpdate::Deferred;
        }
        let start = Instant::now();
        let result = (|| -> Result<()> {
            if let Some(c) = cursor.as_ref().filter(|c| was.unknown || was.image != Some(c.key)) {
                plane.framebuffer(c.key, c.pixels, c.size)?;
                #[allow(deprecated)]
                self.card.set_cursor2(o.crtc, Some(plane.written_buffer().ok_or("no cursor buffer")?), (0, 0))?;
                plane.committed(true);
            }
            let (w, h) = plane.size;
            #[allow(deprecated)]
            self.card.move_cursor(o.crtc, position.unwrap_or((-(w as i32), -(h as i32))))?;
            Ok(())
        })();
        let took = start.elapsed();
        if let Err(e) = result {
            log::warn!("{}: cursor updates go with page flips: {e}", o.name);
            o.legacy_cursor = LegacyCursor::default();
            return CursorUpdate::Atomic;
        }
        let slow = was.slow + u32::from(took > SLOW_CURSOR);
        o.legacy_cursor = LegacyCursor { usable: true, unknown: false, image, position, slow };
        if took > SLOW_CURSOR {
            log::debug!("{}: cursor update blocked for {took:?}", o.name);
        }
        if slow >= SLOW_CURSOR_LIMIT {
            log::warn!("{}: cursor updates keep blocking, they go with page flips", o.name);
            o.legacy_cursor = LegacyCursor::default();
        }
        CursorUpdate::Updated(took)
    }

    fn vblank_events(&self, id: OutputId) -> bool {
        self.active && self.output(id).is_some_and(|o| o.enabled && !o.modeset && !o.vblanks_broken)
    }

    fn can_overlay(&self, id: OutputId, Client { key, dmabuf, at }: Client) -> bool {
        let usable = |o: &Output| {
            let Some(plane) = &o.overlay else { return false };
            let opaque = plane.blend_none.is_some() || dmabuf.format as u8 == b'X';
            opaque && fits(o, dmabuf, at) && plane.formats.contains(&(dmabuf.format, dmabuf.modifier))
        };
        self.output(id).is_some_and(usable) && !self.rejected.contains(&key) && !self.overlay_rejected.contains(&key)
    }

    fn request_vblank(&mut self, id: OutputId) -> bool {
        if !self.vblank_events(id) {
            return false;
        }
        let Some(o) = self.outputs.iter_mut().find(|o| o.id == id) else { return false };
        if o.vblank_requested {
            return true;
        }
        let target = drm::VblankWaitTarget::Relative(1);
        match self.card.wait_vblank(target, drm::VblankWaitFlags::EVENT, o.pipe, u32::from(o.crtc) as usize) {
            Ok(_) => o.vblank_requested = true,
            Err(e) => {
                log::warn!("{}: no vblank events until the next modeset: {e}", o.name);
                o.vblanks_broken = true;
            }
        }
        o.vblank_requested
    }

    fn gamma_size(&self, id: OutputId) -> Option<u32> {
        self.output(id)?.gamma_size
    }

    fn scanout_formats(&self, output: OutputId) -> Option<(u64, Vec<(u32, u64)>)> {
        Kms::scanout_formats(self, output).map(|(device, formats)| (device, formats.to_vec()))
    }

    fn set_gamma(&mut self, id: OutputId, ramps: Option<Vec<u16>>) {
        if let Some(o) = self.outputs.iter_mut().find(|o| o.id == id) {
            o.pending_gamma = Some(ramps);
        }
    }

    fn needs_commit(&self, id: OutputId) -> bool {
        self.output(id).is_some_and(|o| o.pending_gamma.is_some())
    }

    fn scanned_out(&self) -> Vec<u64> {
        let primary = self.outputs.iter().flat_map(|o| [o.front, o.pending]).flatten().filter_map(|s| match s {
            Front::Client(key) => Some(key),
            Front::Slot(_) => None,
        });
        let overlay = self.outputs.iter().flat_map(|o| [o.overlay_front, o.overlay_pending.flatten()]).flatten();
        primary.chain(overlay).collect()
    }

    fn session(&self) -> bool {
        true
    }

    fn configure_inputs(&mut self, config: Config) {
        self.input.iter_mut().for_each(|input| input.configure(config.clone()));
    }

    fn inputs(&self) -> Vec<(DeviceKind, String)> {
        self.input.as_ref().map(Inputs::list).unwrap_or_default()
    }

    fn switch_vt(&mut self, vt: i32) {
        self.session.switch_vt(vt);
    }

    fn set_leds(&mut self, leds: Leds) {
        self.input.iter_mut().for_each(|input| input.set_leds(leds));
    }
}
