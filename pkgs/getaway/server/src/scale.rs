use crate::{
    State, client, output,
    privileged::{foreign_toplevel, workspaces},
    scene, surface,
};
use backend::{Mode, OutputId};
use std::collections::HashMap;
use wire::*;
use wm::Rect;

impl wp_viewporter::Handler for State {
    fn get_viewport(&mut self, cx: Cx, id: Obj, surface: u32) -> Res {
        surface::add_extension(self, cx, id, surface, wp_viewporter::error::VIEWPORT_EXISTS).map(drop)
    }
}

impl wp_viewport::Handler for State {
    fn destroy(&mut self, cx: Cx) -> Res {
        surface::with_pending(self, cx, None, |p| (p.state.source, p.state.destination) = (Some(None), Some(None)))
    }

    fn set_source(&mut self, cx: Cx, x: Fixed, y: Fixed, width: Fixed, height: Fixed) -> Res {
        let Some(s) = surface::extended(self, cx, Some(wp_viewport::error::NO_SURFACE))? else { return Ok(()) };
        let unset = Fixed(-256);
        s.pending.state.source = match [x, y, width, height] {
            all if all == [unset; 4] => Some(None),
            _ if x.0 < 0 || y.0 < 0 || width.0 <= 0 || height.0 <= 0 => {
                return Err(cx.error(wp_viewport::error::BAD_VALUE, "invalid source rectangle"));
            }
            _ => Some(Some([x.into(), y.into(), width.into(), height.into()])),
        };
        Ok(())
    }

    fn set_destination(&mut self, cx: Cx, width: i32, height: i32) -> Res {
        let Some(s) = surface::extended(self, cx, Some(wp_viewport::error::NO_SURFACE))? else { return Ok(()) };
        s.pending.state.destination = match (width, height) {
            (-1, -1) => Some(None),
            _ if width <= 0 || height <= 0 => {
                return Err(cx.error(wp_viewport::error::BAD_VALUE, "invalid destination size"));
            }
            size => Some(Some(size)),
        };
        Ok(())
    }
}

impl wp_fractional_scale_manager_v1::Handler for State {
    fn get_fractional_scale(&mut self, cx: Cx, id: Obj, surface: u32) -> Res {
        let code = wp_fractional_scale_manager_v1::error::FRACTIONAL_SCALE_EXISTS;
        surface::add_extension(self, cx, id, surface, code)?.fractional = Some((id.id, 0));
        update_surfaces(self, false);
        Ok(())
    }
}

impl zxdg_output_manager_v1::Handler for State {
    fn get_xdg_output(&mut self, cx: Cx, xdg_output: Obj, output: u32) {
        self.set((cx.client, xdg_output.id), XdgOutput { wl_output: output, sent: None });
        resync(self);
    }
}

pub type Shown = (Rect, Mode, bool, i32, u32, String);

#[derive(Default)]
pub struct WlOutput {
    pub output: Option<OutputId>,
    pub sent: Option<Shown>,
}

pub struct XdgOutput {
    wl_output: u32,
    sent: Option<Rect>,
}

pub fn resync(st: &mut State) {
    st.shell.resync = true;
    sync(st);
}

pub fn sync(st: &mut State) {
    let resync = std::mem::take(&mut st.shell.resync);
    if resync {
        sync_outputs(st);
        workspaces::sync(st);
        foreign_toplevel::sync(st);
    }
    update_surfaces(st, resync);
}

fn sync_outputs(st: &mut State) {
    for client in st.clients.values_mut() {
        let (wl_outputs, mut done) = (client.outputs(), vec![]);
        let find = |id: Option<OutputId>| st.outputs.iter().find(|o| Some(o.id) == id);
        client.each_state(|out, obj, o: &mut WlOutput| {
            let Some(x) = find(o.output) else { return };
            let (mode, preferred) = (x.info.mode, x.info.preferred == Some(x.info.mode));
            let shown = (x.rect, mode, preferred, x.scale.ceil() as i32, x.transform, x.info.model.clone());
            if o.sent.as_ref() == Some(&shown) {
                return;
            }
            let (rect, model) = (x.rect, &x.info.model);
            let (w, h) = x.info.physical;
            wl_output::geometry(out, obj, rect.x, rect.y, w, h, 0, &x.info.make, model, x.transform as i32);
            let flags = wl_output::mode::CURRENT | if preferred { wl_output::mode::PREFERRED } else { 0 };
            wl_output::mode(out, obj, flags, mode.width, mode.height, mode.refresh as i32);
            wl_output::scale(out, obj, shown.3);
            if o.sent.is_none() {
                wl_output::name(out, obj, &x.info.name);
            }
            if o.sent.as_ref().is_none_or(|s| s.5 != *model) {
                wl_output::description(out, obj, model);
            }
            o.sent = Some(shown);
            done.push(obj);
        });
        client.each_state(|out, obj, o: &mut XdgOutput| {
            let Some(&(wl_output, id)) = wl_outputs.iter().find(|w| w.0.id == o.wl_output) else { return };
            let Some(x) = find(id).filter(|x| o.sent != Some(x.rect)) else { return };
            zxdg_output_v1::logical_position(out, obj, x.rect.x, x.rect.y);
            zxdg_output_v1::logical_size(out, obj, x.rect.w, x.rect.h);
            if o.sent.replace(x.rect).is_none() {
                zxdg_output_v1::name(out, obj, &x.info.name);
                zxdg_output_v1::description(out, obj, &x.info.model);
            }
            match obj.version {
                ..3 => zxdg_output_v1::done(out, obj),
                _ => done.push(wl_output),
            }
        });
        done.sort_by_key(|o| o.id);
        done.dedup_by_key(|o| o.id);
        done.into_iter().for_each(|obj| wl_output::done(&mut client.out, obj));
    }
}

fn update_surfaces(st: &mut State, resync: bool) {
    let default = output::default_scale(st);
    let rects = scene::visible_rects(st);
    let mut bound = HashMap::new();
    let mut shown = false;
    for (&key, s) in &mut st.surfaces {
        let Some(client) = st.clients.get_mut(&key.0) else { continue };
        let rect = rects.get(&key).copied();
        let on = st.outputs.iter().filter(|o| o.in_layout() && rect.is_some_and(|r| !o.rect.intersect(r).is_empty()));
        let outputs: Vec<OutputId> = on.clone().map(|o| o.id).collect();
        let preferred = on.clone().map(|o| o.scale).reduce(f64::max).unwrap_or(default);
        let mut transforms = on.map(|o| o.transform);
        let first = transforms.next().unwrap_or(0);
        let transform = if transforms.all(|t| t == first) { first } else { 0 };
        let obj = Obj { id: key.1, version: s.version };
        if resync || s.outputs != outputs {
            let bound = bound.entry(key.0).or_insert_with(|| client.outputs());
            client::enter(&mut s.entered, bound, &outputs, |id, enter| match enter {
                true => wl_surface::enter(&mut client.out, obj, id),
                false => wl_surface::leave(&mut client.out, obj, id),
            });
            shown |= s.outputs.is_empty() && !outputs.is_empty() && !s.callbacks.is_empty();
            s.outputs = outputs;
        }
        let scale = preferred.ceil() as i32;
        if std::mem::replace(&mut s.buffer_scale_sent, scale) != scale {
            wl_surface::preferred_buffer_scale(&mut client.out, obj, scale);
        }
        if std::mem::replace(&mut s.buffer_transform_sent, transform) != transform {
            wl_surface::preferred_buffer_transform(&mut client.out, obj, transform);
        }
        s.preferred_scale = preferred;
        let fraction = (preferred * 120.0).round() as u32;
        if let Some((id, sent)) = s.fractional.as_mut().filter(|f| f.1 != fraction) {
            *sent = fraction;
            wp_fractional_scale_v1::preferred_scale(&mut client.out, Obj { id: *id, version: 1 }, fraction);
        }
    }
    st.render_dirty |= shown;
}
