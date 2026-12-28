use crate::{State, output};
use kms::OutputId;
use wire::{zwlr_output_power_v1 as power, *};

pub struct Control(OutputId);

impl zwlr_output_power_manager_v1::Handler for State {
    fn get_output_power(&mut self, cx: Cx, control: Obj, output: u32) {
        let c = cx.client;
        match self.client(c).output(output).and_then(|o| output::find(self, o)).map(|o| (o.id, mode(o.off))) {
            Some((output, mode)) => {
                self.set((c, control.id), Control(output));
                self.send(c, |out| power::mode(out, control, mode));
            }
            None => self.send(c, |out| power::failed(out, control)),
        }
    }
}

impl zwlr_output_power_v1::Handler for State {
    fn set_mode(&mut self, cx: Cx, mode: u32) -> Res {
        use power::mode::*;
        let Some(&Control(output)) = self.get(cx.key()) else { return Ok(()) };
        match mode {
            ON | OFF => set(self, output, mode == OFF),
            _ => return Err(cx.error(power::error::INVALID_MODE, "unknown power mode")),
        }
        Ok(())
    }
}

fn mode(off: bool) -> u32 {
    if off { power::mode::OFF } else { power::mode::ON }
}

pub fn set(st: &mut State, id: OutputId, off: bool) {
    let Some(o) = output::find_mut(st, id).filter(|o| o.off != off) else { return };
    o.off = off;
    output::reconfigure(st);
    st.each(|out, obj, c: &mut Control| {
        if c.0 == id {
            power::mode(out, obj, mode(off));
        }
    });
}

pub fn output_removed(st: &mut State, id: OutputId) {
    st.forget::<Control>(|c| c.0 == id, power::failed);
}
