use crate::{
    ClientId, Key, State,
    buffer::{self, Buffer},
    client::Data,
    scene, xdg,
};
use backend::OutputId;
use gfx::{Dmabuf, Plane, Renderer};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use std::{
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, OwnedFd},
    rc::Rc,
};
use wire::*;

#[derive(Default)]
pub struct Params {
    planes: [Option<Plane>; 4],
    modifier: u64,
}

pub struct FormatTable {
    fd: OwnedFd,
    size: u32,
    indices: Vec<u8>,
}

impl FormatTable {
    pub fn new(renderer: &Renderer) -> io::Result<Self> {
        let formats = renderer.formats();
        let fd = memfd_create("getaway-formats", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        let mut file = File::from(fd);
        for &(format, modifier) in formats {
            file.write_all(&format.to_ne_bytes())?;
            file.write_all(&0u32.to_ne_bytes())?;
            file.write_all(&modifier.to_ne_bytes())?;
        }
        let fd = OwnedFd::from(file);
        fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL)?;
        let indices = (0..formats.len() as u16).flat_map(u16::to_ne_bytes).collect();
        Ok(Self { fd, size: formats.len() as u32 * 16, indices })
    }
}

pub fn bound(st: &mut State, c: ClientId, obj: Obj) {
    if obj.version >= 4 {
        return;
    }
    let formats = st.renderer.formats();
    let Some(client) = st.clients.get_mut(&c) else { return };
    for (i, &(format, modifier)) in formats.iter().enumerate() {
        match obj.version {
            3 => zwp_linux_dmabuf_v1::modifier(&mut client.out, obj, format, (modifier >> 32) as u32, modifier as u32),
            _ if formats[..i].iter().all(|f| f.0 != format) => {
                zwp_linux_dmabuf_v1::format(&mut client.out, obj, format)
            }
            _ => {}
        }
    }
}

impl zwp_linux_dmabuf_v1::Handler for State {
    fn create_params(&mut self, cx: Cx, params_id: Obj) {
        self.set((cx.client, params_id.id), Params::default());
    }

    fn get_default_feedback(&mut self, cx: Cx, feedback: Obj) {
        send_feedback(self, cx.client, feedback, None);
    }

    fn get_surface_feedback(&mut self, cx: Cx, feedback: Obj, surface: u32) {
        let scanout = scanout_output(self, (cx.client, surface));
        self.set((cx.client, feedback.id), SurfaceFeedback { surface, scanout });
        send_feedback(self, cx.client, feedback, scanout);
    }
}

pub struct SurfaceFeedback {
    surface: u32,
    scanout: Option<OutputId>,
}

fn scanout_output(st: &State, key: Key) -> Option<OutputId> {
    let window = xdg::window_of(st, scene::root(st, key))?;
    let placed = st.shell.shown.windows.iter().find(|p| p.window == window && p.fullscreen)?;
    let rect = scene::surface_rect(st, key)?;
    let o = st.outputs.iter().find(|o| o.in_layout() && o.rect == placed.rect && o.rect == rect)?;
    Some(o.id)
}

pub fn refresh_feedback(st: &mut State) {
    let mut changed = vec![];
    for (&c, client) in &st.clients {
        for (obj, f) in client.states::<SurfaceFeedback>() {
            let scanout = scanout_output(st, (c, f.surface));
            if scanout != f.scanout {
                changed.push((c, obj, scanout));
            }
        }
    }
    for (c, obj, scanout) in changed {
        if let Some(f) = st.get_mut::<SurfaceFeedback>((c, obj.id)) {
            f.scanout = scanout;
        }
        send_feedback(st, c, obj, scanout);
    }
}

fn scanout_tranche(st: &State, output: OutputId) -> Option<(u64, Vec<u8>)> {
    let (device, plane) = st.backend.scanout_formats(output)?;
    let opaque = |format: u32| format.to_le_bytes()[0] == b'X';
    let formats = st.renderer.formats().iter().enumerate();
    let indices: Vec<u8> =
        formats.filter(|(_, f)| opaque(f.0) && plane.contains(f)).flat_map(|(i, _)| (i as u16).to_ne_bytes()).collect();
    (!indices.is_empty()).then_some((device, indices))
}

fn send_feedback(st: &mut State, c: ClientId, feedback: Obj, scanout: Option<OutputId>) {
    let device = st.renderer.render_node().to_ne_bytes();
    let scanout = scanout.and_then(|o| scanout_tranche(st, o));
    let Some(client) = st.clients.get_mut(&c) else { return };
    let (out, table) = (&mut client.out, &st.format_table);
    zwp_linux_dmabuf_feedback_v1::format_table(out, feedback, table.fd.as_fd(), table.size);
    if feedback.version < 6 {
        zwp_linux_dmabuf_feedback_v1::main_device(out, feedback, &device);
    }
    if let Some((scanout_device, indices)) = scanout {
        use zwp_linux_dmabuf_feedback_v1::tranche_flags::SCANOUT;
        zwp_linux_dmabuf_feedback_v1::tranche_target_device(out, feedback, &scanout_device.to_ne_bytes());
        zwp_linux_dmabuf_feedback_v1::tranche_formats(out, feedback, &indices);
        zwp_linux_dmabuf_feedback_v1::tranche_flags(out, feedback, SCANOUT);
        zwp_linux_dmabuf_feedback_v1::tranche_done(out, feedback);
    }
    zwp_linux_dmabuf_feedback_v1::tranche_target_device(out, feedback, &device);
    zwp_linux_dmabuf_feedback_v1::tranche_formats(out, feedback, &table.indices);
    let sampling = if feedback.version >= 6 { zwp_linux_dmabuf_feedback_v1::tranche_flags::SAMPLING } else { 0 };
    zwp_linux_dmabuf_feedback_v1::tranche_flags(out, feedback, sampling);
    zwp_linux_dmabuf_feedback_v1::tranche_done(out, feedback);
    zwp_linux_dmabuf_feedback_v1::done(out, feedback);
}

impl zwp_linux_buffer_params_v1::Handler for State {
    fn add(&mut self, cx: Cx, fd: OwnedFd, plane_idx: u32, offset: u32, stride: u32, hi: u32, lo: u32) -> Res {
        use zwp_linux_buffer_params_v1::error::*;
        let error = |code, message| Err(cx.error(code, message));
        let Some(params) = self.get_mut::<Params>(cx.key()) else {
            return error(ALREADY_USED, "params already used");
        };
        let Some(plane) = params.planes.get_mut(plane_idx as usize) else {
            return error(PLANE_IDX, "plane index out of bounds");
        };
        if plane.is_some() {
            return error(PLANE_SET, "plane already set");
        }
        let modifier = (u64::from(hi) << 32) | u64::from(lo);
        let first = params.planes.iter().all(Option::is_none);
        if cx.obj.version >= 5 && !first && params.modifier != modifier {
            return error(INVALID_FORMAT, "planes use different modifiers");
        }
        params.planes[plane_idx as usize] = Some(Plane { fd, offset, stride });
        params.modifier = modifier;
        Ok(())
    }

    fn create(&mut self, cx: Cx, width: i32, height: i32, format: u32, flags: u32) -> Res {
        let dmabuf = take(self, cx, (width, height), format)?;
        match import(self, cx.client, dmabuf, None, flags) {
            Ok(id) => self.send(cx.client, |out| zwp_linux_buffer_params_v1::created(out, cx.obj, id)),
            Err(e) => {
                log::warn!("dmabuf import failed: {e}");
                self.send(cx.client, |out| zwp_linux_buffer_params_v1::failed(out, cx.obj));
            }
        }
        Ok(())
    }

    fn create_immed(&mut self, cx: Cx, buffer_id: Obj, width: i32, height: i32, format: u32, flags: u32) -> Res {
        let dmabuf = take(self, cx, (width, height), format)?;
        let invalid = |e| cx.error(zwp_linux_buffer_params_v1::error::INVALID_WL_BUFFER, e);
        import(self, cx.client, dmabuf, Some(buffer_id.id), flags).map(drop).map_err(invalid)
    }

    fn set_sampling_device(&mut self, cx: Cx, device: Vec<u8>) -> Res {
        if device.len() != size_of::<libc::dev_t>() {
            return Err(cx.error(zwp_linux_buffer_params_v1::error::INVALID_DEV_T_SIZE, "device is not a dev_t"));
        }
        Ok(())
    }
}

fn take(st: &mut State, cx: Cx, size: (i32, i32), format: u32) -> Result<Dmabuf, Error> {
    use zwp_linux_buffer_params_v1::error::*;
    let obj = cx.obj;
    let Some(params) = st.take::<Params>(cx.key()) else {
        return Err(Error::new(obj.id, ALREADY_USED, "params already used"));
    };
    let error = |code, message: String| Err(Error::new(obj.id, code, message));
    let [Some(plane), None, None, None] = params.planes else { return error(INCOMPLETE, "expected one plane".into()) };
    let modifier = params.modifier;
    if !st.renderer.formats().iter().any(|&(f, m)| f == format && (obj.version < 4 || m == modifier)) {
        return error(INVALID_FORMAT, format!("format {format:#x} modifier {modifier:#x} is not supported"));
    }
    if size.0 < 1 || size.1 < 1 {
        return error(INVALID_DIMENSIONS, format!("invalid size {}x{}", size.0, size.1));
    }
    let end = u64::from(plane.offset) + u64::from(plane.stride) * size.1 as u64;
    if rustix::fs::seek(&plane.fd, rustix::fs::SeekFrom::End(0)).is_ok_and(|len| end > len) {
        return error(OUT_OF_BOUNDS, format!("plane ends at {end}, beyond the dmabuf"));
    }
    let planes = vec![plane];
    Ok(Dmabuf { size, format, modifier, planes })
}

fn import(st: &mut State, c: ClientId, dmabuf: Dmabuf, id: Option<u32>, flags: u32) -> Result<u32, String> {
    if flags & !zwp_linux_buffer_params_v1::flags::Y_INVERT != 0 {
        return Err(format!("unsupported buffer flags {flags:#x}"));
    }
    let texture = st.renderer.import(&dmabuf, false).map_err(|e| e.to_string())?;
    let id = id.unwrap_or_else(|| st.client(c).add_server(Interface::WlBuffer, 1, Data::None).id);
    let mut buffer = Buffer::new(id, buffer::Data::Dmabuf(dmabuf), Some(texture), st.garbage.clone());
    buffer.y_invert = flags != 0;
    st.set((c, id), Rc::new(buffer));
    Ok(id)
}
