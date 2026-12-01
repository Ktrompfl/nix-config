use crate::{Key, State, client::Data, xdg};
use wire::*;
use wm::WindowId;

#[derive(Default)]
pub struct List {
    announced: Vec<u64>,
}

pub struct Handle {
    mapping: Option<u64>,
    shown: Option<(String, String)>,
}

pub fn sync(st: &mut State) {
    let windows: Vec<(u64, String, String)> =
        xdg::managed_windows(st).map(|(_, mapping, info)| (mapping, info.title.clone(), info.app_id.clone())).collect();
    for client in st.clients_with::<List>() {
        let mut new = vec![];
        client.each_state(|_, list, l: &mut List| {
            new.extend(windows.iter().filter(|w| !l.announced.contains(&w.0)).map(|w| (list, w.0)));
            l.announced = windows.iter().map(|w| w.0).collect();
        });
        for (list, mapping) in new {
            let h = Handle { mapping: Some(mapping), shown: None };
            let handle = client.add_server(Interface::ExtForeignToplevelHandleV1, list.version, h.into());
            ext_foreign_toplevel_list_v1::toplevel(&mut client.out, list, handle.id);
            ext_foreign_toplevel_handle_v1::identifier(&mut client.out, handle, &mapping.to_string());
        }
        client.each_state(|out, handle, h: &mut Handle| {
            let Some(mapping) = h.mapping else { return };
            let Some((_, title, app_id)) = windows.iter().find(|w| w.0 == mapping) else {
                h.mapping = None;
                return ext_foreign_toplevel_handle_v1::closed(out, handle);
            };
            let shown = Some((title.clone(), app_id.clone()));
            if h.shown != shown {
                ext_foreign_toplevel_handle_v1::title(out, handle, title);
                ext_foreign_toplevel_handle_v1::app_id(out, handle, app_id);
                ext_foreign_toplevel_handle_v1::done(out, handle);
                h.shown = shown;
            }
        });
    }
}

impl ext_foreign_toplevel_list_v1::Handler for State {
    fn stop(&mut self, cx: Cx) {
        self.set(cx.key(), Data::None);
        self.send(cx.client, |out| ext_foreign_toplevel_list_v1::finished(out, cx.obj));
    }
}

pub fn window_of(st: &State, handle: Key) -> Option<WindowId> {
    let h = st.get::<Handle>(handle)?;
    xdg::managed_windows(st).find(|w| Some(w.1) == h.mapping).map(|w| w.0)
}
