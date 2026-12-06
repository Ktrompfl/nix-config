use crate::{
    ClientId, Key, State,
    buffer::Buffer,
    dnd,
    privileged::capture,
    scene, seat, shell,
    surface::{self, Role, configure::Configures},
};
use std::{mem, rc::Rc};
use wire::*;
use wm::{Cause, OutputId, Placed, Rect, WindowId, WindowInfo};

const LIMIT: i32 = 1 << 24;
const MAX_TOKENS: usize = 256;
const MAX_CLIENT_TOKENS: usize = 16;

pub struct Toplevel {
    pub window: WindowId,
    xdg_surface: Obj,
    toplevel: Obj,
    info: WindowInfo,
    managed: Option<u64>,
    withdrawn: bool,
    fullscreen: Option<Option<OutputId>>,
    configures: Configures<Sent>,
    reconfigure: bool,
    decoration: Option<u32>,
    limits: [(i32, i32); 2],
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Sent {
    size: (i32, i32),
    bounds: (i32, i32),
    activated: bool,
    fullscreen: bool,
    suspended: bool,
}

pub struct Popup {
    pub parent: Option<u32>,
    xdg_surface: Obj,
    popup: Obj,
    positioner: Positioner,
    pub rect: Rect,
    pub grab: bool,
    configures: Configures<Rect>,
}

pub struct XdgSurface {
    wm_base: u32,
}

#[derive(Clone, Copy, Default)]
pub struct Positioner {
    size: (i32, i32),
    anchor_rect: Option<Rect>,
    anchor: u32,
    gravity: u32,
    offset: (i32, i32),
    adjust: u32,
    reactive: bool,
}

impl Positioner {
    fn anchor_point(&self) -> (i32, i32) {
        let ((ax, ay), a) = (edges(self.anchor), self.anchor_rect.unwrap_or_default());
        (a.x + a.w * (ax + 1) / 2, a.y + a.h * (ay + 1) / 2)
    }

    fn place(&self) -> Rect {
        let ((ax, ay), (gx, gy), (w, h)) = (self.anchor_point(), edges(self.gravity), self.size);
        let (x, y) = (ax - w * (1 - gx) / 2, ay - h * (1 - gy) / 2);
        Rect::new(x + self.offset.0, y + self.offset.1, w, h)
    }
}

fn flip(value: u32, horizontal: bool) -> u32 {
    let pairs: &[(u32, u32)] = if horizontal { &[(3, 4), (5, 7), (6, 8)] } else { &[(1, 2), (5, 6), (7, 8)] };
    pairs.iter().find_map(|&(a, b)| (value == a).then_some(b).or((value == b).then_some(a))).unwrap_or(value)
}

fn edges(value: u32) -> (i32, i32) {
    match value {
        1 => (0, -1),
        2 => (0, 1),
        3 => (-1, 0),
        4 => (1, 0),
        5 => (-1, -1),
        6 => (-1, 1),
        7 => (1, -1),
        8 => (1, 1),
        _ => (0, 0),
    }
}

impl xdg_wm_base::Handler for State {
    fn destroy(&mut self, cx: Cx) -> Res {
        let client = self.client(cx.client);
        let defunct = client.of(Interface::XdgWmBase).count() == 1 && client.of(Interface::XdgSurface).count() > 0;
        cx.error_if(defunct, xdg_wm_base::error::DEFUNCT_SURFACES, "xdg_wm_base destroyed before its surfaces")
    }

    fn create_positioner(&mut self, cx: Cx, id: Obj) {
        self.set((cx.client, id.id), Positioner::default());
    }

    fn get_xdg_surface(&mut self, cx: Cx, id: Obj, surface: u32) -> Res {
        let taken = self.client(cx.client).objects().any(|o| o.interface == Interface::XdgSurface && o.data == surface);
        let role = self.surfaces.get(&(cx.client, surface)).is_some_and(|s| !matches!(s.role, Role::None));
        cx.error_if(taken || role, xdg_wm_base::error::ROLE, "surface already has a role")?;
        self.client(cx.client).set_data(id.id, surface);
        self.set((cx.client, id.id), XdgSurface { wm_base: cx.obj.id });
        Ok(())
    }
}

pub fn clamp(v: i32) -> i32 {
    v.clamp(-LIMIT, LIMIT)
}

fn positioner(st: &mut State, cx: Cx) -> &mut Positioner {
    st.get_mut(cx.key()).expect("positioner object has state")
}

impl xdg_positioner::Handler for State {
    fn set_size(&mut self, cx: Cx, width: i32, height: i32) -> Res {
        cx.error_if(width <= 0 || height <= 0, xdg_positioner::error::INVALID_INPUT, "invalid size")?;
        positioner(self, cx).size = (clamp(width), clamp(height));
        Ok(())
    }

    fn set_anchor_rect(&mut self, cx: Cx, x: i32, y: i32, width: i32, height: i32) -> Res {
        cx.error_if(width < 0 || height < 0, xdg_positioner::error::INVALID_INPUT, "invalid size")?;
        positioner(self, cx).anchor_rect = Some(Rect::new(clamp(x), clamp(y), clamp(width), clamp(height)));
        Ok(())
    }

    fn set_anchor(&mut self, cx: Cx, anchor: u32) {
        positioner(self, cx).anchor = anchor;
    }

    fn set_gravity(&mut self, cx: Cx, gravity: u32) {
        positioner(self, cx).gravity = gravity;
    }

    fn set_constraint_adjustment(&mut self, cx: Cx, constraint_adjustment: u32) {
        positioner(self, cx).adjust = constraint_adjustment;
    }

    fn set_offset(&mut self, cx: Cx, x: i32, y: i32) {
        positioner(self, cx).offset = (clamp(x), clamp(y));
    }

    fn set_reactive(&mut self, cx: Cx) {
        positioner(self, cx).reactive = true;
    }
}

impl xdg_surface::Handler for State {
    fn destroy(&mut self, cx: Cx) -> Res {
        let defunct = xdg_surface::error::DEFUNCT_ROLE_OBJECT;
        cx.error_if(constructed(self, cx), defunct, "xdg_surface destroyed before its role object")
    }

    fn get_toplevel(&mut self, cx: Cx, toplevel: Obj) -> Res {
        unconstructed(self, cx)?;
        let window = WindowId(self.next_id());
        let t = Toplevel {
            window,
            xdg_surface: cx.obj,
            toplevel,
            info: WindowInfo::default(),
            managed: None,
            withdrawn: false,
            fullscreen: None,
            configures: Configures::default(),
            reconfigure: false,
            decoration: None,
            limits: [(0, 0); 2],
        };
        surface::assign_role(self, cx.surface(), Role::Toplevel(t)).map_err(|m| wm_error(self, cx.key(), ROLE, m))?;
        let capabilities = xdg_toplevel::wm_capabilities::FULLSCREEN.to_ne_bytes();
        self.send(cx.client, |out| xdg_toplevel::wm_capabilities(out, toplevel, &capabilities));
        self.windows.insert(window, cx.surface());
        Ok(())
    }

    fn get_popup(&mut self, cx: Cx, popup: Obj, parent: Option<u32>, positioner: u32) -> Res {
        unconstructed(self, cx)?;
        let parent = parent.and_then(|p| self.client(cx.client).get(p)).map(|o| o.data);
        let positioner = complete_positioner(self, cx.key(), positioner)?;
        let p = Popup {
            parent,
            xdg_surface: cx.obj,
            popup,
            positioner,
            rect: Rect::default(),
            grab: false,
            configures: Configures::default(),
        };
        surface::assign_role(self, cx.surface(), Role::Popup(p)).map_err(|m| wm_error(self, cx.key(), ROLE, m))?;
        self.popups.push(cx.surface());
        Ok(())
    }

    fn set_window_geometry(&mut self, cx: Cx, x: i32, y: i32, width: i32, height: i32) -> Res {
        cx.error_if(width <= 0 || height <= 0, xdg_surface::error::INVALID_SIZE, "invalid window geometry")?;
        let geometry = Rect::new(clamp(x), clamp(y), clamp(width), clamp(height));
        surface::with_pending(self, cx, None, |p| p.state.geometry = Some(geometry))
    }

    fn ack_configure(&mut self, cx: Cx, serial: u32) -> Res {
        cx.error_if(!constructed(self, cx), xdg_surface::error::NOT_CONSTRUCTED, "xdg_surface has no role object")?;
        let valid = match self.role_mut(cx.surface()) {
            Some(Role::Toplevel(t)) => t.configures.ack(serial),
            Some(Role::Popup(p)) => p.configures.ack(serial),
            _ => false,
        };
        cx.error_if(!valid, xdg_surface::error::INVALID_SERIAL, "invalid configure serial")
    }
}

fn constructed(st: &State, cx: Cx) -> bool {
    match st.role(cx.surface()) {
        Some(Role::Toplevel(t)) => t.xdg_surface == cx.obj,
        Some(Role::Popup(p)) => p.xdg_surface == cx.obj,
        _ => false,
    }
}

fn unconstructed(st: &State, cx: Cx) -> Res {
    let code = xdg_surface::error::ALREADY_CONSTRUCTED;
    cx.error_if(constructed(st, cx), code, "xdg_surface already has a role object")
}

const ROLE: u32 = xdg_wm_base::error::ROLE;

fn wm_error(st: &State, xdg_surface: Key, code: u32, message: &str) -> Error {
    let base = st.get::<XdgSurface>(xdg_surface).map_or(xdg_surface.1, |s| s.wm_base);
    Error::new(base, code, message)
}

pub fn check_commit(st: &State, key: Key, buffer: bool) -> Result<Option<u32>, Error> {
    let (obj, acked) = match st.role(key) {
        Some(Role::Toplevel(t)) if oversized(t) => {
            return Err(Error::new(t.toplevel.id, xdg_toplevel::error::INVALID_SIZE, "min size larger than max size"));
        }
        Some(Role::Toplevel(t)) => (t.xdg_surface, t.configures.acked()),
        Some(Role::Popup(p)) => (p.xdg_surface, p.configures.acked()),
        _ => return Ok(None),
    };
    match acked {
        None if buffer => Err(Error::new(obj.id, xdg_surface::error::UNCONFIGURED_BUFFER, "buffer before first ack")),
        acked => Ok(acked),
    }
}

fn oversized(t: &Toplevel) -> bool {
    let [min, max] = t.limits;
    (max.0 > 0 && min.0 > max.0) || (max.1 > 0 && min.1 > max.1)
}

fn complete_positioner(st: &State, xdg_surface: Key, positioner: u32) -> Result<Positioner, Error> {
    match st.get::<Positioner>((xdg_surface.0, positioner)) {
        Some(&p) if p.size.0 > 0 && p.anchor_rect.is_some() => Ok(p),
        _ => Err(wm_error(st, xdg_surface, xdg_wm_base::error::INVALID_POSITIONER, "incomplete positioner")),
    }
}

impl xdg_toplevel::Handler for State {
    fn destroy(&mut self, cx: Cx) -> Res {
        if let Some(decoration) = toplevel_mut(self, cx.surface()).and_then(|t| t.decoration) {
            let orphaned = zxdg_toplevel_decoration_v1::error::ORPHANED;
            return Err(Error::new(decoration, orphaned, "toplevel destroyed before its decoration"));
        }
        unmap(self, cx.surface());
        let handles: Vec<String> = self.exports.iter().filter(|e| *e.1 == cx.surface()).map(|e| e.0.clone()).collect();
        handles.iter().for_each(|h| revoke(self, h));
        Ok(())
    }

    fn set_parent(&mut self, cx: Cx, parent: Option<u32>) -> Res {
        let parent = parent.and_then(|p| toplevel_object(self, cx.client, p)).and_then(|k| window_of(self, k));
        let own = window_of(self, cx.surface());
        if parent.is_some_and(|p| ancestry(self, p).any(|a| Some(a) == own)) {
            return Err(cx.error(xdg_toplevel::error::INVALID_PARENT, "parent would create a loop"));
        }
        update_info(self, cx.surface(), |i| i.parent = parent);
        Ok(())
    }

    fn set_title(&mut self, cx: Cx, title: String) {
        update_info(self, cx.surface(), |i| i.title = title);
    }

    fn set_app_id(&mut self, cx: Cx, app_id: String) {
        update_info(self, cx.surface(), |i| i.app_id = app_id);
    }

    fn resize(&mut self, cx: Cx, _: u32, _: u32, edges: u32) -> Res {
        let code = xdg_toplevel::error::INVALID_RESIZE_EDGE;
        cx.error_if(!matches!(edges, 0..=2 | 4..=6 | 8..=10), code, "invalid resize edge")
    }

    fn set_max_size(&mut self, cx: Cx, width: i32, height: i32) -> Res {
        limit(self, cx, 1, (width, height))
    }

    fn set_min_size(&mut self, cx: Cx, width: i32, height: i32) -> Res {
        limit(self, cx, 0, (width, height))
    }

    fn set_maximized(&mut self, cx: Cx) {
        reconfigure(self, cx.surface());
    }

    fn unset_maximized(&mut self, cx: Cx) {
        reconfigure(self, cx.surface());
    }

    fn set_fullscreen(&mut self, cx: Cx, output: Option<u32>) {
        let output = output.and_then(|o| self.client(cx.client).output(o));
        fullscreen(self, cx.surface(), Some(output));
    }

    fn unset_fullscreen(&mut self, cx: Cx) {
        fullscreen(self, cx.surface(), None);
    }
}

fn limit(st: &mut State, cx: Cx, i: usize, size: (i32, i32)) -> Res {
    cx.error_if(size.0 < 0 || size.1 < 0, xdg_toplevel::error::INVALID_SIZE, "negative size")?;
    toplevel_mut(st, cx.surface()).into_iter().for_each(|t| t.limits[i] = size);
    Ok(())
}

pub fn toplevel_object(st: &mut State, c: ClientId, id: u32) -> Option<Key> {
    st.client(c).get_of(id, Interface::XdgToplevel).map(|o| (c, o.data))
}

impl xdg_popup::Handler for State {
    fn destroy(&mut self, cx: Cx) -> Res {
        let child = |s: &surface::Surface| matches!(&s.role, Role::Popup(p) if p.parent == Some(cx.data));
        if let Some(xdg_surface) = popup_mut(self, cx.surface()).map(|p| p.xdg_surface.id)
            && self.surfaces.iter().any(|(k, s)| k.0 == cx.client && child(s))
        {
            let error = xdg_wm_base::error::NOT_THE_TOPMOST_POPUP;
            return Err(wm_error(self, (cx.client, xdg_surface), error, "destroyed popup is not the topmost popup"));
        }
        unmap(self, cx.surface());
        Ok(())
    }

    fn grab(&mut self, cx: Cx, _: u32, serial: u32) -> Res {
        let key = cx.surface();
        let parent = popup_mut(self, key).and_then(|p| p.parent).and_then(|p| self.surfaces.get(&(key.0, p)));
        let idle = matches!(parent.map(|s| &s.role), Some(Role::Popup(p)) if !p.grab);
        if idle || self.surfaces.get(&key).is_some_and(|s| s.buffer.is_some()) {
            return Err(cx.error(xdg_popup::error::INVALID_GRAB, "invalid popup grab"));
        }
        let allowed = seat::recent_input(self, cx.client, serial) && grab_allowed(self, key);
        let Some(p) = popup_mut(self, key) else { return Ok(()) };
        p.grab = true;
        if !allowed {
            self.popups.retain(|&k| k != key);
            popup_done(self, key);
        }
        Ok(())
    }

    fn reposition(&mut self, cx: Cx, positioner: u32, token: u32) -> Res {
        let Some(xdg_surface) = popup_mut(self, cx.surface()).map(|p| p.xdg_surface.id) else { return Ok(()) };
        let positioner = complete_positioner(self, (cx.client, xdg_surface), positioner)?;
        let Some(p) = popup_mut(self, cx.surface()) else { return Ok(()) };
        p.positioner = positioner;
        let obj = p.popup;
        self.send(cx.client, |out| xdg_popup::repositioned(out, obj, token));
        configure_popup(self, cx.surface(), true);
        Ok(())
    }
}

impl zxdg_decoration_manager_v1::Handler for State {
    fn get_toplevel_decoration(&mut self, cx: Cx, decoration: Obj, toplevel: u32) -> Res {
        let key = toplevel_object(self, cx.client, toplevel);
        if let Some(s) = key.and_then(|k| self.surfaces.get(&k))
            && (s.buffer.is_some() || s.pending.attached().is_some())
        {
            let unconfigured = zxdg_toplevel_decoration_v1::error::UNCONFIGURED_BUFFER;
            return Err(Error::new(decoration.id, unconfigured, "toplevel already has a buffer"));
        }
        if let Some(t) = key.and_then(|k| toplevel_mut(self, k))
            && t.decoration.replace(decoration.id).is_some()
        {
            let constructed = zxdg_toplevel_decoration_v1::error::ALREADY_CONSTRUCTED;
            return Err(Error::new(decoration.id, constructed, "toplevel already has a decoration"));
        }
        key.into_iter().for_each(|k| self.client(cx.client).set_data(decoration.id, k.1));
        server_side(self, cx.client, decoration, key);
        Ok(())
    }
}

fn decorated(st: &State, cx: Cx) -> Option<Key> {
    Some(cx.surface()).filter(|&k| toplevel_of(st, k).is_some_and(|t| t.decoration == Some(cx.obj.id)))
}

impl zxdg_toplevel_decoration_v1::Handler for State {
    fn destroy(&mut self, cx: Cx) {
        if let Some(t) = decorated(self, cx).and_then(|k| toplevel_mut(self, k)) {
            t.decoration = None;
        }
    }

    fn set_mode(&mut self, cx: Cx, mode: u32) -> Res {
        use zxdg_toplevel_decoration_v1::{error, mode};
        let valid = [mode::CLIENT_SIDE, mode::SERVER_SIDE].contains(&mode);
        cx.error_if(!valid, error::INVALID_MODE, "invalid decoration mode")?;
        server_side(self, cx.client, cx.obj, decorated(self, cx));
        Ok(())
    }

    fn unset_mode(&mut self, cx: Cx) {
        server_side(self, cx.client, cx.obj, decorated(self, cx));
    }
}

impl org_kde_kwin_server_decoration_manager::Handler for State {
    fn create(&mut self, cx: Cx, decoration: Obj, _: u32) {
        use org_kde_kwin_server_decoration::mode::SERVER;
        self.send(cx.client, |out| org_kde_kwin_server_decoration::mode(out, decoration, SERVER));
    }
}

impl org_kde_kwin_server_decoration::Handler for State {
    fn request_mode(&mut self, cx: Cx, _: u32) {
        use org_kde_kwin_server_decoration::mode::SERVER;
        self.send(cx.client, |out| org_kde_kwin_server_decoration::mode(out, cx.obj, SERVER));
    }
}

fn server_side(st: &mut State, c: ClientId, decoration: Obj, toplevel: Option<Key>) {
    let mode = zxdg_toplevel_decoration_v1::mode::SERVER_SIDE;
    st.send(c, |out| zxdg_toplevel_decoration_v1::configure(out, decoration, mode));
    if let Some(key) = toplevel {
        reconfigure(st, key);
    }
}

fn reconfigure(st: &mut State, key: Key) {
    let Some(t) = toplevel_mut(st, key).filter(|t| t.configures.last().is_some()) else { return };
    t.reconfigure = true;
    let window = t.window;
    send_configure(st, window, |sent| sent);
}

fn toplevel_mut(st: &mut State, key: Key) -> Option<&mut Toplevel> {
    match &mut st.surfaces.get_mut(&key)?.role {
        Role::Toplevel(t) => Some(t),
        _ => None,
    }
}

fn popup_mut(st: &mut State, key: Key) -> Option<&mut Popup> {
    match &mut st.surfaces.get_mut(&key)?.role {
        Role::Popup(p) => Some(p),
        _ => None,
    }
}

fn grab_allowed(st: &State, key: Key) -> bool {
    let Some(Role::Popup(p)) = st.role(key) else { return false };
    let Some(parent) = p.parent.map(|parent| (key.0, parent)) else { return false };
    seat::grabbing_popup(st) == Some(parent)
        || match st.role(parent) {
            Some(Role::Toplevel(t)) => st.shell.target.focus == Some(t.window),
            Some(Role::Layer(_)) => true,
            _ => false,
        }
}

fn update_info(st: &mut State, key: Key, f: impl FnOnce(&mut WindowInfo)) {
    let Some(t) = toplevel_mut(st, key) else { return };
    f(&mut t.info);
    let Some(window) = t.managed.map(|_| t.window) else { return };
    let Some(Role::Toplevel(t)) = st.surfaces.get(&key).map(|s| &s.role) else { return };
    st.shell.dirty |= st.policy.wm().window_changed(window, &t.info);
    st.shell.resync = true;
}

fn fullscreen(st: &mut State, key: Key, request: Option<Option<OutputId>>) {
    let Some(t) = toplevel_mut(st, key) else { return };
    (t.fullscreen, t.reconfigure) = (request, true);
    if let Some(window) = t.managed.map(|_| t.window) {
        st.policy.wm().fullscreen(window, request.is_some(), request.flatten());
        st.shell.dirty = true;
    }
}

pub fn committed(st: &mut State, key: Key) {
    let unmapped = st.surfaces.get(&key).is_some_and(|s| s.buffer.is_none());
    if unmapped && popup_mut(st, key).is_some_and(|p| p.configures.acked().is_some()) {
        dismiss_children(st, key);
        st.popups.retain(|&k| k != key);
        st.render_dirty = true;
        return;
    }
    let Some(s) = st.surfaces.get_mut(&key) else { return };
    match &mut s.role {
        Role::Toplevel(t) if t.withdrawn => t.withdrawn = false,
        Role::Toplevel(t) if t.managed.is_none() => {
            st.next_id += 1;
            t.managed = Some(st.next_id);
            let (window, info, fullscreen) = (t.window, t.info.clone(), t.fullscreen);
            st.policy.wm().window_added(window, &info);
            if let Some(output) = fullscreen {
                st.policy.wm().fullscreen(window, true, output);
            }
            st.shell.dirty = true;
        }
        Role::Popup(p) if p.configures.last().is_none() && p.parent.is_some() => configure_popup(st, key, true),
        Role::Popup(p) => p.rect = s.state.configure.and_then(|c| p.configures.get(c)).unwrap_or(p.rect),
        _ => {}
    }
}

pub fn reposition_reactive(st: &mut State) {
    st.popups.clone().into_iter().for_each(|key| configure_popup(st, key, false));
}

fn configure_popup(st: &mut State, key: Key, always: bool) {
    use xdg_positioner::constraint_adjustment::*;
    let Some((parent, positioner)) =
        popup_mut(st, key).map(|p| (p.parent, p.positioner)).filter(|(_, p)| always || p.reactive)
    else {
        return;
    };
    let origin = parent.and_then(|parent| scene::geometry_origin(st, (key.0, parent))).unwrap_or_default();
    let place = |p: &Positioner| {
        let r = p.place();
        Rect { x: r.x.saturating_add(origin.0), y: r.y.saturating_add(origin.1), ..r }
    };
    let mut global = place(&positioner);
    let (ax, ay) = positioner.anchor_point();
    let anchor = Rect::new(ax.saturating_add(origin.0), ay.saturating_add(origin.1), 0, 0);
    let bounds = crate::output::containing(st, anchor).map_or(global, |o| o.rect);
    let fits = |r: Rect, horizontal: bool| match horizontal {
        true => r.x >= bounds.x && r.x.saturating_add(r.w) <= bounds.right(),
        false => r.y >= bounds.y && r.y.saturating_add(r.h) <= bounds.bottom(),
    };
    let mut current = positioner;
    for (horizontal, flag) in [(true, FLIP_X), (false, FLIP_Y)] {
        if current.adjust & flag == 0 || fits(global, horizontal) {
            continue;
        }
        let flipped = Positioner {
            anchor: flip(current.anchor, horizontal),
            gravity: flip(current.gravity, horizontal),
            ..current
        };
        if fits(place(&flipped), horizontal) {
            (current, global) = (flipped, place(&flipped));
        }
    }
    let (gx, gy) = edges(current.gravity);
    let adjust = |flag: u32| current.adjust & flag != 0;
    let (x, w) = unconstrain((global.x, global.w), (bounds.x, bounds.right()), gx, adjust(SLIDE_X), adjust(RESIZE_X));
    let (y, h) = unconstrain((global.y, global.h), (bounds.y, bounds.bottom()), gy, adjust(SLIDE_Y), adjust(RESIZE_Y));
    let rect = Rect::new(x.saturating_sub(origin.0), y.saturating_sub(origin.1), w, h);
    if !always && popup_mut(st, key).is_some_and(|p| p.configures.last() == Some(rect)) {
        return;
    }
    let serial = st.next_serial();
    let Some(p) = popup_mut(st, key) else { return };
    p.configures.send(serial, rect);
    let (popup, xdg_surface) = (p.popup, p.xdg_surface);
    st.send(key.0, |out| {
        xdg_popup::configure(out, popup, rect.x, rect.y, rect.w, rect.h);
        xdg_surface::configure(out, xdg_surface, serial);
    });
}

fn unconstrain((pos, size): (i32, i32), (lo, hi): (i32, i32), gravity: i32, slide: bool, resize: bool) -> (i32, i32) {
    let forward = |p: i32| p + (lo - p).min(hi - p - size).max(0);
    let backward = |p: i32| p - (p + size - hi).min(p - lo).max(0);
    let pos = match (slide, gravity < 0) {
        (false, _) => pos,
        (true, false) => backward(forward(pos)),
        (true, true) => forward(backward(pos)),
    };
    let (start, end) = (pos.max(lo), (pos + size).min(hi));
    match resize && end > start {
        true => (start, end - start),
        false => (pos, size),
    }
}

fn popup_done(st: &mut State, key: Key) {
    if let Some(popup) = popup_mut(st, key).map(|p| p.popup) {
        st.send(key.0, |out| xdg_popup::popup_done(out, popup));
    }
}

pub fn dismiss_popups(st: &mut State) {
    mem::take(&mut st.popups).into_iter().rev().for_each(|key| popup_done(st, key));
    st.render_dirty = true;
}

pub fn dismiss_children(st: &mut State, key: Key) {
    let mut family = vec![key];
    for &k in &st.popups {
        if let Some(Role::Popup(p)) = st.role(k)
            && p.parent.is_some_and(|parent| family.contains(&(k.0, parent)))
        {
            family.push(k);
        }
    }
    let children = family.split_off(1);
    children.iter().rev().for_each(|&child| popup_done(st, child));
    st.popups.retain(|k| !children.contains(k));
    st.render_dirty |= !children.is_empty();
}

pub fn unmap(st: &mut State, key: Key) {
    dismiss_children(st, key);
    let Some(surface) = st.surfaces.get_mut(&key) else { return };
    if let Role::Popup(_) = surface.role {
        surface.role = Role::None;
        st.popups.retain(|&k| k != key);
        st.render_dirty = true;
        return;
    }
    let Role::Toplevel(_) = surface.role else { return };
    let Role::Toplevel(t) = mem::take(&mut surface.role) else { return };
    let buffer = surface.buffer.clone();
    st.windows.remove(&t.window);
    dnd::toplevel_gone(st, key);
    if t.managed.is_some() {
        forget(st, t.window, buffer);
        capture::source_gone(st, capture::Source::Window(t.window));
    }
}

pub fn withdraw(st: &mut State, w: WindowId, buffer: Option<Rc<Buffer>>) {
    let Some(&key) = st.windows.get(&w) else { return };
    let Some(t) = toplevel_mut(st, key).filter(|t| t.managed.is_some()) else { return };
    (t.managed, t.withdrawn) = (None, true);
    t.configures.unmap();
    dismiss_children(st, key);
    dnd::toplevel_gone(st, key);
    forget(st, w, buffer);
}

fn ancestry(st: &State, w: WindowId) -> impl Iterator<Item = WindowId> + '_ {
    let parent = |w: &WindowId| st.windows.get(w).and_then(|k| toplevel_of(st, *k)).and_then(|t| t.info.parent);
    std::iter::successors(Some(w), parent).take(64)
}

fn toplevel_of(st: &State, key: Key) -> Option<&Toplevel> {
    match &st.surfaces.get(&key)?.role {
        Role::Toplevel(t) => Some(t),
        _ => None,
    }
}

fn forget(st: &mut State, w: WindowId, buffer: Option<Rc<Buffer>>) {
    let grandparent = st.windows.get(&w).and_then(|&k| toplevel_of(st, k)).and_then(|t| t.info.parent);
    for surface in st.surfaces.values_mut() {
        if let Role::Toplevel(t) = &mut surface.role
            && t.info.parent == Some(w)
        {
            t.info.parent = grandparent;
        }
    }
    st.policy.wm().window_removed(w);
    st.shell.dirty = true;
    shell::window_gone(st, w, buffer);
    capture::toplevel_closed(st, w);
}

pub fn window_of(st: &State, key: Key) -> Option<WindowId> {
    toplevel_of(st, key).map(|t| t.window)
}

pub fn managed_windows(st: &State) -> impl Iterator<Item = (WindowId, u64, &WindowInfo)> + '_ {
    st.windows.values().filter_map(|&k| toplevel_of(st, k)).filter_map(|t| Some((t.window, t.managed?, &t.info)))
}

pub fn close(st: &mut State, w: WindowId) {
    let Some(&key) = st.windows.get(&w) else { return };
    let Some(toplevel) = toplevel_of(st, key).map(|t| t.toplevel) else { return };
    st.send(key.0, |out| xdg_toplevel::close(out, toplevel));
}

pub fn configure(st: &mut State, placed: &Placed) -> Option<u32> {
    let bounds = crate::output::containing(st, placed.rect).map_or((0, 0), |o| (o.usable.w, o.usable.h));
    let (size, activated, fullscreen) = ((placed.rect.w, placed.rect.h), placed.activated, placed.fullscreen);
    send_configure(st, placed.window, |_| Sent { size, bounds, activated, fullscreen, suspended: false })
}

pub fn suspend(st: &mut State, window: WindowId) {
    send_configure(st, window, |sent| Sent { activated: false, suspended: true, ..sent });
}

fn send_configure(st: &mut State, window: WindowId, state: impl FnOnce(Sent) -> Sent) -> Option<u32> {
    let key = *st.windows.get(&window)?;
    let serial = st.serial.wrapping_add(1);
    let t = toplevel_mut(st, key)?;
    let old = t.configures.last();
    let sent = state(old.unwrap_or_default());
    if !mem::take(&mut t.reconfigure) && old == Some(sent) {
        return None;
    }
    if old.is_some_and(|old| old.fullscreen != sent.fullscreen) {
        t.fullscreen = sent.fullscreen.then_some(t.fullscreen.flatten());
    }
    let resized = old.is_none_or(|old| old.size != sent.size);
    t.configures.send(serial, sent);
    let (toplevel, xdg_surface) = (t.toplevel, t.xdg_surface);
    st.serial = serial;
    let states = toplevel_states(toplevel.version, sent);
    st.send(key.0, |out| {
        xdg_toplevel::configure_bounds(out, toplevel, sent.bounds.0, sent.bounds.1);
        xdg_toplevel::configure(out, toplevel, sent.size.0, sent.size.1, &states);
        xdg_surface::configure(out, xdg_surface, serial);
    });
    (resized && !sent.suspended).then_some(serial)
}

fn toplevel_states(version: u32, sent: Sent) -> Vec<u8> {
    use xdg_toplevel::state::*;
    let mut states = vec![];
    if sent.activated {
        states.push(ACTIVATED);
    }
    match sent.fullscreen {
        true => states.push(FULLSCREEN),
        false => states.extend([TILED_LEFT, TILED_RIGHT, TILED_TOP, TILED_BOTTOM]),
    }
    states.extend([CONSTRAINED_LEFT, CONSTRAINED_RIGHT, CONSTRAINED_TOP, CONSTRAINED_BOTTOM]);
    if sent.suspended {
        states.push(SUSPENDED);
    }
    let since = |s: u32| match s {
        TILED_LEFT..=TILED_BOTTOM => 2,
        SUSPENDED => 6,
        CONSTRAINED_LEFT.. => 7,
        _ => 1,
    };
    states.into_iter().filter(|&s| version >= since(s)).flat_map(|s| s.to_ne_bytes()).collect()
}

#[derive(Default)]
pub struct Token {
    serial: Option<u32>,
    used: bool,
}

impl xdg_activation_v1::Handler for State {
    fn get_activation_token(&mut self, cx: Cx, id: Obj) {
        self.set((cx.client, id.id), Token::default());
    }

    fn activate(&mut self, cx: Cx, token: String, surface: u32) {
        if let Some(trusted) = self.tokens.remove(&token)
            && let Some(w) = window_of(self, (cx.client, surface))
            && managed_windows(self).any(|m| m.0 == w)
        {
            self.policy.wm().focus(w, if trusted { Cause::Activation } else { Cause::Client });
            self.shell.dirty = true;
        }
    }
}

fn unused(st: &mut State, cx: Cx) -> Result<&mut Option<u32>, Error> {
    match st.get_mut::<Token>(cx.key()) {
        Some(Token { serial, used: false }) => Ok(serial),
        _ => Err(cx.error(xdg_activation_token_v1::error::ALREADY_USED, "token was already committed")),
    }
}

impl xdg_activation_token_v1::Handler for State {
    fn set_serial(&mut self, cx: Cx, serial: u32, _: u32) -> Res {
        *unused(self, cx)? = Some(serial);
        Ok(())
    }

    fn set_app_id(&mut self, cx: Cx, _: String) -> Res {
        unused(self, cx).map(drop)
    }

    fn set_surface(&mut self, cx: Cx, _: u32) -> Res {
        unused(self, cx).map(drop)
    }

    fn commit(&mut self, cx: Cx) -> Res {
        let serial = *unused(self, cx)?;
        let c = cx.client;
        self.set(cx.key(), Token { serial: None, used: true });
        let prefix = format!("getaway-{c}-");
        if self.tokens.keys().filter(|t| t.starts_with(&prefix)).count() >= MAX_CLIENT_TOKENS {
            self.tokens.retain(|t, _| !t.starts_with(&prefix));
        }
        if self.tokens.len() >= MAX_TOKENS {
            self.tokens.clear();
        }
        let token = format!("{prefix}{}", self.next_id());
        let trusted = serial.is_some_and(|s| seat::recent_input(self, c, s)) || self.seat.keyboard_client() == Some(c);
        self.tokens.insert(token.clone(), trusted);
        self.send(c, |out| xdg_activation_token_v1::done(out, cx.obj, &token));
        Ok(())
    }
}

impl xdg_wm_dialog_v1::Handler for State {
    fn get_xdg_dialog(&mut self, cx: Cx, id: Obj, toplevel: u32) -> Res {
        let client = self.client(cx.client);
        let surface = client.get(toplevel).map_or(0, |o| o.data);
        let used = client.objects().any(|o| o.interface == Interface::XdgDialogV1 && o.data == surface);
        cx.error_if(used, xdg_wm_dialog_v1::error::ALREADY_USED, "toplevel already has a dialog")?;
        client.set_data(id.id, surface);
        Ok(())
    }
}

impl xdg_dialog_v1::Handler for State {
    fn set_modal(&mut self, cx: Cx) {
        modal(self, cx.surface(), true);
    }

    fn unset_modal(&mut self, cx: Cx) {
        modal(self, cx.surface(), false);
    }
}

pub fn modal(st: &mut State, key: Key, modal: bool) {
    if toplevel_of(st, key).is_some_and(|t| t.info.modal != modal) {
        update_info(st, key, |i| i.modal = modal);
    }
}

impl xdg_system_bell_v1::Handler for State {
    fn ring(&mut self, cx: Cx, surface: Option<u32>) {
        if let Some(window) = surface.and_then(|s| window_of(self, (cx.client, s))) {
            self.policy.wm().bell(window);
            self.shell.dirty = true;
        }
    }
}

#[derive(Default)]
pub struct Icon {
    immutable: bool,
    buffers: Vec<u32>,
}

impl xdg_toplevel_icon_manager_v1::Handler for State {
    fn create_icon(&mut self, cx: Cx, icon: Obj) {
        self.set((cx.client, icon.id), Icon::default());
    }

    fn set_icon(&mut self, cx: Cx, _: u32, icon: Option<u32>) {
        if let Some(icon) = icon.and_then(|i| self.get_mut::<Icon>((cx.client, i))) {
            icon.immutable = true;
        }
    }
}

impl xdg_toplevel_icon_v1::Handler for State {
    fn set_name(&mut self, cx: Cx, _: String) -> Res {
        mutable(self, cx).map(drop)
    }

    fn add_buffer(&mut self, cx: Cx, buffer: u32, _: i32) -> Res {
        let square =
            self.get::<Rc<Buffer>>((cx.client, buffer)).is_some_and(|b| b.shm().is_some() && b.size().0 == b.size().1);
        cx.error_if(!square, xdg_toplevel_icon_v1::error::INVALID_BUFFER, "icon buffer is not a square shm buffer")?;
        let buffers = mutable(self, cx)?;
        if !buffers.contains(&buffer) {
            buffers.push(buffer);
        }
        Ok(())
    }
}

fn mutable(st: &mut State, cx: Cx) -> Result<&mut Vec<u32>, Error> {
    match st.get_mut::<Icon>(cx.key()) {
        Some(Icon { immutable: false, buffers }) => Ok(buffers),
        _ => Err(cx.error(xdg_toplevel_icon_v1::error::IMMUTABLE, "icon was already set")),
    }
}

pub fn buffer_gone(st: &mut State, cx: Cx) {
    let id = cx.obj.id;
    let icons: Vec<u32> =
        st.client(cx.client).states::<Icon>().filter(|i| i.1.buffers.contains(&id)).map(|i| i.0.id).collect();
    for icon in icons {
        if let Some(icon) = st.get_mut::<Icon>((cx.client, icon)) {
            icon.buffers.retain(|&b| b != id);
        }
    }
}

impl xdg_toplevel_tag_manager_v1::Handler for State {
    fn set_toplevel_tag(&mut self, cx: Cx, toplevel: u32, tag: String) {
        if let Some(key) = toplevel_object(self, cx.client, toplevel) {
            update_info(self, key, |i| i.tag = tag);
        }
    }
}

pub struct Exported {
    pub handle: String,
}

pub struct Imported {
    handle: String,
    child: Option<(Key, WindowId)>,
}

impl zxdg_exporter_v2::Handler for State {
    fn export_toplevel(&mut self, cx: Cx, id: Obj, surface: u32) -> Res {
        if toplevel_of(self, (cx.client, surface)).is_none() {
            return Err(cx.error(zxdg_exporter_v2::error::INVALID_SURFACE, "only toplevels can be exported"));
        }
        let mut bytes = [0u8; 16];
        let random =
            std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes));
        random.map_err(|e| cx.error(wl_display::error::IMPLEMENTATION, e.to_string()))?;
        let handle: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        self.exports.insert(handle.clone(), (cx.client, surface));
        self.send(cx.client, |out| zxdg_exported_v2::handle(out, id, &handle));
        self.set((cx.client, id.id), Exported { handle });
        Ok(())
    }
}

impl zxdg_importer_v2::Handler for State {
    fn import_toplevel(&mut self, cx: Cx, id: Obj, handle: String) {
        if !self.exports.contains_key(&handle) {
            self.send(cx.client, |out| zxdg_imported_v2::destroyed(out, id));
        }
        self.set((cx.client, id.id), Imported { handle, child: None });
    }
}

impl zxdg_imported_v2::Handler for State {
    fn set_parent_of(&mut self, cx: Cx, surface: u32) -> Res {
        let child = (cx.client, surface);
        let Some(own) = toplevel_of(self, child).map(|t| t.window) else {
            return Err(cx.error(zxdg_imported_v2::error::INVALID_SURFACE, "only toplevels can be parented"));
        };
        let Some(imported) = self.get::<Imported>(cx.key()) else { return Ok(()) };
        let parent = self.exports.get(&imported.handle).and_then(|&k| toplevel_of(self, k)).map(|t| t.window);
        let Some(parent) = parent.filter(|&p| !ancestry(self, p).any(|a| a == own)) else { return Ok(()) };
        if let Some(previous) = self.get_mut::<Imported>(cx.key()).and_then(|i| i.child.replace((child, parent))) {
            reset_parent(self, previous);
        }
        update_info(self, child, |i| i.parent = Some(parent));
        Ok(())
    }
}

impl zxdg_exported_v2::Handler for State {}

fn reset_parent(st: &mut State, (child, parent): (Key, WindowId)) {
    if toplevel_of(st, child).is_some_and(|t| t.info.parent == Some(parent)) {
        update_info(st, child, |i| i.parent = None);
    }
}

pub fn unparent(st: &mut State, imported: Imported) {
    imported.child.into_iter().for_each(|c| reset_parent(st, c));
}

pub fn revoke(st: &mut State, handle: &str) {
    if st.exports.remove(handle).is_none() {
        return;
    }
    let gone: Vec<_> = st.states::<Imported>().filter(|i| i.2.handle == handle).filter_map(|i| i.2.child).collect();
    st.forget::<Imported>(|i| i.handle == handle, zxdg_imported_v2::destroyed);
    gone.into_iter().for_each(|c| reset_parent(st, c));
}

pub fn configuring(st: &State, key: Key) -> bool {
    match st.role(crate::scene::root(st, key)) {
        Some(Role::Toplevel(t)) => t.configures.outstanding(),
        Some(Role::Popup(p)) => p.configures.outstanding(),
        _ => false,
    }
}
