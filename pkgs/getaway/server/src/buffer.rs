use crate::{Key, shm::ShmBuffer};
use gfx::{Dmabuf, Pixels, Renderer, Source, TexId};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Acquire, Relaxed},
        },
    },
};
use wm::Rect;

#[derive(Default)]
pub struct Bin {
    pub buffers: Vec<(u64, Option<TexId>)>,
    pub stages: Vec<Staged>,
}

pub type Garbage = Rc<RefCell<Bin>>;

pub struct Staged {
    pub stage: u64,
    pub rect: Rect,
    pub done: Arc<AtomicBool>,
}

pub enum Data {
    Shm(ShmBuffer),
    Dmabuf(Dmabuf),
    Pixel(Pixels),
}

static SERIALS: AtomicU64 = AtomicU64::new(0);

pub struct Buffer {
    pub id: u32,
    pub serial: u64,
    pub y_invert: bool,
    data: Data,
    texture: Cell<Option<TexId>>,
    damage: Cell<Rect>,
    last: Cell<Option<(Key, u64)>>,
    sampled: Cell<u64>,
    staged: RefCell<Vec<Staged>>,
    garbage: Garbage,
}

impl Buffer {
    pub fn new(id: u32, data: Data, texture: Option<TexId>, garbage: Garbage) -> Self {
        let serial = SERIALS.fetch_add(1, Relaxed) + 1;
        let damage = Cell::new(Rect::default());
        let (texture, last, sampled) = (Cell::new(texture), Cell::new(None), Cell::new(0));
        let staged = RefCell::default();
        Self { id, serial, y_invert: false, data, texture, damage, last, sampled, staged, garbage }
    }

    pub fn size(&self) -> (i32, i32) {
        match &self.data {
            Data::Shm(shm) => shm.size(),
            Data::Dmabuf(dmabuf) => dmabuf.size,
            Data::Pixel(_) => (1, 1),
        }
    }

    pub fn opaque(&self) -> bool {
        match &self.data {
            Data::Shm(shm) => shm.opaque,
            Data::Dmabuf(dmabuf) => dmabuf.format as u8 == b'X',
            Data::Pixel(p) => p.data[0] >> 24 == 0xff,
        }
    }

    pub fn shm(&self) -> Option<&ShmBuffer> {
        match &self.data {
            Data::Shm(shm) => Some(shm),
            Data::Dmabuf(_) | Data::Pixel(_) => None,
        }
    }

    pub fn dmabuf(&self) -> Option<&Dmabuf> {
        match &self.data {
            Data::Dmabuf(dmabuf) => Some(dmabuf),
            _ => None,
        }
    }

    pub fn faulted(&self) -> bool {
        self.shm().is_some_and(|shm| shm.faulted())
    }

    pub fn has_texture(&self, renderer: &Renderer) -> bool {
        self.texture.get().is_some_and(|t| renderer.has(t))
    }

    pub fn pending_damage(&self) -> Rect {
        self.damage.get()
    }

    pub fn stage(&self, staged: Staged) {
        self.staged.borrow_mut().push(staged);
    }

    fn shm_texture(
        &self,
        renderer: &mut Renderer,
        shm: &ShmBuffer,
        existing: Option<TexId>,
        damage: Rect,
    ) -> crate::backend::Result<TexId> {
        let staged = self.staged.take();
        let (done, copying): (Vec<Staged>, Vec<Staged>) = staged.into_iter().partition(|s| s.done.load(Acquire));
        self.garbage.borrow_mut().stages.extend(copying);
        let (w, h) = self.size();
        let needed = if existing.is_some() { damage } else { Rect::new(0, 0, w, h) };
        let mut texture = existing;
        let mut staged = done.last().is_some_and(|s| s.rect.intersect(needed) == needed);
        for s in &done {
            if !staged {
                break;
            }
            match renderer.upload_staged(texture, (w, h), self.opaque(), s.stage, s.rect) {
                Ok(t) => texture = Some(t),
                Err(e) => {
                    log::warn!("cannot upload a copied shm buffer, uploading it again: {e}");
                    staged = false;
                }
            }
        }
        done.iter().for_each(|s| renderer.unstage(s.stage));
        match texture {
            Some(texture) if staged || needed.is_empty() => Ok(texture),
            Some(texture) => renderer.upload_region(texture, shm, needed),
            None => renderer.upload(None, shm),
        }
    }

    pub fn damage(&self, region: Rect) {
        self.damage.set(self.damage.get().union(region));
    }

    pub fn last(&self) -> Option<(Key, u64)> {
        self.last.get()
    }

    pub fn set_last(&self, key: Key, commit: u64) {
        self.last.set(Some((key, commit)));
    }

    pub fn busy(&self, renderer: &Renderer) -> bool {
        self.sampled.get() > renderer.completed()
    }

    pub fn texture(&self, renderer: &mut Renderer) -> Option<TexId> {
        self.sampled.set(renderer.submitted() + 1);
        let damage = self.damage.take();
        let texture = match (&self.data, self.texture.get().filter(|&t| renderer.has(t))) {
            (Data::Dmabuf(_) | Data::Pixel(_), Some(texture)) => return Some(texture),
            (Data::Pixel(pixel), None) => renderer.upload(None, pixel),
            (Data::Dmabuf(dmabuf), None) => renderer.import(dmabuf, false),
            (Data::Shm(_), Some(texture)) if damage.is_empty() && self.staged.borrow().is_empty() => {
                return Some(texture);
            }
            (Data::Shm(shm), existing) => self.shm_texture(renderer, shm, existing, damage),
        };
        let texture = texture
            .inspect_err(|e| {
                log::warn!("cannot create texture: {e}");
                self.damage(damage);
            })
            .ok()?;
        self.texture.set(Some(texture));
        Some(texture)
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        let mut bin = self.garbage.borrow_mut();
        bin.buffers.push((self.serial, self.texture.get()));
        bin.stages.extend(self.staged.take());
    }
}
