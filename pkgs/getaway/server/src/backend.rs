use backend::{Event, Leds, Mode, OutputId};
use kms::Kms;
use std::{
    error::Error,
    os::fd::{BorrowedFd, OwnedFd},
};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub enum Target<'a> {
    Memory(&'a mut [u32]),
    Dmabuf(u64, &'a gfx::Dmabuf),
}

pub type Cursor<'a> = kms::CursorImage<'a>;
pub use kms::CursorUpdate;

pub struct Frame<'a> {
    pub scanout: Option<(u64, &'a gfx::Dmabuf, (i32, i32))>,
    pub overlay: Option<(u64, &'a gfx::Dmabuf, (i32, i32))>,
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
    fn dispatch(&mut self, readable: bool, events: &mut Vec<Event>) -> Result<()>;
    fn ready(&self, output: OutputId) -> bool;
    fn show(&mut self, output: OutputId, frame: Frame, compose: Compose) -> Result<Shown>;

    fn forget(&mut self, _serials: &[u64]) {}
    fn configure(&mut self, _output: OutputId, _mode: Option<Mode>, _vrr: bool, _enabled: bool) -> Result<()> {
        Ok(())
    }
    fn test(&self, _output: OutputId, _mode: Option<Mode>, _vrr: bool) -> Result<()> {
        Ok(())
    }
    fn computes_modifiers(&self) -> bool {
        false
    }
    fn cursor_size(&self, _output: OutputId) -> Option<(i32, i32)> {
        None
    }
    fn set_cursor(&mut self, _output: OutputId, _cursor: Option<Cursor>) -> CursorUpdate {
        CursorUpdate::Atomic
    }
    fn can_overlay(&self, _output: OutputId, _key: u64, _dmabuf: &gfx::Dmabuf, _at: (i32, i32)) -> bool {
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
    fn configure_inputs(&mut self, _config: kms::Config) {}
    fn inputs(&self) -> Vec<(kms::DeviceKind, String)> {
        vec![]
    }
    fn set_leds(&mut self, _leds: Leds) {}
}

impl Backend for Kms {
    fn fds(&self) -> Vec<BorrowedFd<'_>> {
        Kms::fds(self)
    }

    fn dispatch(&mut self, readable: bool, events: &mut Vec<Event>) -> Result<()> {
        Kms::dispatch(self, readable, events)
    }

    fn ready(&self, output: OutputId) -> bool {
        Kms::ready(self, output)
    }

    fn show(&mut self, id: OutputId, frame: Frame, compose: Compose) -> Result<Shown> {
        let overlay = frame.overlay.map(|(key, dmabuf, at)| kms::OverlayImage { key, dmabuf, at });
        if let Some((serial, dmabuf, at)) = frame.scanout.filter(|(s, d, at)| self.can_scanout(id, *s, d, *at)) {
            match self.present(id, kms::Primary::Client(serial, dmabuf, at), frame.cursor, None, frame.tearing) {
                Ok(()) => return Ok(Shown::Scanout),
                Err(e) => log::debug!("direct scanout refused, compositing: {e}"),
            }
        }
        if frame.keep && self.has_front(id) {
            return self.present(id, kms::Primary::Keep, frame.cursor, overlay, frame.tearing).map(|()| Shown::Kept);
        }
        let Some((slot, scanout)) = self.next_buffer(id) else { return Ok(Shown::Nothing) };
        let fence = compose(Target::Dmabuf(scanout.serial, &scanout.dmabuf))?;
        self.present(id, kms::Primary::Slot(slot, fence), frame.cursor, overlay, frame.tearing)
            .map(|()| Shown::Composited)
    }

    fn forget(&mut self, serials: &[u64]) {
        self.forget_clients(serials.iter().copied())
    }

    fn configure(&mut self, output: OutputId, mode: Option<Mode>, vrr: bool, enabled: bool) -> Result<()> {
        Kms::configure(self, output, mode, vrr, enabled)
    }

    fn test(&self, output: OutputId, mode: Option<Mode>, vrr: bool) -> Result<()> {
        Kms::test(self, output, mode, vrr)
    }

    fn computes_modifiers(&self) -> bool {
        true
    }

    fn cursor_size(&self, output: OutputId) -> Option<(i32, i32)> {
        Kms::cursor_size(self, output)
    }

    fn set_cursor(&mut self, output: OutputId, cursor: Option<Cursor>) -> CursorUpdate {
        Kms::set_cursor(self, output, cursor)
    }

    fn vblank_events(&self, output: OutputId) -> bool {
        Kms::vblank_events(self, output)
    }

    fn can_overlay(&self, output: OutputId, key: u64, dmabuf: &gfx::Dmabuf, at: (i32, i32)) -> bool {
        Kms::can_overlay(self, output, key, dmabuf, at)
    }

    fn request_vblank(&mut self, output: OutputId) -> bool {
        Kms::request_vblank(self, output)
    }

    fn gamma_size(&self, output: OutputId) -> Option<u32> {
        Kms::gamma_size(self, output)
    }

    fn scanout_formats(&self, output: OutputId) -> Option<(u64, Vec<(u32, u64)>)> {
        Kms::scanout_formats(self, output).map(|(device, formats)| (device, formats.to_vec()))
    }

    fn set_gamma(&mut self, output: OutputId, ramps: Option<Vec<u16>>) {
        Kms::set_gamma(self, output, ramps)
    }

    fn needs_commit(&self, output: OutputId) -> bool {
        Kms::needs_commit(self, output)
    }

    fn scanned_out(&self) -> Vec<u64> {
        Kms::scanned_out(self)
    }

    fn session(&self) -> bool {
        true
    }

    fn configure_inputs(&mut self, config: kms::Config) {
        Kms::configure_inputs(self, config)
    }

    fn inputs(&self) -> Vec<(kms::DeviceKind, String)> {
        Kms::inputs(self)
    }

    fn switch_vt(&mut self, vt: i32) {
        Kms::switch_vt(self, vt)
    }

    fn set_leds(&mut self, leds: Leds) {
        Kms::set_leds(self, leds)
    }
}
