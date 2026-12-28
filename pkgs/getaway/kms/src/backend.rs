use crate::{Client, Event, Leds, Mode, OutputId, Planes};
use std::{
    error::Error,
    os::fd::{BorrowedFd, OwnedFd},
};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub enum Target<'a> {
    Memory(&'a mut [u32]),
    Dmabuf(u64, &'a gfx::Dmabuf),
}

pub type Cursor<'a> = crate::CursorImage<'a>;
use crate::CursorUpdate;

pub struct Frame<'a> {
    pub planes: Planes<'a>,
    pub keep: bool,
    pub cursor: Option<Cursor<'a>>,
    pub tearing: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Nothing,
    Composited,
    Scanout,
    Kept,
}

pub type Compose<'a> = &'a mut dyn FnMut(Target) -> Result<Option<OwnedFd>>;

pub trait Backend {
    fn fds(&self) -> Vec<BorrowedFd<'_>>;
    fn dispatch(&mut self, readable: bool, events: &mut Vec<Event>);
    fn ready(&self, output: OutputId) -> bool;
    fn show(&mut self, output: OutputId, frame: Frame, compose: Compose) -> Result<Shown>;

    fn forget(&mut self, _serials: &[u64]) {}
    fn configure(&mut self, _output: OutputId, _mode: Option<Mode>, _vrr: bool, _enabled: bool) -> Result<()> {
        Ok(())
    }
    fn test(&self, _output: OutputId, _mode: Option<Mode>, _vrr: bool) -> Result<()> {
        Ok(())
    }
    fn cursor_size(&self, _output: OutputId) -> Option<(i32, i32)> {
        None
    }
    fn set_cursor(&mut self, _output: OutputId, _cursor: Option<Cursor>) -> CursorUpdate {
        CursorUpdate::Atomic
    }
    fn can_overlay(&self, _output: OutputId, _client: Client) -> bool {
        false
    }
    fn vblank_events(&self, _output: OutputId) -> bool {
        false
    }
    fn request_vblank(&mut self, _output: OutputId) -> bool {
        false
    }
    fn gamma_size(&self, _output: OutputId) -> Option<u32> {
        None
    }
    fn scanout_formats(&self, _output: OutputId) -> Option<(u64, Vec<(u32, u64)>)> {
        None
    }
    fn set_gamma(&mut self, _output: OutputId, _ramps: Option<Vec<u16>>) {}
    fn needs_commit(&self, _output: OutputId) -> bool {
        false
    }
    fn scanned_out(&self) -> Vec<u64> {
        vec![]
    }
    fn session(&self) -> bool {
        false
    }
    fn switch_vt(&mut self, _vt: i32) {}
    fn configure_inputs(&mut self, _config: crate::Config) {}
    fn inputs(&self) -> Vec<(crate::DeviceKind, String)> {
        vec![]
    }
    fn set_leds(&mut self, _leds: Leds) {}
}
