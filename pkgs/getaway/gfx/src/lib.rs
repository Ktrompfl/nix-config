#![deny(unsafe_code)]

mod vulkan;

pub use geom::{Color, Rect};
pub use vulkan::{
    Destination, Dmabuf, Frame, Op, Plane, ReadbackId, Renderer, Stage, TexId, attach_fence, display_rank,
};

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
