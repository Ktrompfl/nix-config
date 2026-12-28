use crate::{State, client, events::EventFlags};
use rustix::net::{AddressFamily, sockopt};
use std::{
    os::{fd::OwnedFd, unix::net::UnixListener},
    rc::Rc,
};
use wire::*;

#[derive(Debug, Default)]
pub struct Sandbox {
    pub engine: Option<String>,
    pub app_id: Option<String>,
    pub instance_id: Option<String>,
}

pub struct Context {
    fds: Option<(OwnedFd, OwnedFd)>,
    sandbox: Sandbox,
}

pub struct Listener {
    socket: UnixListener,
    close: OwnedFd,
    tokens: [u64; 2],
    sandbox: Rc<Sandbox>,
}

impl wp_security_context_manager_v1::Handler for State {
    fn create_listener(&mut self, cx: Cx, id: Obj, listen_fd: OwnedFd, close_fd: OwnedFd) -> Res {
        use wp_security_context_manager_v1::error::*;
        cx.error_if(self.client(cx.client).sandbox.is_some(), NESTED, "nested security contexts are forbidden")?;
        let unix = sockopt::socket_domain(&listen_fd).is_ok_and(|d| d == AddressFamily::UNIX);
        if !unix || !sockopt::socket_acceptconn(&listen_fd).unwrap_or(false) {
            return Err(cx.error(INVALID_LISTEN_FD, "not a listening unix socket"));
        }
        let context = Context { fds: Some((listen_fd, close_fd)), sandbox: Sandbox::default() };
        self.set((cx.client, id.id), context);
        Ok(())
    }
}

impl wp_security_context_v1::Handler for State {
    fn set_sandbox_engine(&mut self, cx: Cx, name: String) -> Res {
        set(self, cx, |s| &mut s.engine, name)
    }

    fn set_app_id(&mut self, cx: Cx, app_id: String) -> Res {
        set(self, cx, |s| &mut s.app_id, app_id)
    }

    fn set_instance_id(&mut self, cx: Cx, instance_id: String) -> Res {
        set(self, cx, |s| &mut s.instance_id, instance_id)
    }

    fn commit(&mut self, cx: Cx) -> Res {
        let context = self.get_mut::<Context>(cx.key()).expect("security context object has state");
        let Some((listen, close)) = context.fds.take() else { return Err(used(cx)) };
        let sandbox = Rc::new(std::mem::take(&mut context.sandbox));
        let socket = UnixListener::from(listen);
        let registered = socket.set_nonblocking(true).is_ok();
        let tokens = [self.events.add(&socket, ready), self.events.add(&close, ready)].map(Result::unwrap_or_default);
        log::debug!("security context {sandbox:?} committed");
        let listener = Listener { socket, close, tokens, sandbox };
        match registered && !tokens.contains(&0) {
            true => self.listeners.push(listener),
            false => remove(self, listener),
        }
        Ok(())
    }
}

fn set(st: &mut State, cx: Cx, field: fn(&mut Sandbox) -> &mut Option<String>, value: String) -> Res {
    let context = st.get_mut::<Context>(cx.key()).expect("security context object has state");
    if context.fds.is_none() {
        return Err(used(cx));
    }
    let slot = field(&mut context.sandbox);
    cx.error_if(slot.is_some(), wp_security_context_v1::error::ALREADY_SET, "metadata already set")?;
    *slot = Some(value);
    Ok(())
}

fn used(cx: Cx) -> Error {
    cx.error(wp_security_context_v1::error::ALREADY_USED, "security context already committed")
}

fn ready(st: &mut State, token: u64, flags: EventFlags) {
    let Some(index) = st.listeners.iter().position(|l| l.tokens.contains(&token)) else { return };
    if token == st.listeners[index].tokens[1] || flags.intersects(EventFlags::HUP | EventFlags::ERR) {
        let listener = st.listeners.swap_remove(index);
        return remove(st, listener);
    }
    while let Ok((stream, _)) = st.listeners[index].socket.accept() {
        let sandbox = st.listeners[index].sandbox.clone();
        client::add(st, stream, 0, Some(sandbox));
    }
}

fn remove(st: &mut State, listener: Listener) {
    st.events.remove(listener.tokens[0], &listener.socket);
    st.events.remove(listener.tokens[1], &listener.close);
}
