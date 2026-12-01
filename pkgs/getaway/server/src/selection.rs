use crate::{ClientId, Key, State, dnd};
use std::{
    mem,
    os::fd::{AsFd, OwnedFd},
};
use wire::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sel {
    Clipboard,
    Primary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Data,
    Primary,
    Ext,
}

impl Proto {
    fn serves(self, sel: Sel) -> bool {
        match self {
            Proto::Data => sel == Sel::Clipboard,
            Proto::Primary => sel == Sel::Primary,
            Proto::Ext => true,
        }
    }

    fn control(self) -> bool {
        self == Proto::Ext
    }
}

const SELECTIONS: [Sel; 2] = [Sel::Clipboard, Sel::Primary];

pub struct Source {
    pub proto: Proto,
    pub mimes: Vec<String>,
    pub actions: Option<u32>,
    pub used: bool,
    pub toplevel_drag: Option<(u32, Option<Key>, (i32, i32))>,
}

pub struct Offer {
    pub source: Key,
    pub dnd: Option<dnd::Offer>,
}

fn proto(interface: Interface) -> Option<Proto> {
    match interface {
        Interface::WlDataDevice => Some(Proto::Data),
        Interface::ZwpPrimarySelectionDeviceV1 => Some(Proto::Primary),
        Interface::ExtDataControlDeviceV1 => Some(Proto::Ext),
        _ => None,
    }
}

impl wl_data_device_manager::Handler for State {
    fn create_data_source(&mut self, cx: Cx, id: Obj) {
        create_source(self, cx, id, Proto::Data);
    }

    fn get_data_device(&mut self, cx: Cx, id: Obj, _: u32) {
        create_device(self, cx, id, Proto::Data);
    }
}

impl wl_data_source::Handler for State {
    fn offer(&mut self, cx: Cx, mime_type: String) -> Res {
        add_mime(self, cx, mime_type)
    }

    fn set_actions(&mut self, cx: Cx, dnd_actions: u32) -> Res {
        dnd::source_actions(self, cx, dnd_actions)
    }
}

impl wl_data_device::Handler for State {
    fn start_drag(&mut self, cx: Cx, source: Option<u32>, origin: u32, icon: Option<u32>, serial: u32) -> Res {
        dnd::start(self, cx, source, (origin, serial), icon)
    }

    fn set_selection(&mut self, cx: Cx, source: Option<u32>, serial: u32) -> Res {
        set(self, cx, Proto::Data, Sel::Clipboard, source, Some(serial))
    }
}

impl zwp_primary_selection_device_manager_v1::Handler for State {
    fn create_source(&mut self, cx: Cx, id: Obj) {
        create_source(self, cx, id, Proto::Primary);
    }

    fn get_device(&mut self, cx: Cx, id: Obj, _: u32) {
        create_device(self, cx, id, Proto::Primary);
    }
}

impl zwp_primary_selection_device_v1::Handler for State {
    fn set_selection(&mut self, cx: Cx, source: Option<u32>, serial: u32) -> Res {
        set(self, cx, Proto::Primary, Sel::Primary, source, Some(serial))
    }
}

impl zwp_primary_selection_source_v1::Handler for State {
    fn offer(&mut self, cx: Cx, mime_type: String) -> Res {
        add_mime(self, cx, mime_type)
    }
}

impl zwp_primary_selection_offer_v1::Handler for State {
    fn receive(&mut self, cx: Cx, mime_type: String, fd: OwnedFd) {
        receive(self, cx.key(), &mime_type, fd);
    }
}

impl ext_data_control_manager_v1::Handler for State {
    fn create_data_source(&mut self, cx: Cx, id: Obj) {
        create_source(self, cx, id, Proto::Ext);
    }

    fn get_data_device(&mut self, cx: Cx, id: Obj, _: u32) {
        create_device(self, cx, id, Proto::Ext);
    }
}

impl ext_data_control_device_v1::Handler for State {
    fn set_selection(&mut self, cx: Cx, source: Option<u32>) -> Res {
        set(self, cx, Proto::Ext, Sel::Clipboard, source, None)
    }

    fn set_primary_selection(&mut self, cx: Cx, source: Option<u32>) -> Res {
        set(self, cx, Proto::Ext, Sel::Primary, source, None)
    }
}

impl ext_data_control_source_v1::Handler for State {
    fn offer(&mut self, cx: Cx, mime_type: String) -> Res {
        add_mime(self, cx, mime_type)
    }
}

impl ext_data_control_offer_v1::Handler for State {
    fn receive(&mut self, cx: Cx, mime_type: String, fd: OwnedFd) {
        receive(self, cx.key(), &mime_type, fd);
    }
}

fn create_source(st: &mut State, cx: Cx, id: Obj, proto: Proto) {
    let source = Source { proto, mimes: vec![], actions: None, used: false, toplevel_drag: None };
    st.set((cx.client, id.id), source);
}

fn create_device(st: &mut State, cx: Cx, device: Obj, proto: Proto) {
    let c = cx.client;
    if proto.control() || st.seat.keyboard_client() == Some(c) {
        for sel in SELECTIONS.into_iter().filter(|&s| proto.serves(s)) {
            offer(st, c, proto, device, sel);
        }
    }
}

fn add_mime(st: &mut State, cx: Cx, mime: String) -> Res {
    use ext_data_control_source_v1::error::INVALID_OFFER;
    let Some(s) = st.get_mut::<Source>(cx.key()) else { return Ok(()) };
    cx.error_if(s.used && s.proto.control(), INVALID_OFFER, "offer after set_selection")?;
    s.mimes.push(mime);
    Ok(())
}

fn set(st: &mut State, cx: Cx, proto: Proto, sel: Sel, source: Option<u32>, serial: Option<u32>) -> Res {
    let c = cx.client;
    let new = source.map(|id| (c, id));
    if let Some(id) = source
        && let Some(s) = st.get_mut::<Source>((c, id))
    {
        if s.used {
            let code = match proto {
                Proto::Data => wl_data_device::error::USED_SOURCE,
                Proto::Ext => ext_data_control_device_v1::error::USED_SOURCE,
                Proto::Primary => return Ok(()),
            };
            return Err(cx.error(code, "source already used"));
        }
        if s.actions.is_some() {
            return Err(Error::new(id, wl_data_source::error::INVALID_SOURCE, "drag-and-drop source"));
        }
        s.used = true;
    }
    let allowed = serial.is_none_or(|serial| crate::seat::recent_input(st, c, serial));
    if !proto.control() && (st.seat.keyboard_client() != Some(c) || !allowed) {
        new.into_iter().for_each(|k| cancel(st, k));
        return Ok(());
    }
    let old = mem::replace(&mut st.selections[sel as usize], new);
    if let Some(old) = old.filter(|&old| Some(old) != new) {
        cancel(st, old);
    }
    announce(st, sel);
    Ok(())
}

fn announce(st: &mut State, sel: Sel) {
    let focus = st.seat.keyboard_client();
    offer_to(st, sel, |c, proto| proto.control() || Some(c) == focus);
}

fn offer_to(st: &mut State, sel: Sel, receives: impl Fn(ClientId, Proto) -> bool) {
    let clients = st.clients.iter().flat_map(|(&c, client)| client.objects().map(move |o| (c, o)));
    let devices = clients.filter_map(|(c, o)| Some((c, proto(o.interface)?, o.obj)));
    let targets: Vec<_> = devices.filter(|d| d.1.serves(sel) && receives(d.0, d.1)).collect();
    for (c, proto, device) in targets {
        offer(st, c, proto, device, sel);
    }
}

fn offer(st: &mut State, c: ClientId, proto: Proto, device: Obj, sel: Sel) {
    let source = st.selections[sel as usize];
    let mimes = source.and_then(|k| st.get::<Source>(k)).map(|s| s.mimes.clone()).unwrap_or_default();
    let Some(client) = st.clients.get_mut(&c) else { return };
    macro_rules! send {
        ($device:ident, $offer:ident, $interface:ident, $selection:ident) => {{
            let offer = source.map(|source| {
                client.add_server(Interface::$interface, device.version, Offer { source, dnd: None }.into())
            });
            if let Some(offer) = offer {
                $device::data_offer(&mut client.out, device, offer.id);
                mimes.iter().for_each(|m| $offer::offer(&mut client.out, offer, m));
            }
            $device::$selection(&mut client.out, device, offer.map(|o| o.id));
        }};
    }
    match (proto, sel) {
        (Proto::Data, _) => send!(wl_data_device, wl_data_offer, WlDataOffer, selection),
        (Proto::Primary, _) => send!(
            zwp_primary_selection_device_v1,
            zwp_primary_selection_offer_v1,
            ZwpPrimarySelectionOfferV1,
            selection
        ),
        (Proto::Ext, Sel::Clipboard) => {
            send!(ext_data_control_device_v1, ext_data_control_offer_v1, ExtDataControlOfferV1, selection)
        }
        (Proto::Ext, Sel::Primary) => {
            send!(ext_data_control_device_v1, ext_data_control_offer_v1, ExtDataControlOfferV1, primary_selection)
        }
    }
}

pub fn source_object(st: &State, source: Key) -> Option<(Proto, Obj)> {
    let proto = st.get::<Source>(source)?.proto;
    Some((proto, st.clients.get(&source.0)?.get(source.1)?.obj))
}

pub fn receive(st: &mut State, offer: Key, mime: &str, fd: OwnedFd) {
    let Some(source) = st.get::<Offer>(offer).map(|o| o.source) else { return };
    let Some((proto, obj)) = source_object(st, source) else { return };
    st.send(source.0, |out| match proto {
        Proto::Data => wl_data_source::send(out, obj, mime, fd.as_fd()),
        Proto::Primary => zwp_primary_selection_source_v1::send(out, obj, mime, fd.as_fd()),
        Proto::Ext => ext_data_control_source_v1::send(out, obj, mime, fd.as_fd()),
    });
}

pub fn cancel(st: &mut State, source: Key) {
    let Some((proto, obj)) = source_object(st, source) else { return };
    st.send(source.0, |out| match proto {
        Proto::Data => wl_data_source::cancelled(out, obj),
        Proto::Primary => zwp_primary_selection_source_v1::cancelled(out, obj),
        Proto::Ext => ext_data_control_source_v1::cancelled(out, obj),
    });
}

pub fn source_gone(st: &mut State, source: Key) {
    st.forget::<Offer>(|offer| offer.source == source, |_, _| {});
    for sel in SELECTIONS {
        if st.selections[sel as usize].take_if(|&mut s| s == source).is_some() {
            announce(st, sel);
        }
    }
    dnd::source_gone(st, source);
}

pub fn focus_changed(st: &mut State) {
    let Some(focus) = st.seat.keyboard_client() else { return };
    for sel in SELECTIONS {
        offer_to(st, sel, |c, proto| c == focus && !proto.control());
    }
}
