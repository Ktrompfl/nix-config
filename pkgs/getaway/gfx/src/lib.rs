#![deny(unsafe_code)]

mod sync;
mod vulkan;

pub use sync::{Drm, Timeline, attach_fence, pending_writes, signaled};
pub use vulkan::{
    Destination, Dmabuf, Frame, Op, Paint, Plane, ReadbackId, Renderer, Stage, TexId, bytes, bytes_mut, display_rank,
};
pub use wm::{Color, Rect};

pub trait Source {
    fn size(&self) -> (i32, i32);
    fn opaque(&self) -> bool;
    fn read_row(&self, x: i32, y: i32, out: &mut [u32]);
}

pub struct Pixels {
    pub data: Vec<u32>,
    pub width: i32,
    pub height: i32,
}

impl Source for Pixels {
    fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    fn opaque(&self) -> bool {
        false
    }

    fn read_row(&self, x: i32, y: i32, out: &mut [u32]) {
        let start = (y * self.width + x) as usize;
        match self.data.get(start..start + out.len()) {
            Some(row) if x >= 0 && y >= 0 => out.copy_from_slice(row),
            _ => out.fill(0),
        }
    }
}
