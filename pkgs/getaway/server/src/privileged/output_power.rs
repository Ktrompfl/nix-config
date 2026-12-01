use crate::{State, output};
use backend::OutputId;
use wire::*;

pub struct Control(OutputId);

impl zwlr_output_power_manager_v1::Handler for State {
    fn get_output_power(&mut self, cx: Cx, control: Obj, output: u32) {
        let c = cx.client;
        match self.client(c).output(output).and_then(|o| output::find(self, o)).map(|o| (o.id, mode(o.off))) {
            Some((output, mode)) => {
                self.set((c, control.id), Control(output));
                self.send(c, |out| zwlr_output_power_v1::mode(out, control, mode));
            }
            None => self.send(c, |out| zwlr_output_power_v1::failed(out, control)),
        }
    }
}

impl zwlr_output_power_v1::Handler for State {
    fn set_mode(&mut self, cx: Cx, mode: u32) -> Res {
        use zwlr_output_power_v1::mode::*;
        let Some(&Control(output)) = self.get(cx.key()) else { return Ok(()) };
        match mode {
            ON | OFF => set(self, output, mode == OFF),
            _ => return Err(cx.error(zwlr_output_power_v1::error::INVALID_MODE, "unknown power mode")),
        }
        Ok(())
    }
}

fn mode(off: bool) -> u32 {
    if off { zwlr_output_power_v1::mode::OFF } else { zwlr_output_power_v1::mode::ON }
}

pub fn set(st: &mut State, id: OutputId, off: bool) {
    let Some(o) = output::find_mut(st, id).filter(|o| o.off != off) else { return };
    o.off = off;
    output::reconfigure(st);
    st.each(|out, obj, c: &mut Control| {
        if c.0 == id {
            zwlr_output_power_v1::mode(out, obj, mode(off));
        }
    });
}

pub fn output_removed(st: &mut State, id: OutputId) {
    st.forget::<Control>(|c| c.0 == id, zwlr_output_power_v1::failed);
}
