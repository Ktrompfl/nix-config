use crate::{
    ClientId, Key, State,
    output::{self, OutputConfig},
};
use kms::{Mode, OutputId};
use std::collections::HashMap;
use wire::{
    zwlr_output_configuration_head_v1 as config_head, zwlr_output_configuration_v1 as configuration,
    zwlr_output_head_v1 as head, zwlr_output_mode_v1 as mode, *,
};

#[derive(Default)]
pub struct Management {
    serial: u32,
    snapshot: Vec<(OutputId, Vec<Mode>, HeadState)>,
}

pub struct Head {
    output: OutputId,
    manager: u32,
    modes: Vec<(Obj, Mode)>,
    sent: Option<HeadState>,
}

#[derive(Clone, Copy, PartialEq)]
struct HeadState {
    enabled: bool,
    mode: Mode,
    position: (i32, i32),
    transform: u32,
    scale: f64,
    vrr: bool,
}

fn head_state(o: &output::Output) -> HeadState {
    let (enabled, mode, transform, scale, vrr) = (o.enabled, o.info.mode, o.transform, o.scale, o.vrr);
    HeadState { enabled, mode, position: (o.rect.x, o.rect.y), transform, scale, vrr }
}

pub struct ConfigHead {
    config: u32,
    output: OutputId,
}

pub struct Configuration {
    serial: u32,
    heads: HashMap<OutputId, Option<OutputConfig>>,
    used: bool,
}

pub fn bound(st: &mut State, c: ClientId, manager: Obj) {
    let outputs: Vec<OutputId> = st.outputs.iter().map(|o| o.id).collect();
    outputs.into_iter().for_each(|o| announce(st, c, manager, o));
    let serial = st.display.management.serial;
    st.send(c, |out| zwlr_output_manager_v1::done(out, manager, serial));
}

fn announce(st: &mut State, c: ClientId, manager: Obj, id: OutputId) {
    let Some(info) = output::find(st, id).map(|o| o.info.clone()) else { return };
    let h = Head { output: id, manager: manager.id, modes: vec![], sent: None };
    let head = st.client(c).add_server(Interface::ZwlrOutputHeadV1, manager.version, h);
    let [name, make, model, serial] = info.identity();
    let known: Vec<&str> = [make, model, serial].into_iter().filter(|s| !s.is_empty()).collect();
    st.send(c, |out| {
        zwlr_output_manager_v1::head(out, manager, head.id);
        head::name(out, head, name);
        head::description(out, head, &format!("{} ({name})", known.join(" ")));
        if info.physical != (0, 0) {
            head::physical_size(out, head, info.physical.0, info.physical.1);
        }
        let events = [head::make, head::model, head::serial_number];
        events.into_iter().zip([make, model, serial]).filter(|e| !e.1.is_empty()).for_each(|(e, v)| e(out, head, v));
    });
    send_state(st, c, head);
}

fn send_state(st: &mut State, c: ClientId, head: Obj) {
    let Some(h) = st.get::<Head>((c, head.id)) else { return };
    let Some(o) = output::find(st, h.output) else { return };
    let (info, s) = (o.info.clone(), head_state(o));
    let stale: Vec<Obj> = h.modes.iter().filter(|m| !info.modes.contains(&m.1)).map(|m| m.0).collect();
    let new: Vec<Mode> = info.modes.iter().copied().filter(|m| !h.modes.iter().any(|k| k.1 == *m)).collect();
    let new: Vec<(Obj, Mode)> = new
        .into_iter()
        .map(|m| (st.client(c).add_server(Interface::ZwlrOutputModeV1, head.version.min(3), ()), m))
        .collect();
    let Some(h) = st.get_mut::<Head>((c, head.id)) else { return };
    h.modes.retain(|m| !stale.contains(&m.0));
    h.modes.extend_from_slice(&new);
    let current = h.modes.iter().find(|m| m.1 == info.mode).map(|m| m.0.id);
    let old = h.sent.replace(s).filter(|o| o.enabled == s.enabled);
    st.send(c, |out| {
        stale.iter().for_each(|&m| mode::finished(out, m));
        for &(obj, mode) in &new {
            head::mode(out, head, obj.id);
            mode::size(out, obj, mode.width, mode.height);
            mode::refresh(out, obj, mode.refresh as i32);
            if info.preferred == Some(mode) {
                mode::preferred(out, obj);
            }
        }
        if old.is_none() {
            head::enabled(out, head, i32::from(s.enabled));
        }
        if s.enabled {
            if old.is_none_or(|o| o.mode != s.mode) {
                current.into_iter().for_each(|m| head::current_mode(out, head, m));
            }
            if old.is_none_or(|o| o.position != s.position) {
                head::position(out, head, s.position.0, s.position.1);
            }
            if old.is_none_or(|o| o.transform != s.transform) {
                head::transform(out, head, s.transform as i32);
            }
            if old.is_none_or(|o| o.scale != s.scale) {
                head::scale(out, head, s.scale.into());
            }
        }
        if old.is_none_or(|o| o.vrr != s.vrr) {
            head::adaptive_sync(out, head, u32::from(s.vrr));
        }
    });
}

pub fn changed(st: &mut State) {
    let snapshot: Vec<_> = st.outputs.iter().map(|o| (o.id, o.info.modes.clone(), head_state(o))).collect();
    if snapshot == st.display.management.snapshot {
        return;
    }
    let old = std::mem::replace(&mut st.display.management.snapshot, snapshot);
    let new: Vec<OutputId> = st.outputs.iter().map(|o| o.id).filter(|&o| !old.iter().any(|s| s.0 == o)).collect();
    st.display.management.serial += 1;
    let serial = st.display.management.serial;
    let managers =
        st.clients.iter().flat_map(|(&c, client)| client.of(Interface::ZwlrOutputManagerV1).map(move |m| (c, m)));
    for (c, manager) in managers.collect::<Vec<_>>() {
        let heads = st.clients[&c].states::<Head>().filter(|h| h.1.manager == manager.id);
        for (head, id) in heads.map(|(obj, h)| (obj, h.output)).collect::<Vec<_>>() {
            match output::find(st, id) {
                Some(_) => send_state(st, c, head),
                None => finish_head(st, c, head),
            }
        }
        new.iter().for_each(|&o| announce(st, c, manager, o));
        st.send(c, |out| zwlr_output_manager_v1::done(out, manager, serial));
    }
}

fn finish_head(st: &mut State, c: ClientId, head: Obj) {
    let Some(Head { modes, .. }) = st.take((c, head.id)) else { return };
    st.send(c, |out| {
        modes.iter().for_each(|m| mode::finished(out, m.0));
        head::finished(out, head);
    });
}

impl zwlr_output_manager_v1::Handler for State {
    fn create_configuration(&mut self, cx: Cx, id: Obj, serial: u32) {
        let config = Configuration { serial, heads: HashMap::new(), used: false };
        self.set((cx.client, id.id), config);
    }

    fn stop(&mut self, cx: Cx) {
        crate::client::send_destructor(self, cx.client, cx.obj, zwlr_output_manager_v1::finished);
    }
}

fn unused(st: &mut State, cx: Cx) -> Res {
    let used = st.get::<Configuration>(cx.key()).is_none_or(|c| c.used);
    cx.error_if(used, configuration::error::ALREADY_USED, "configuration already used")
}

impl zwlr_output_configuration_v1::Handler for State {
    fn enable_head(&mut self, cx: Cx, id: Obj, head: u32) -> Res {
        unused(self, cx)?;
        let Some(output) = self.get::<Head>((cx.client, head)).map(|h| h.output) else { return Ok(()) };
        configure(self, cx.key(), output, Some(OutputConfig::default()))?;
        self.set((cx.client, id.id), ConfigHead { config: cx.obj.id, output });
        Ok(())
    }

    fn disable_head(&mut self, cx: Cx, head: u32) -> Res {
        unused(self, cx)?;
        let Some(output) = self.get::<Head>((cx.client, head)).map(|h| h.output) else { return Ok(()) };
        configure(self, cx.key(), output, None)
    }

    fn apply(&mut self, cx: Cx) -> Res {
        unused(self, cx)?;
        finish(self, cx, true)
    }

    fn test(&mut self, cx: Cx) -> Res {
        unused(self, cx)?;
        finish(self, cx, false)
    }
}

pub fn config_gone(st: &mut State, key: Key) {
    if let Some(client) = st.clients.get_mut(&key.0) {
        client.forget::<ConfigHead>(|h| h.config == key.1, |_, _| {});
    }
}

fn configure(st: &mut State, key: Key, output: OutputId, changes: Option<OutputConfig>) -> Res {
    let Some(config) = st.get_mut::<Configuration>(key) else { return Ok(()) };
    if config.heads.insert(output, changes).is_some() {
        let code = configuration::error::ALREADY_CONFIGURED_HEAD;
        return Err(Error::new(key.1, code, "head configured twice"));
    }
    Ok(())
}

fn config_head(st: &mut State, cx: Cx) -> Option<(&mut OutputConfig, Vec<(Obj, Mode)>, Vec<Obj>)> {
    let &ConfigHead { config, output } = st.get(cx.key())?;
    let (mut modes, mut others) = (vec![], vec![]);
    for (_, h) in st.clients.get(&cx.client)?.states::<Head>() {
        match h.output == output {
            true => modes.extend(h.modes.iter().copied()),
            false => others.extend(h.modes.iter().map(|m| m.0)),
        }
    }
    let ch = st.get_mut::<Configuration>((cx.client, config))?.heads.get_mut(&output)?.as_mut()?;
    Some((ch, modes, others))
}

fn once(cx: Cx, twice: bool) -> Res {
    cx.error_if(twice, config_head::error::ALREADY_SET, "property set twice")
}

impl zwlr_output_configuration_head_v1::Handler for State {
    fn set_mode(&mut self, cx: Cx, mode: u32) -> Res {
        let Some((ch, modes, others)) = config_head(self, cx) else { return Ok(()) };
        match modes.iter().find(|m| m.0.id == mode) {
            Some(&(_, m)) => once(cx, ch.mode.replace(m).is_some()),
            None if others.iter().any(|o| o.id == mode) => {
                Err(cx.error(config_head::error::INVALID_MODE, "mode of another head"))
            }
            None => Ok(()),
        }
    }

    fn set_custom_mode(&mut self, cx: Cx, width: i32, height: i32, refresh: i32) -> Res {
        let Some((ch, ..)) = config_head(self, cx) else { return Ok(()) };
        if width <= 0 || height <= 0 || refresh < 0 {
            return Err(cx.error(config_head::error::INVALID_CUSTOM_MODE, "invalid custom mode"));
        }
        once(cx, ch.mode.replace(Mode { width, height, refresh: refresh as u32 }).is_some())
    }

    fn set_position(&mut self, cx: Cx, x: i32, y: i32) -> Res {
        let Some((ch, ..)) = config_head(self, cx) else { return Ok(()) };
        once(cx, ch.position.replace((x, y)).is_some())
    }

    fn set_transform(&mut self, cx: Cx, transform: i32) -> Res {
        let Some((ch, ..)) = config_head(self, cx) else { return Ok(()) };
        cx.error_if(!(0..8).contains(&transform), config_head::error::INVALID_TRANSFORM, "invalid transform")?;
        once(cx, ch.transform.replace(transform as u32).is_some())
    }

    fn set_scale(&mut self, cx: Cx, scale: Fixed) -> Res {
        let Some((ch, ..)) = config_head(self, cx) else { return Ok(()) };
        match (f64::from(scale) * 120.0).round() / 120.0 {
            scale if !crate::config::SCALES.contains(&scale) => {
                Err(cx.error(config_head::error::INVALID_SCALE, "scale is out of range"))
            }
            scale => once(cx, ch.scale.replace(scale).is_some()),
        }
    }

    fn set_adaptive_sync(&mut self, cx: Cx, state: u32) -> Res {
        let Some((ch, ..)) = config_head(self, cx) else { return Ok(()) };
        if state > 1 {
            let code = config_head::error::INVALID_ADAPTIVE_SYNC_STATE;
            return Err(cx.error(code, "invalid adaptive sync state"));
        }
        once(cx, ch.vrr.replace(state == 1).is_some())
    }
}

fn finish(st: &mut State, cx: Cx, apply: bool) -> Res {
    let (key, obj) = (cx.key(), cx.obj);
    let Some(config) = st.get_mut::<Configuration>(key) else { return Ok(()) };
    config.used = true;
    let (serial, heads) = (config.serial, config.heads.clone());
    if serial != st.display.management.serial {
        st.send(key.0, |out| configuration::cancelled(out, obj));
        return Ok(());
    }
    if st.outputs.iter().any(|o| !heads.contains_key(&o.id)) {
        let code = configuration::error::UNCONFIGURED_HEAD;
        return Err(Error::new(obj.id, code, "every head must be enabled or disabled"));
    }
    let Some(overrides) = validate(st, &heads) else {
        st.send(key.0, |out| configuration::failed(out, obj));
        return Ok(());
    };
    if apply {
        let previous = st.display.overrides.clone();
        st.display.overrides.extend(overrides);
        if !output::reconfigure(st) {
            st.display.overrides = previous;
            output::reconfigure(st);
            st.send(key.0, |out| configuration::failed(out, obj));
            return Ok(());
        }
    }
    st.send(key.0, |out| configuration::succeeded(out, obj));
    Ok(())
}

fn validate(st: &State, heads: &HashMap<OutputId, Option<OutputConfig>>) -> Option<Vec<([String; 4], OutputConfig)>> {
    let mut overrides = vec![];
    for o in &st.outputs {
        let mut changes = heads[&o.id].clone().unwrap_or_default();
        changes.enabled = Some(heads[&o.id].is_some());
        if let Some(m) = changes.mode {
            changes.mode = Some(*o.info.modes.iter().find(|x| x.satisfies(&m)).unwrap_or(&m));
        }
        let (identity, current) = output::override_of(st, &o.info);
        let merged = current.merge(changes);
        let config = st.config.output(&o.info).merge(merged.clone());
        if config.is_enabled()
            && let Err(e) = st.backend.test(o.id, config.mode, config.has_vrr())
        {
            log::warn!("output configuration for {} refused: {e}", o.info.name);
            return None;
        }
        overrides.push((identity, merged));
    }
    Some(overrides)
}
