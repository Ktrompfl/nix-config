#![deny(unsafe_code)]

mod vulkan;

pub use geom::{Color, Rect};
pub use vulkan::{Destination, Dmabuf, Frame, Op, Plane, Renderer, TexId, attach_fence};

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

pub fn text(text: &str, font: &str, fg: Color, bg: Color, (width, height): (i32, i32), scale: f64) -> Option<Pixels> {
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        source(&cr, bg);
        cr.paint().ok()?;
        let layout = pangocairo::functions::create_layout(&cr);
        let mut description = pango::FontDescription::from_string(font);
        description.set_size((f64::from(description.size()) * scale) as i32);
        layout.set_font_description(Some(&description));
        layout.set_text(text);
        layout.set_ellipsize(pango::EllipsizeMode::End);
        let padding = (4.0 * scale) as i32;
        layout.set_width((width - 2 * padding).max(0) * pango::SCALE);
        let (_, text_height) = layout.pixel_size();
        source(&cr, fg);
        cr.move_to(f64::from(padding), f64::from((height - text_height) / 2));
        pangocairo::functions::show_layout(&cr, &layout);
    }
    surface.flush();
    let stride = surface.stride() as usize;
    let bytes = surface.data().ok()?;
    let rows = bytes.chunks(stride).take(height as usize);
    let data = rows
        .flat_map(|row| row[..width as usize * 4].as_chunks::<4>().0.iter().map(|&p| u32::from_ne_bytes(p)))
        .collect();
    Some(Pixels { data, width, height })
}

fn source(cr: &cairo::Context, color: Color) {
    let channel = |shift: u32| f64::from((color >> shift) & 0xff) / 255.0;
    cr.set_source_rgba(channel(16), channel(8), channel(0), channel(24));
}
