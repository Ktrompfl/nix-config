use crate::State;
use backend::OutputId;
use std::{fs::File, io::Read, os::fd::OwnedFd, os::unix::fs::FileExt};
use wire::*;

pub struct Control {
    pub output: OutputId,
    size: u32,
}

impl zwlr_gamma_control_manager_v1::Handler for State {
    fn get_gamma_control(&mut self, cx: Cx, control: Obj, output: u32) -> Res {
        let c = cx.client;
        let output = self.client(c).output(output);
        let taken = |o: OutputId| self.states::<Control>().any(|g| g.2.output == o);
        match output.filter(|&o| !taken(o)).and_then(|o| Some((o, self.backend.gamma_size(o)?))) {
            Some((output, size)) => {
                self.set((c, control.id), Control { output, size });
                self.send(c, |out| zwlr_gamma_control_v1::gamma_size(out, control, size));
            }
            None => self.send(c, |out| zwlr_gamma_control_v1::failed(out, control)),
        }
        Ok(())
    }
}

impl zwlr_gamma_control_v1::Handler for State {
    fn set_gamma(&mut self, cx: Cx, fd: OwnedFd) -> Res {
        let Some(&Control { output, size }) = self.get(cx.key()) else { return Ok(()) };
        let mut bytes = vec![0; size as usize * 6];
        let wrong = || cx.error(zwlr_gamma_control_v1::error::INVALID_GAMMA, "gamma ramps have the wrong size");
        let mut file = File::from(fd);
        match file.metadata() {
            Ok(m) if m.is_file() && m.len() != bytes.len() as u64 => return Err(wrong()),
            Ok(m) if m.is_file() => file.read_exact_at(&mut bytes, 0).map_err(|_| wrong())?,
            _ => {
                let _ = rustix::fs::fcntl_setfl(&file, rustix::fs::OFlags::NONBLOCK);
                match file.read_exact(&mut bytes).and_then(|()| file.read(&mut [0])) {
                    Ok(0) => {}
                    Ok(_) => return Err(wrong()),
                    Err(_) => {
                        self.set(cx.key(), crate::client::Data::None);
                        set(self, output, None);
                        self.send(cx.client, |out| zwlr_gamma_control_v1::failed(out, cx.obj));
                        return Ok(());
                    }
                }
            }
        }
        let ramps = bytes.as_chunks::<2>().0.iter().map(|&b| u16::from_ne_bytes(b)).collect();
        set(self, output, Some(ramps));
        Ok(())
    }
}

pub fn set(st: &mut State, output: OutputId, ramps: Option<Vec<u16>>) {
    st.backend.set_gamma(output, ramps);
    st.render_dirty = true;
}

pub fn failed(st: &mut State, id: OutputId) {
    st.forget::<Control>(|g| g.output == id, zwlr_gamma_control_v1::failed);
}
