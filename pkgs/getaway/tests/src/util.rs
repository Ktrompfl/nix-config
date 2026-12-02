use crate::{
    args,
    client::{Client, Id},
};
use backend::InputEvent;
use rustix::{
    fs::{MemfdFlags, ftruncate, memfd_create},
    mm::{MapFlags, ProtFlags, mmap, munmap},
};
use std::os::fd::OwnedFd;

pub const ARGB8888: u32 = 0;
pub const XRGB8888: u32 = 1;
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const KEY_A: u32 = 30;
pub const KEY_CAPSLOCK: u32 = 58;
pub const KEY_NUMLOCK: u32 = 69;
pub const KEY_LEFTSHIFT: u32 = 42;

pub fn memfd(len: usize, fill: impl Fn(usize) -> u32) -> OwnedFd {
    let fd = memfd_create("getaway-test", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).unwrap();
    ftruncate(&fd, len as u64).unwrap();
    if len > 0 {
        unsafe {
            let ptr =
                mmap(std::ptr::null_mut(), len, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, &fd, 0).unwrap();
            let words = std::slice::from_raw_parts_mut(ptr.cast::<u32>(), len / 4);
            words.iter_mut().enumerate().for_each(|(i, w)| *w = fill(i));
            munmap(ptr, len).unwrap();
        }
    }
    fd
}

pub struct Shm {
    pub shm: Id,
}

impl Shm {
    pub fn new(c: &mut Client) -> Self {
        Shm { shm: c.bind("wl_shm", 1) }
    }

    pub fn pool(&self, c: &mut Client, size: usize) -> Id {
        c.send(self.shm, "create_pool", args![memfd(size, |_| 0), size as i32])
    }

    pub fn buffer(&self, c: &mut Client, (w, h): (i32, i32), color: u32) -> Id {
        let size = (w.max(1) * h.max(1) * 4) as usize;
        let pool = c.send(self.shm, "create_pool", args![memfd(size, |_| color), size as i32]);
        let buffer = c.send(pool, "create_buffer", args![0, w, h, w * 4, XRGB8888]);
        c.send(pool, "destroy", args![]);
        buffer
    }
}

pub struct Globals {
    pub compositor: Id,
    pub subcompositor: Id,
    pub wm_base: Id,
    pub shm: Shm,
}

impl Globals {
    pub fn new(c: &mut Client) -> Self {
        Globals {
            compositor: c.bind_latest("wl_compositor"),
            subcompositor: c.bind_latest("wl_subcompositor"),
            wm_base: c.bind_latest("xdg_wm_base"),
            shm: Shm::new(c),
        }
    }

    pub fn surface(&self, c: &mut Client) -> Id {
        c.send(self.compositor, "create_surface", args![])
    }
}

pub struct Window {
    pub surface: Id,
    pub xdg_surface: Id,
    pub toplevel: Id,
    pub size: (i32, i32),
}

impl Window {
    pub fn new(c: &mut Client, g: &Globals, color: u32) -> Window {
        let w = Self::unmapped(c, g);
        w.map(c, g, color)
    }

    pub fn unmapped(c: &mut Client, g: &Globals) -> Window {
        let surface = g.surface(c);
        let xdg_surface = c.send(g.wm_base, "get_xdg_surface", args![surface]);
        let toplevel = c.send(xdg_surface, "get_toplevel", args![]);
        c.send(surface, "commit", args![]);
        Window { surface, xdg_surface, toplevel, size: (0, 0) }
    }

    pub fn configure(&self, c: &mut Client) -> (u32, (i32, i32), Vec<u32>) {
        let toplevel = self.toplevel;
        let xdg_surface = self.xdg_surface;
        let i = c.try_wait(|e| e.is(xdg_surface, "configure")).unwrap_or_else(|| panic!("no configure: {:?}", c.error));
        let serial = c.events[i].uint(0);
        let previous = c.events[..i].iter().rev().take_while(|e| !e.is(xdg_surface, "configure"));
        let configure = previous.into_iter().find(|e| e.is(toplevel, "configure"));
        let (size, states) = configure.map_or(((0, 0), vec![]), |e| ((e.int(0), e.int(1)), e.words(2)));
        (serial, size, states)
    }

    pub fn map_nowait(mut self, c: &mut Client, g: &Globals, color: u32) -> Window {
        let (serial, size, _) = self.configure(c);
        let size = if size.0 == 0 || size.1 == 0 { (100, 100) } else { size };
        c.send(self.xdg_surface, "ack_configure", args![serial]);
        let buffer = g.shm.buffer(c, size, color);
        c.send(self.surface, "attach", args![buffer, 0, 0]);
        c.send(self.surface, "damage_buffer", args![0, 0, size.0, size.1]);
        c.send(self.surface, "commit", args![]);
        c.ok();
        self.size = size;
        self
    }

    pub fn map(mut self, c: &mut Client, g: &Globals, color: u32) -> Window {
        let (serial, size, _) = self.configure(c);
        let size = if size.0 == 0 || size.1 == 0 { (100, 100) } else { size };
        c.send(self.xdg_surface, "ack_configure", args![serial]);
        let buffer = g.shm.buffer(c, size, color);
        c.send(self.surface, "attach", args![buffer, 0, 0]);
        c.send(self.surface, "damage_buffer", args![0, 0, size.0, size.1]);
        let frame = c.send(self.surface, "frame", args![]);
        c.send(self.surface, "commit", args![]);
        c.wait(|e| e.is(frame, "done"));
        self.size = size;
        self
    }
}

pub fn motion(output: u32, x: f64, y: f64) -> InputEvent {
    InputEvent::Motion { output, x, y }
}

pub fn button(button: u32, pressed: bool) -> InputEvent {
    InputEvent::Button { button, pressed }
}

pub fn key(key: u32, pressed: bool) -> InputEvent {
    InputEvent::Key { key, pressed }
}

pub struct Seat {
    pub seat: Id,
    pub pointer: Id,
    pub keyboard: Id,
}

impl Seat {
    pub fn new(c: &mut Client) -> Self {
        let seat = c.bind_latest("wl_seat");
        let pointer = c.send(seat, "get_pointer", args![]);
        let keyboard = c.send(seat, "get_keyboard", args![]);
        c.ok();
        Seat { seat, pointer, keyboard }
    }

    pub fn enter_serial(&self, c: &Client) -> Option<u32> {
        c.last(self.pointer, "enter").map(|e| e.uint(0))
    }

    pub fn keyboard_focus(&self, c: &Client) -> Option<Id> {
        let entered = c.events.iter().rev().find(|e| e.is(self.keyboard, "enter") || e.is(self.keyboard, "leave"))?;
        (entered.name == "enter").then(|| entered.obj(1)).flatten()
    }

    pub fn pointer_focus(&self, c: &Client) -> Option<Id> {
        let entered = c.events.iter().rev().find(|e| e.is(self.pointer, "enter") || e.is(self.pointer, "leave"))?;
        (entered.name == "enter").then(|| entered.obj(1)).flatten()
    }
}

impl crate::Compositor {
    pub fn click(&self, output: u32, (x, y): (f64, f64)) {
        self.inputs(vec![motion(output, x, y), button(BTN_LEFT, true), button(BTN_LEFT, false)]);
    }

    pub fn tap_key(&self, code: u32) {
        self.inputs(vec![key(code, true), key(code, false)]);
    }

    pub fn alive_and_serving(&self) {
        self.assert_running();
        let mut c = self.connect();
        c.ok();
    }
}
