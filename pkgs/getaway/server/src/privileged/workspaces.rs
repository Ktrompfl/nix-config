use crate::{
    Key, State,
    client::{self, Data},
};
use backend::OutputId;
use wire::{ext_workspace_handle_v1::workspace_capabilities::ACTIVATE, *};

#[derive(Default)]
pub struct Manager {
    names: Vec<String>,
    outputs: Vec<OutputId>,
    pending: Vec<String>,
    announced: bool,
}

pub struct Group {
    manager: u32,
    output: OutputId,
    entered: Vec<u32>,
}

pub struct Workspace {
    manager: u32,
    name: String,
    group: Option<Obj>,
    shown: Option<(u32, u32)>,
}

pub fn sync(st: &mut State) {
    let (list, outputs) = (st.shell.workspaces.clone(), crate::output::in_layout(st));
    let names: Vec<String> = list.iter().map(|w| w.name.clone()).collect();
    for client in st.clients_with::<Manager>() {
        let (mut managers, mut new, mut changed) = (vec![], vec![], vec![]);
        client.each_state(|_, manager, m: &mut Manager| {
            managers.push(manager);
            new.extend(outputs.iter().filter(|x| !m.outputs.contains(x)).map(|&x| (manager, Ok(x))));
            new.extend(names.iter().filter(|w| !m.names.contains(w)).map(|w| (manager, Err(w.clone()))));
            (m.outputs, m.names) = (outputs.clone(), names.clone());
            if !std::mem::replace(&mut m.announced, true) {
                changed.push(manager.id);
            }
        });
        for (manager, new) in new {
            changed.push(manager.id);
            match new {
                Ok(output) => {
                    let g = Group { manager: manager.id, output, entered: vec![] };
                    let group = client.add_server(Interface::ExtWorkspaceGroupHandleV1, manager.version, g.into());
                    ext_workspace_manager_v1::workspace_group(&mut client.out, manager, group.id);
                    ext_workspace_group_handle_v1::capabilities(&mut client.out, group, 0);
                }
                Err(name) => {
                    let w = Workspace { manager: manager.id, name: name.clone(), group: None, shown: None };
                    let workspace = client.add_server(Interface::ExtWorkspaceHandleV1, manager.version, w.into());
                    let out = &mut client.out;
                    ext_workspace_manager_v1::workspace(out, manager, workspace.id);
                    ext_workspace_handle_v1::id(out, workspace, &name);
                    ext_workspace_handle_v1::name(out, workspace, &name);
                    ext_workspace_handle_v1::capabilities(out, workspace, ACTIVATE);
                }
            }
        }
        let groups: Vec<(Obj, u32, OutputId)> =
            client.states::<Group>().map(|(obj, g)| (obj, g.manager, g.output)).collect();
        let live = |manager: u32| managers.iter().any(|m| m.id == manager);
        let mut removed = vec![];
        client.each_state(|out, obj, w: &mut Workspace| {
            if !live(w.manager) {
                return;
            }
            let workspace = list.iter().enumerate().find(|x| x.1.name == w.name);
            let wanted = workspace.and_then(|x| groups.iter().find(|g| g.1 == w.manager && Some(g.2) == x.1.output));
            let wanted = wanted.filter(|g| outputs.contains(&g.2)).map(|g| g.0);
            if w.group != wanted {
                if let Some(group) = w.group.filter(|g| groups.iter().any(|x| x.0 == *g)) {
                    ext_workspace_group_handle_v1::workspace_leave(out, group, obj.id);
                }
                if let Some(group) = wanted {
                    ext_workspace_group_handle_v1::workspace_enter(out, group, obj.id);
                }
                w.group = wanted;
                changed.push(w.manager);
            }
            use ext_workspace_handle_v1::state::*;
            let shown = workspace.map(|(order, x)| {
                (if x.active { ACTIVE } else { 0 } | if x.urgent { URGENT } else { 0 }, order as u32)
            });
            match shown {
                None => {
                    ext_workspace_handle_v1::removed(out, obj);
                    changed.push(w.manager);
                    removed.push(obj.id);
                }
                Some((state, order)) if w.shown != shown => {
                    ext_workspace_handle_v1::state(out, obj, state);
                    ext_workspace_handle_v1::coordinates(out, obj, &order.to_ne_bytes());
                    w.shown = shown;
                    changed.push(w.manager);
                }
                _ => {}
            }
        });
        let wl_outputs = client.outputs();
        client.each_state(|out, group, g: &mut Group| {
            if !live(g.manager) {
                return;
            }
            if !outputs.contains(&g.output) {
                changed.push(g.manager);
                ext_workspace_group_handle_v1::removed(out, group);
                removed.push(group.id);
            } else if client::enter(&mut g.entered, &wl_outputs, &[g.output], |id, enter| match enter {
                true => ext_workspace_group_handle_v1::output_enter(out, group, id),
                false => ext_workspace_group_handle_v1::output_leave(out, group, id),
            }) {
                changed.push(g.manager);
            }
        });
        for id in removed {
            client.get_mut(id).into_iter().for_each(|o| o.state = Data::None);
        }
        for manager in managers.into_iter().filter(|m| changed.contains(&m.id)) {
            ext_workspace_manager_v1::done(&mut client.out, manager);
        }
    }
}

pub fn name_of(st: &State, workspace: Key) -> Option<String> {
    Some(st.get::<Workspace>(workspace)?.name.clone())
}

impl ext_workspace_manager_v1::Handler for State {
    fn commit(&mut self, cx: Cx) {
        let Some(manager) = self.get_mut::<Manager>(cx.key()) else { return };
        for name in std::mem::take(&mut manager.pending) {
            self.policy.wm().activate_workspace(&name);
            self.shell.dirty = true;
        }
    }

    fn stop(&mut self, cx: Cx) {
        crate::client::send_destructor(self, cx.client, cx.obj, ext_workspace_manager_v1::finished);
    }
}

impl ext_workspace_handle_v1::Handler for State {
    fn activate(&mut self, cx: Cx) {
        let Some(w) = self.get::<Workspace>(cx.key()) else { return };
        let (manager, name) = ((cx.client, w.manager), w.name.clone());
        if let Some(m) = self.get_mut::<Manager>(manager) {
            m.pending.push(name);
        }
    }
}
