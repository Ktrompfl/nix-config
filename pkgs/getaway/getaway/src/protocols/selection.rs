use crate::{ClientId, Key, State, dnd};
use std::{
    mem,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};
use wire::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sel {
    Clipboard,
    Primary,
}

#[derive(Default)]
pub struct Transfer {
    selections: [Option<Key>; 2],
    pub drag: Option<dnd::Drag>,
}

const SELECTIONS: [Sel; 2] = [Sel::Clipboard, Sel::Primary];

pub struct Source {
    pub protocol: &'static Protocol,
    pub mimes: Vec<String>,
    pub actions: Option<u32>,
    pub used: bool,
    pub toplevel_drag: Option<(u32, Option<Key>, (i32, i32))>,
}

pub struct Offer {
    pub source: Key,
    pub dnd: Option<dnd::Offer>,
}

pub struct Protocol {
    control: bool,
    device: Interface,
    offer: Interface,
    announce: fn(&mut Out, Obj, u32),
    mime: fn(&mut Out, Obj, &str),
    select: [Option<fn(&mut Out, Obj, Option<u32>)>; 2],
    send: fn(&mut Out, Obj, &str, BorrowedFd),
    cancelled: fn(&mut Out, Obj),
}

macro_rules! protocols {
    ($($name:ident $control:literal: $manager:ident { $create_source:ident, $get_device:ident },
       $device:ident $device_id:ident { $($set:ident($sel:ident $(, $serial:ident)?)),* } $select:expr,
       $source:ident { $($source_extra:item)* },
       $offer:ident $offer_id:ident { $($offer_extra:item)* } $([ $($device_extra:item)* ])?;)*) => {
        $(
            static $name: Protocol = Protocol {
                control: $control,
                device: Interface::$device_id,
                offer: Interface::$offer_id,
                announce: $device::data_offer,
                mime: $offer::offer,
                select: $select,
                send: $source::send,
                cancelled: $source::cancelled,
            };

            impl $manager::Handler for State {
                fn $create_source(&mut self, cx: Cx, id: Obj) {
                    let source = Source { protocol: &$name, mimes: vec![], actions: None, used: false, toplevel_drag: None };
                    self.set((cx.client, id.id), source);
                }

                fn $get_device(&mut self, cx: Cx, id: Obj, _: u32) {
                    create_device(self, cx.client, id, &$name);
                }
            }

            impl $device::Handler for State {
                $(fn $set(&mut self, cx: Cx, source: Option<u32> $(, $serial: u32)?) -> Res {
                    set(self, cx, &$name, Sel::$sel, source, None$(.or(Some($serial)))?)
                })*
                $($($device_extra)*)?
            }

            impl $source::Handler for State {
                fn offer(&mut self, cx: Cx, mime_type: String) -> Res {
                    add_mime(self, cx, mime_type)
                }

                $($source_extra)*
            }

            impl $offer::Handler for State {
                fn receive(&mut self, cx: Cx, mime_type: String, fd: OwnedFd) {
                    receive(self, cx.key(), &mime_type, fd);
                }

                $($offer_extra)*
            }
        )*

        static PROTOCOLS: &[&Protocol] = &[$(&$name),*];
    };
}

protocols! {
    DATA false: wl_data_device_manager { create_data_source, get_data_device },
        wl_data_device WlDataDevice { set_selection(Clipboard, serial) } [Some(wl_data_device::selection), None],
        wl_data_source {
            fn set_actions(&mut self, cx: Cx, dnd_actions: u32) -> Res {
                dnd::source_actions(self, cx, dnd_actions)
            }
        },
        wl_data_offer WlDataOffer {
            fn accept(&mut self, cx: Cx, _: u32, mime_type: Option<String>) {
                dnd::accept(self, cx, mime_type);
            }

            fn finish(&mut self, cx: Cx) -> Res {
                dnd::finish(self, cx)
            }

            fn set_actions(&mut self, cx: Cx, dnd_actions: u32, preferred_action: u32) -> Res {
                dnd::offer_actions(self, cx, dnd_actions, preferred_action)
            }
        } [
            fn start_drag(&mut self, cx: Cx, source: Option<u32>, origin: u32, icon: Option<u32>, serial: u32) -> Res {
                dnd::start(self, cx, source, (origin, serial), icon)
            }
        ];
    PRIMARY false: zwp_primary_selection_device_manager_v1 { create_source, get_device },
        zwp_primary_selection_device_v1 ZwpPrimarySelectionDeviceV1 { set_selection(Primary, serial) }
            [None, Some(zwp_primary_selection_device_v1::selection)],
        zwp_primary_selection_source_v1 {},
        zwp_primary_selection_offer_v1 ZwpPrimarySelectionOfferV1 {};
    CONTROL true: ext_data_control_manager_v1 { create_data_source, get_data_device },
        ext_data_control_device_v1 ExtDataControlDeviceV1 {
            set_selection(Clipboard), set_primary_selection(Primary)
        } [Some(ext_data_control_device_v1::selection), Some(ext_data_control_device_v1::primary_selection)],
        ext_data_control_source_v1 {},
        ext_data_control_offer_v1 ExtDataControlOfferV1 {};
}

fn create_device(st: &mut State, c: ClientId, device: Obj, protocol: &Protocol) {
    if protocol.control || st.seat.keyboard.client() == Some(c) {
        SELECTIONS.into_iter().for_each(|sel| offer(st, c, protocol, device, sel));
    }
}

fn add_mime(st: &mut State, cx: Cx, mime: String) -> Res {
    use ext_data_control_source_v1::error::INVALID_OFFER;
    let Some(s) = st.get_mut::<Source>(cx.key()) else { return Ok(()) };
    cx.error_if(s.used && s.protocol.control, INVALID_OFFER, "offer after set_selection")?;
    s.mimes.push(mime);
    Ok(())
}

fn set(st: &mut State, cx: Cx, protocol: &Protocol, sel: Sel, source: Option<u32>, serial: Option<u32>) -> Res {
    let c = cx.client;
    let new = source.map(|id| (c, id));
    if let Some(id) = source
        && let Some(s) = st.get_mut::<Source>((c, id))
    {
        if s.used {
            let code = ext_data_control_device_v1::error::USED_SOURCE;
            return cx.error_if(protocol.control, code, "source already used");
        }
        if s.actions.is_some() {
            return Err(Error::new(id, wl_data_source::error::INVALID_SOURCE, "drag-and-drop source"));
        }
        s.used = true;
    }
    let allowed = serial.is_none_or(|serial| crate::input::recent_input(st, c, serial));
    if !protocol.control && (st.seat.keyboard.client() != Some(c) || !allowed) {
        new.into_iter().for_each(|k| cancel(st, k));
        return Ok(());
    }
    let old = mem::replace(&mut st.transfer.selections[sel as usize], new);
    if let Some(old) = old.filter(|&old| Some(old) != new) {
        cancel(st, old);
    }
    announce(st, sel);
    Ok(())
}

fn announce(st: &mut State, sel: Sel) {
    let focus = st.seat.keyboard.client();
    offer_to(st, sel, |c, protocol| protocol.control || Some(c) == focus);
}

fn offer_to(st: &mut State, sel: Sel, receives: impl Fn(ClientId, &Protocol) -> bool) {
    let mut targets = vec![];
    for (&c, client) in &st.clients {
        for &protocol in PROTOCOLS.iter().filter(|p| receives(c, p)) {
            targets.extend(client.of(protocol.device).map(|device| (c, protocol, device)));
        }
    }
    targets.into_iter().for_each(|(c, protocol, device)| offer(st, c, protocol, device, sel));
}

fn offer(st: &mut State, c: ClientId, protocol: &Protocol, device: Obj, sel: Sel) {
    let Some(select) = protocol.select[sel as usize] else { return };
    let source = st.transfer.selections[sel as usize];
    let mimes = source.and_then(|k| st.get::<Source>(k)).map(|s| s.mimes.clone()).unwrap_or_default();
    let Some(client) = st.clients.get_mut(&c) else { return };
    let offer = source.map(|source| {
        let offer = client.add_server(protocol.offer, device.version, Offer { source, dnd: None });
        (protocol.announce)(&mut client.out, device, offer.id);
        mimes.iter().for_each(|m| (protocol.mime)(&mut client.out, offer, m));
        offer.id
    });
    select(&mut client.out, device, offer);
}

pub fn source_object(st: &State, source: Key) -> Option<(&'static Protocol, Obj)> {
    let protocol = st.get::<Source>(source)?.protocol;
    Some((protocol, st.clients.get(&source.0)?.get(source.1)?.obj))
}

fn receive(st: &mut State, offer: Key, mime: &str, fd: OwnedFd) {
    let Some(source) = st.get::<Offer>(offer).map(|o| o.source) else { return };
    let Some((protocol, obj)) = source_object(st, source) else { return };
    st.send(source.0, |out| (protocol.send)(out, obj, mime, fd.as_fd()));
}

pub fn cancel(st: &mut State, source: Key) {
    let Some((protocol, obj)) = source_object(st, source) else { return };
    st.send(source.0, |out| (protocol.cancelled)(out, obj));
}

pub fn source_gone(st: &mut State, source: Key) {
    st.forget::<Offer>(|offer| offer.source == source, |_, _| {});
    for sel in SELECTIONS {
        if st.transfer.selections[sel as usize].take_if(|&mut s| s == source).is_some() {
            announce(st, sel);
        }
    }
    dnd::source_gone(st, source);
}

pub fn focus_changed(st: &mut State) {
    let Some(focus) = st.seat.keyboard.client() else { return };
    for sel in SELECTIONS {
        offer_to(st, sel, |c, protocol| c == focus && !protocol.control);
    }
}
