use crate::{Front, Mode, OutputId, OutputInfo, Result, planes};
use drm::control::{
    AtomicCommitFlags, Device as _, FbCmd2Flags, Mode as DrmMode, ModeTypeFlags, ResourceHandle, ResourceHandles,
    atomic::AtomicModeReq, connector, crtc, framebuffer, plane, property,
};
use gbm::{BufferObject, BufferObjectFlags, Modifier};
use std::{
    collections::HashMap,
    fs,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::{Path, PathBuf},
    time::Duration,
};

const XRGB8888: u32 = 0x3432_5258;
const BUFFERS: usize = 2;

pub struct Card(pub OwnedFd);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl drm::control::Device for Card {}

pub struct Scanout {
    pub dmabuf: gfx::Dmabuf,
    pub serial: u64,
    pub framebuffer: framebuffer::Handle,
    _bo: BufferObject<()>,
}

pub(crate) struct Output {
    pub id: OutputId,
    pub name: String,
    pub connector: connector::Handle,
    pub crtc: crtc::Handle,
    pub plane: plane::Handle,
    pub modes: Vec<DrmMode>,
    pub mode: DrmMode,
    pub mode_blob: u64,
    pub edid: Vec<u8>,
    pub properties: HashMap<(u32, &'static str), property::Handle>,
    pub buffers: Vec<Scanout>,
    pub front: Option<Front>,
    pub pending: Option<Front>,
    pub formats: Vec<(u32, u64)>,
    pub cursor_plane: Option<plane::Handle>,
    pub cursor: Option<planes::CursorPlane>,
    pub committed_cursor: Option<(framebuffer::Handle, (i32, i32))>,
    pub legacy_cursor: LegacyCursor,
    pub pipe: u32,
    pub vblank_requested: bool,
    pub vblanks_broken: bool,
    pub primary_rect: Rect,
    pub overlay: Option<OverlayPlane>,
    pub overlay_shown: Option<(u64, (i32, i32))>,
    pub overlay_front: Option<u64>,
    pub overlay_pending: Option<Option<u64>>,
    pub reconfiguring: bool,
    pub gamma_size: Option<u32>,
    pub pending_gamma: Option<Option<Vec<u16>>>,
    pub gamma_blob: u32,
    pub modeset: bool,
    pub enabled: bool,
    pub vrr: bool,
}

impl Output {
    pub fn forget_planes(&mut self) {
        (self.front, self.pending, self.vblank_requested, self.primary_rect) = (None, None, false, ((0, 0), (0, 0)));
        (self.overlay_shown, self.overlay_front, self.overlay_pending) = (None, None, None);
    }

    pub fn info(&self) -> OutputInfo {
        let modes = self.modes.iter().map(mode).collect();
        let preferred = self.modes.iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED)).map(mode);
        let [make, model, serial] = edid_identity(&self.edid);
        OutputInfo {
            id: self.id,
            name: self.name.clone(),
            make,
            model,
            serial,
            modes,
            preferred,
            mode: mode(&self.mode),
            scale: 1.0,
            physical: self.edid.get(21..23).map_or((0, 0), |s| (i32::from(s[0]) * 10, i32::from(s[1]) * 10)),
        }
    }
}

pub(crate) type Rect = ((i32, i32), (u32, u32));

#[derive(Clone, Copy, Default)]
pub(crate) struct LegacyCursor {
    pub usable: bool,
    pub unknown: bool,
    pub image: Option<u64>,
    pub position: Option<(i32, i32)>,
    pub slow: u32,
}

pub(crate) const PLANE_PROPERTIES: [&str; 10] =
    ["FB_ID", "CRTC_ID", "SRC_X", "SRC_Y", "SRC_W", "SRC_H", "CRTC_X", "CRTC_Y", "CRTC_W", "CRTC_H"];
pub(crate) const SLOW_CURSOR: Duration = Duration::from_millis(2);
pub(crate) const SLOW_CURSOR_LIMIT: u32 = 8;

pub(crate) struct OverlayPlane {
    pub plane: plane::Handle,
    pub formats: Vec<(u32, u64)>,
    pub blend_none: Option<u64>,
}

pub(crate) fn mode(m: &DrmMode) -> Mode {
    let (_, _, htotal) = m.hsync();
    let (_, _, vtotal) = m.vsync();
    let refresh = u64::from(m.clock()) * 1_000_000 / (u64::from(htotal) * u64::from(vtotal)).max(1);
    Mode { width: m.size().0.into(), height: m.size().1.into(), refresh: refresh as u32 }
}

pub(crate) fn choose(o: &Output, wanted: Option<Mode>) -> DrmMode {
    wanted.and_then(|w| o.modes.iter().copied().find(|m| mode(m).satisfies(&w))).unwrap_or(o.mode)
}

pub(crate) fn card_path(render_node: u64) -> Result<PathBuf> {
    let (major, minor) = (rustix::fs::major(render_node), rustix::fs::minor(render_node));
    let entries = fs::read_dir(format!("/sys/dev/char/{major}:{minor}/device/drm"))?;
    let card = entries.flatten().map(|e| e.file_name()).find(|n| n.to_string_lossy().starts_with("card"));
    Ok(Path::new("/dev/dri").join(card.ok_or("no card node for the render device")?))
}

pub(crate) fn size(dmabuf: &gfx::Dmabuf) -> (u32, u32) {
    (dmabuf.size.0.max(0) as u32, dmabuf.size.1.max(0) as u32)
}

pub(crate) fn fits(o: &Output, dmabuf: &gfx::Dmabuf, (x, y): (i32, i32)) -> bool {
    let (w, h) = o.mode.size();
    x >= 0 && y >= 0 && x + dmabuf.size.0 <= w.into() && y + dmabuf.size.1 <= h.into()
}

pub(crate) fn find_overlay(card: &Card, crtc: crtc::Handle, claimed: &[plane::Handle]) -> Option<plane::Handle> {
    let resources = card.resource_handles().ok()?;
    card.plane_handles().ok()?.into_iter().find(|&p| {
        !claimed.contains(&p)
            && property_value(card, p, "type") == Some(0)
            && card.get_plane(p).is_ok_and(|i| resources.filter_crtcs(i.possible_crtcs()).contains(&crtc))
    })
}

pub(crate) fn new_output(
    card: &Card,
    resources: &ResourceHandles,
    info: &connector::Info,
    used: &[crtc::Handle],
) -> Result<Output> {
    let preferred = info.modes().iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED));
    let mode = *preferred.unwrap_or(&info.modes()[0]);
    let current = info.current_encoder().and_then(|e| card.get_encoder(e).ok()?.crtc());
    let crtc = current
        .into_iter()
        .chain(
            info.encoders()
                .iter()
                .filter_map(|&e| card.get_encoder(e).ok())
                .flat_map(|e| resources.filter_crtcs(e.possible_crtcs())),
        )
        .find(|c| !used.contains(c))
        .ok_or("no free crtc")?;
    let planes = card.plane_handles()?;
    let find_plane = |kind| {
        planes.iter().copied().find(|&p| {
            card.get_plane(p).is_ok_and(|i| resources.filter_crtcs(i.possible_crtcs()).contains(&crtc))
                && property_value(card, p, "type") == Some(kind)
        })
    };
    let (plane, cursor_plane) = (find_plane(1).ok_or("no primary plane")?, find_plane(2));
    let mut properties = HashMap::new();
    collect_properties(card, info.handle(), &["CRTC_ID"], &mut properties);
    collect_properties(
        card,
        crtc,
        &["MODE_ID", "ACTIVE", "VRR_ENABLED", "GAMMA_LUT", "DEGAMMA_LUT", "CTM"],
        &mut properties,
    );
    collect_properties(card, plane, &PLANE_PROPERTIES, &mut properties);
    collect_properties(card, plane, &["IN_FENCE_FD"], &mut properties);
    if let Some(cursor) = cursor_plane {
        collect_properties(card, cursor, &PLANE_PROPERTIES, &mut properties);
    }
    let name = format!("{}-{}", info.interface().as_str(), info.interface_id());
    Ok(Output {
        id: 0,
        name,
        connector: info.handle(),
        crtc,
        plane,
        modes: info.modes().to_vec(),
        mode,
        mode_blob: 0,
        edid: edid(card, info.handle()),
        properties,
        buffers: vec![],
        front: None,
        pending: None,
        formats: planes::formats(card, plane),
        cursor_plane,
        cursor: None,
        committed_cursor: None,
        legacy_cursor: LegacyCursor { usable: true, ..Default::default() },
        pipe: resources.crtcs().iter().position(|&c| c == crtc).unwrap_or(0) as u32,
        vblank_requested: false,
        vblanks_broken: false,
        primary_rect: ((0, 0), (0, 0)),
        overlay: None,
        overlay_shown: None,
        overlay_front: None,
        overlay_pending: None,
        reconfiguring: false,
        gamma_size: property_value(card, crtc, "GAMMA_LUT_SIZE").map(|s| s as u32).filter(|&s| s > 0),
        pending_gamma: None,
        gamma_blob: 0,
        modeset: true,
        enabled: false,
        vrr: false,
    })
}

pub(crate) fn edid(card: &Card, connector: connector::Handle) -> Vec<u8> {
    let blob = property_value(card, connector, "EDID").filter(|&b| b != 0);
    blob.and_then(|b| card.get_property_blob(b).ok()).unwrap_or_default()
}

pub fn edid_identity(edid: &[u8]) -> [String; 3] {
    let text = |tag| {
        [54, 72, 90, 108].into_iter().find_map(|at| {
            let descriptor = edid.get(at..at + 18)?;
            (descriptor[..3] == [0, 0, 0] && descriptor[3] == tag).then(|| {
                let text = &descriptor[5..];
                let end = text.iter().position(|&b| b == b'\n').unwrap_or(text.len());
                String::from_utf8_lossy(&text[..end]).trim().to_string()
            })
        })
    };
    let make = edid
        .get(8..10)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .filter(|&id| id != 0)
        .map(|id| [10, 5, 0].into_iter().map(|shift| char::from(b'@' + ((id >> shift) & 0x1f) as u8)).collect());
    let number = edid.get(12..16).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).filter(|&n| n != 0);
    let serial = text(0xff).or_else(|| number.map(|n| format!("0x{n:08X}")));
    [make.unwrap_or_default(), text(0xfc).unwrap_or_default(), serial.unwrap_or_default()]
}

pub(crate) fn collect_properties(
    card: &Card,
    object: impl ResourceHandle,
    names: &[&'static str],
    properties: &mut HashMap<(u32, &'static str), property::Handle>,
) {
    for &name in names {
        if let Some((handle, _)) = property(card, object, name) {
            properties.insert((object.into(), name), handle);
        }
    }
}

pub(crate) fn property(card: &Card, object: impl ResourceHandle, name: &str) -> Option<(property::Handle, u64)> {
    let properties = card.get_properties(object).ok()?;
    let (handles, values) = properties.as_props_and_values();
    let named = |h: &property::Handle| card.get_property(*h).is_ok_and(|p| p.name().to_bytes() == name.as_bytes());
    handles.iter().position(named).map(|i| (handles[i], values[i]))
}

pub(crate) fn enum_value(card: &Card, object: impl ResourceHandle, name: &str, value: &str) -> Option<u64> {
    let info = card.get_property(property(card, object, name)?.0).ok()?;
    let property::ValueType::Enum(values) = info.value_type() else { return None };
    let (raw, values) = values.values();
    values.iter().position(|v| v.name().to_bytes() == value.as_bytes()).map(|i| raw[i])
}

pub(crate) fn property_value(card: &Card, object: impl ResourceHandle, name: &str) -> Option<u64> {
    property(card, object, name).map(|p| p.1)
}

pub(crate) fn gamma_blob(card: &Card, size: Option<u32>, ramps: Option<&[u16]>) -> Result<u32> {
    let (Some(ramps), Some(size)) = (ramps, size) else { return Ok(0) };
    let size = size as usize;
    if ramps.len() != size * 3 {
        return Err("gamma ramps do not match the lut size".into());
    }
    let mut lut: Vec<u8> = (0..size)
        .flat_map(|i| [ramps[i], ramps[size + i], ramps[2 * size + i], 0])
        .flat_map(u16::to_ne_bytes)
        .collect();
    Ok(drm_ffi::mode::create_property_blob(card.as_fd(), &mut lut)?.blob_id)
}

pub(crate) fn flip_async(
    card: &Card,
    o: &Output,
    framebuffer: framebuffer::Handle,
    fence: Option<property::Value>,
) -> Result<()> {
    let mut request = Request::new(o);
    if !request.set(o.plane, "FB_ID", property::Value::Framebuffer(Some(framebuffer))) {
        return Err("no FB_ID".into());
    }
    if let Some(fence) = fence {
        request.set(o.plane, "IN_FENCE_FD", fence);
    }
    let flags = AtomicCommitFlags::PAGE_FLIP_EVENT | AtomicCommitFlags::NONBLOCK | AtomicCommitFlags::PAGE_FLIP_ASYNC;
    card.atomic_commit(flags, request.0)?;
    Ok(())
}

pub(crate) struct Request<'a>(pub AtomicModeReq, &'a HashMap<(u32, &'static str), property::Handle>);

impl<'a> Request<'a> {
    pub fn new(o: &'a Output) -> Self {
        Self(AtomicModeReq::new(), &o.properties)
    }

    pub fn set(&mut self, object: impl Into<u32>, name: &'static str, value: property::Value) -> bool {
        let object = object.into();
        let Some(&property) = self.1.get(&(object, name)) else { return false };
        let handle = drm::control::RawResourceHandle::new(object).expect("objects are non-zero");
        self.0.add_raw_property(handle, property, value.into());
        true
    }

    pub fn modeset(&mut self, o: &Output, blob: u64, vrr: bool) {
        self.set(o.connector, "CRTC_ID", property::Value::CRTC(Some(o.crtc)));
        self.set(o.crtc, "MODE_ID", property::Value::Blob(blob));
        self.set(o.crtc, "ACTIVE", property::Value::Boolean(true));
        self.set(o.crtc, "VRR_ENABLED", property::Value::UnsignedRange(vrr.into()));
    }

    pub fn place(
        &mut self,
        plane: plane::Handle,
        source: Option<(framebuffer::Handle, crtc::Handle)>,
        (x, y): (i32, i32),
        (w, h): (u32, u32),
    ) {
        self.set(plane, "FB_ID", property::Value::Framebuffer(source.map(|s| s.0)));
        self.set(plane, "CRTC_ID", property::Value::CRTC(source.map(|s| s.1)));
        if source.is_none() {
            return;
        }
        let (w, h) = (u64::from(w), u64::from(h));
        for (name, value) in
            [("SRC_X", 0), ("SRC_Y", 0), ("SRC_W", w << 16), ("SRC_H", h << 16), ("CRTC_W", w), ("CRTC_H", h)]
        {
            self.set(plane, name, property::Value::UnsignedRange(value));
        }
        self.set(plane, "CRTC_X", property::Value::SignedRange(x.into()));
        self.set(plane, "CRTC_Y", property::Value::SignedRange(y.into()));
    }
}

pub(crate) fn mode_blob(card: &Card, mode: &DrmMode) -> Result<u64> {
    match card.create_property_blob(mode)? {
        property::Value::Blob(blob) => Ok(blob),
        _ => Err("no mode blob".into()),
    }
}

pub(crate) fn test_mode(
    card: &Card,
    o: &Output,
    chosen: DrmMode,
    vrr: bool,
    framebuffer: framebuffer::Handle,
) -> Result<()> {
    let blob = mode_blob(card, &chosen)?;
    let mut request = Request::new(o);
    request.modeset(o, blob, vrr);
    let (w, h) = chosen.size();
    request.place(o.plane, Some((framebuffer, o.crtc)), (0, 0), (w.into(), h.into()));
    let flags = AtomicCommitFlags::TEST_ONLY | AtomicCommitFlags::ALLOW_MODESET;
    let result = card.atomic_commit(flags, request.0);
    let _ = card.destroy_property_blob(blob);
    Ok(result?)
}

pub(crate) fn destroy_buffers(card: &Card, o: &mut Output) {
    for buffer in o.buffers.drain(..) {
        let _ = card.destroy_framebuffer(buffer.framebuffer);
    }
}

pub(crate) fn release(card: &Card, mut o: Output) {
    destroy_buffers(card, &mut o);
    for blob in [o.mode_blob, o.gamma_blob.into()].into_iter().filter(|&b| b != 0) {
        let _ = card.destroy_property_blob(blob);
    }
    o.cursor.into_iter().for_each(|c| c.destroy(card));
}

pub(crate) fn allocate(
    card: &Card,
    gbm: &gbm::Device<Card>,
    output: &Output,
    mode: DrmMode,
    formats: &[(u32, u64)],
) -> Result<Vec<Scanout>> {
    let mut modifiers: Vec<u64> =
        formats.iter().filter(|f| f.0 == XRGB8888 && output.formats.contains(f)).map(|f| f.1).collect();
    if modifiers.is_empty() {
        modifiers.push(0);
    }
    let (w, h) = mode.size();
    let usage = BufferObjectFlags::SCANOUT | BufferObjectFlags::RENDERING;
    (0..BUFFERS)
        .map(|_| {
            let mods = modifiers.iter().map(|&m| Modifier::from(m));
            let bo =
                gbm.create_buffer_object_with_modifiers2::<()>(w.into(), h.into(), gbm::Format::Xrgb8888, mods, usage)?;
            if bo.plane_count() != 1 {
                return Err("multi-plane scanout buffers are not supported".into());
            }
            let framebuffer = card.add_planar_framebuffer(&bo, FbCmd2Flags::MODIFIERS)?;
            let plane = gfx::Plane { fd: bo.fd()?, offset: bo.offset(0), stride: bo.stride() };
            let modifier = u64::from(bo.modifier());
            let dmabuf = gfx::Dmabuf { size: (w.into(), h.into()), format: XRGB8888, modifier, planes: vec![plane] };
            Ok(Scanout { dmabuf, serial: 0, framebuffer, _bo: bo })
        })
        .collect()
}
