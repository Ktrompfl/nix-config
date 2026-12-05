use crate::{
    Key, State, caps,
    client::Data,
    privileged::capture::{self, Source},
    xdg,
};
use wire::*;

#[derive(Default)]
pub struct List {
    announced: Vec<String>,
}

pub struct Handle {
    id: Option<String>,
    shown: Option<(String, String)>,
}

struct Entry {
    id: String,
    title: String,
    app_id: String,
    source: Source,
}

fn entries(st: &State, workspaces: bool) -> Vec<Entry> {
    let windows = xdg::managed_windows(st).map(|(w, mapping, info)| Entry {
        id: mapping.to_string(),
        title: info.title.clone(),
        app_id: info.app_id.clone(),
        source: Source::Window(w),
    });
    let spaces = st.shell.workspaces.iter().filter(|_| workspaces).map(|w| Entry {
        id: format!("workspace-{}", w.name),
        title: format!("Workspace {}", w.name),
        app_id: "getaway".into(),
        source: capture::workspace(&w.name),
    });
    windows.chain(spaces).collect()
}

pub fn sync(st: &mut State) {
    let lists = [entries(st, false), entries(st, true)];
    for client in st.clients_with::<List>() {
        let entries = &lists[usize::from(client.caps & caps::WORKSPACE_CAPTURE != 0)];
        let mut new = vec![];
        client.each_state(|_, list, l: &mut List| {
            new.extend(entries.iter().filter(|e| !l.announced.contains(&e.id)).map(|e| (list, e.id.clone())));
            l.announced = entries.iter().map(|e| e.id.clone()).collect();
        });
        for (list, id) in new {
            let h = Handle { id: Some(id.clone()), shown: None };
            let handle = client.add_server(Interface::ExtForeignToplevelHandleV1, list.version, h.into());
            ext_foreign_toplevel_list_v1::toplevel(&mut client.out, list, handle.id);
            ext_foreign_toplevel_handle_v1::identifier(&mut client.out, handle, &id);
        }
        client.each_state(|out, handle, h: &mut Handle| {
            let Some(id) = &h.id else { return };
            let Some(e) = entries.iter().find(|e| &e.id == id) else {
                h.id = None;
                return ext_foreign_toplevel_handle_v1::closed(out, handle);
            };
            let shown = Some((e.title.clone(), e.app_id.clone()));
            if h.shown != shown {
                ext_foreign_toplevel_handle_v1::title(out, handle, &e.title);
                ext_foreign_toplevel_handle_v1::app_id(out, handle, &e.app_id);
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

pub fn source_of(st: &State, handle: Key) -> Option<Source> {
    let id = st.get::<Handle>(handle)?.id.as_ref()?;
    let workspaces = st.clients.get(&handle.0).is_some_and(|c| c.caps & caps::WORKSPACE_CAPTURE != 0);
    entries(st, workspaces).into_iter().find(|e| &e.id == id).map(|e| e.source)
}
