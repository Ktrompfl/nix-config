use rustix::io::{Errno, pread, pwrite};
use std::{cell::Cell, os::fd::OwnedFd, rc::Rc};
use wire::{DISPLAY, Error, wl_display, wl_shm};

const MAX_CLIENT_POOLS: usize = 256;

pub fn read(file: &OwnedFd, mut out: &mut [u8], mut at: usize) -> bool {
    while !out.is_empty() {
        match pread(file, &mut *out, at as u64) {
            Ok(n) if n > 0 => (out, at) = (&mut out[n..], at + n),
            Err(Errno::INTR) => {}
            _ => {
                out.fill(0);
                return false;
            }
        }
    }
    true
}

fn write(file: &OwnedFd, mut pixels: &[u8], mut at: usize) -> bool {
    while !pixels.is_empty() {
        match pwrite(file, pixels, at as u64) {
            Ok(n) if n > 0 => (pixels, at) = (&pixels[n..], at + n),
            Err(Errno::INTR) => {}
            _ => return false,
        }
    }
    true
}

pub struct Pool {
    fd: OwnedFd,
    len: Cell<i32>,
    truncated: Cell<bool>,
    _count: Rc<()>,
}

impl Pool {
    pub fn new(shm: u32, fd: OwnedFd, size: i32, count: Rc<()>) -> Result<Self, Error> {
        if size <= 0 {
            return Err(Error::new(shm, wl_shm::error::INVALID_STRIDE, format!("invalid pool size {size}")));
        }
        if Rc::strong_count(&count) > MAX_CLIENT_POOLS + 1 {
            return Err(Error::new(DISPLAY.id, wl_display::error::NO_MEMORY, "too many shm pools for this client"));
        }
        pread(&fd, &mut [0u8; 1], 0).map_err(|e| Error::new(shm, wl_shm::error::INVALID_FD, e.to_string()))?;
        Ok(Self { fd, len: Cell::new(size), truncated: Cell::new(false), _count: count })
    }

    pub fn resize(&self, size: i32) -> Result<(), String> {
        if size < self.len.get() {
            return Err(format!("pools cannot shrink to {size}"));
        }
        self.len.set(size);
        Ok(())
    }
}

pub struct ShmBuffer {
    pool: Rc<Pool>,
    offset: usize,
    size: (i32, i32),
    stride: usize,
    pub opaque: bool,
}

impl ShmBuffer {
    pub fn new(pool: Rc<Pool>, offset: i32, size: (i32, i32), stride: i32, format: u32) -> Result<Self, (u32, String)> {
        let opaque = match format {
            wl_shm::format::ARGB8888 => false,
            wl_shm::format::XRGB8888 => true,
            _ => return Err((wl_shm::error::INVALID_FORMAT, format!("unsupported format {format}"))),
        };
        let (w, h) = size;
        let fits = w > 0 && h > 0 && offset >= 0 && i64::from(stride) >= i64::from(w) * 4;
        let end = i64::from(offset) + i64::from(stride) * i64::from(h - 1) + i64::from(w) * 4;
        if !fits || end > i64::from(pool.len.get()) {
            let message = format!("buffer {w}x{h} stride {stride} offset {offset} exceeds pool");
            return Err((wl_shm::error::INVALID_STRIDE, message));
        }
        Ok(Self { pool, offset: offset as usize, size, stride: stride as usize, opaque })
    }

    pub fn faulted(&self) -> bool {
        self.pool.truncated.get()
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    pub fn file(&self) -> std::io::Result<(OwnedFd, usize)> {
        Ok((self.pool.fd.try_clone()?, self.offset))
    }

    pub fn write_from(&self, pixels: &[u32], pixels_width: usize, x: usize, y: usize) -> bool {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let fits = x + w <= pixels_width && (y + h) * pixels_width <= pixels.len();
        let row = |row: usize| gfx::bytes(&pixels[(y + row) * pixels_width + x..][..w]);
        fits && (0..h).all(|y| write(&self.pool.fd, row(y), self.offset + y * self.stride))
    }
}

impl gfx::Source for ShmBuffer {
    fn size(&self) -> (i32, i32) {
        self.size
    }

    fn opaque(&self) -> bool {
        self.opaque
    }

    fn read_row(&self, x: i32, y: i32, out: &mut [u32]) {
        let inside = x >= 0 && (0..self.size.1).contains(&y) && x as usize + out.len() <= self.size.0 as usize;
        if !inside {
            return out.fill(0);
        }
        let at = self.offset + y as usize * self.stride + x as usize * 4;
        if !read(&self.pool.fd, gfx::bytes_mut(out), at) {
            self.pool.truncated.set(true);
        }
    }
}
