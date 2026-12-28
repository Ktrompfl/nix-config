use crate::{
    Key, State,
    scene::Item,
    surface::{self, Role},
};
use gfx::{Pixels, Renderer, TexId};
use std::{cell::Cell, collections::HashMap, env, fs, rc::Rc};
use wire::*;
use wm::Rect;

const SHAPES: &str = "default context-menu help pointer progress wait cell crosshair text vertical-text alias copy \
    move no-drop not-allowed grab grabbing e-resize n-resize ne-resize nw-resize s-resize se-resize sw-resize w-resize \
    ew-resize ns-resize nesw-resize nwse-resize col-resize row-resize all-scroll zoom-in zoom-out dnd-ask all-resize";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cursor {
    Hidden,
    Surface { key: Key, hotspot: (i32, i32) },
    Named(&'static str),
}

pub struct CursorImage {
    pub pixels: Rc<Pixels>,
    pub hotspot: (i32, i32),
    pub id: u64,
    texture: Cell<Option<TexId>>,
}

impl CursorImage {
    pub fn texture(&self, renderer: &mut Renderer) -> Option<TexId> {
        if let Some(texture) = self.texture.get().filter(|&t| renderer.has(t)) {
            return Some(texture);
        }
        let texture =
            renderer.upload(None, &*self.pixels).inspect_err(|e| log::warn!("cannot upload cursor: {e}")).ok();
        self.texture.set(texture);
        texture
    }
}

kms::settings! {
    pub struct CursorConfig {
        pub theme: String,
        pub size: u32,
    }
}

pub struct Theme {
    name: String,
    size: u32,
    cache: HashMap<(&'static str, u32), Option<Rc<CursorImage>>>,
}

impl Theme {
    pub fn new(config: CursorConfig) -> Self {
        let name = config.theme.or_else(|| env::var("XCURSOR_THEME").ok()).unwrap_or_else(|| "default".into());
        let size = config.size.or_else(|| env::var("XCURSOR_SIZE").ok()?.parse().ok()).unwrap_or(24);
        Self { name, size, cache: HashMap::new() }
    }

    pub fn free(&mut self, renderer: &mut Renderer) {
        let images = self.cache.drain().filter_map(|(_, image)| image?.texture.take());
        images.for_each(|texture| renderer.free(texture));
    }

    pub fn image(&mut self, name: &'static str, scale: f64) -> Option<Rc<CursorImage>> {
        let size = (f64::from(self.size) * scale).round() as u32;
        let theme = &self.name;
        self.cache
            .entry((name, size))
            .or_insert_with(|| load(theme, name, size).or_else(|| load(theme, "default", size)))
            .clone()
    }
}

fn load(theme: &str, name: &str, size: u32) -> Option<Rc<CursorImage>> {
    let bytes = fs::read(xcursor::CursorTheme::load(theme).load_icon(name)?).ok()?;
    let images = xcursor::parser::parse_xcursor(&bytes)?;
    let best = images.iter().min_by_key(|i| i.size.abs_diff(size))?;
    let data = best.pixels_rgba.as_chunks::<4>().0.iter().map(|&p| u32::from_le_bytes(p)).collect();
    let pixels = Rc::new(Pixels { data, width: best.width as i32, height: best.height as i32 });
    let (hotspot, id, texture) = ((best.xhot as i32, best.yhot as i32), crate::render::content_id(), Cell::new(None));
    Some(Rc::new(CursorImage { pixels, hotspot, id, texture }))
}

impl wl_pointer::Handler for State {
    fn set_cursor(&mut self, cx: Cx, serial: u32, surface: Option<u32>, hotspot_x: i32, hotspot_y: i32) -> Res {
        let c = cx.client;
        if self.seat.pointer.client() != Some(c) || serial != self.seat.pointer.enter_serial {
            return Ok(());
        }
        self.seat.cursor = match surface {
            None => Cursor::Hidden,
            Some(s) => {
                let key = (c, s);
                surface::assign_role(self, key, Role::Cursor).map_err(|m| cx.error(0, m))?;
                Cursor::Surface { key, hotspot: (hotspot_x, hotspot_y) }
            }
        };
        self.changed.scene = true;
        Ok(())
    }
}

pub fn offset(st: &mut State, key: Key, (dx, dy): (i32, i32)) {
    if let Cursor::Surface { key: k, hotspot } = &mut st.seat.cursor
        && *k == key
    {
        *hotspot = (hotspot.0 - dx, hotspot.1 - dy);
    }
}

impl wp_cursor_shape_device_v1::Handler for State {
    fn set_shape(&mut self, cx: Cx, serial: u32, shape: u32) -> Res {
        let index = shape.wrapping_sub(1) as usize;
        let Some(name) = SHAPES.split_whitespace().nth(index).filter(|_| cx.obj.version >= 2 || index < 34) else {
            return Err(cx.error(wp_cursor_shape_device_v1::error::INVALID_SHAPE, "invalid shape"));
        };
        if self.seat.pointer.client() == Some(cx.client) && serial == self.seat.pointer.enter_serial {
            self.seat.cursor = Cursor::Named(name);
            self.changed.scene = true;
        }
        Ok(())
    }
}

pub fn item(st: &mut State, output: kms::OutputId) -> Option<Item> {
    let (x, y) = st.seat.pointer.position?;
    let o = crate::output::find(st, output)?;
    let (rect, scale, size) = (o.rect, o.scale, o.frame().logical_size());
    match st.seat.cursor {
        Cursor::Hidden => None,
        Cursor::Surface { key, hotspot } => {
            let origin = (x.round() as i32 - hotspot.0, y.round() as i32 - hotspot.1);
            let s = st.surfaces.get(&key).filter(|s| s.buffer.is_some())?;
            let image = Rect::new(origin.0, origin.1, s.size().0, s.size().1);
            (!image.intersect(rect).is_empty()).then_some(Item::Surface { key, origin, clip: rect })
        }
        Cursor::Named(name) => {
            let image = st.seat.theme.image(name, scale)?;
            let local = |v: f64, origin: i32| ((v - f64::from(origin)) * scale).round() as i32;
            let at = (local(x, rect.x) - image.hotspot.0, local(y, rect.y) - image.hotspot.1);
            let dst = Rect::new(at.0, at.1, image.pixels.width, image.pixels.height);
            (!dst.intersect(Rect::new(0, 0, size.0, size.1)).is_empty()).then_some(Item::Image { image, dst })
        }
    }
}
