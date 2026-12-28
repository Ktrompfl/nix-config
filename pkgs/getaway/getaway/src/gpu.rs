use crate::{State, buffer::Garbage, capture, dmabuf::FormatTable, surface, upload::Uploader};
use gfx::{Drm, Pixels, Renderer, TexId};
use kms::Result;
use std::{collections::HashMap, rc::Rc, time::Duration};

pub struct Gpu {
    pub uploader: Uploader,
    pub renderer: Renderer,
    pub garbage: Garbage,
    pub format_table: FormatTable,
    pub drm: Option<Rc<Drm>>,
    pub scanout_targets: HashMap<u64, TexId>,
    pub capture_targets: HashMap<u64, TexId>,
    pub retired: Vec<surface::Retired>,
    pub cursor_cache: Option<(u64, Rc<Pixels>)>,
}

impl Gpu {
    pub fn new(renderer: Renderer) -> std::io::Result<Self> {
        Ok(Self {
            uploader: Uploader::new(),
            garbage: Default::default(),
            format_table: FormatTable::new(&renderer)?,
            drm: None,
            scanout_targets: HashMap::new(),
            capture_targets: HashMap::new(),
            retired: vec![],
            cursor_cache: None,
            renderer,
        })
    }
}

const RECOVERIES: u32 = 40;
const RECOVERY_PAUSE: Duration = Duration::from_millis(250);

pub fn recover(st: &mut State) -> Result<()> {
    log::error!("the GPU was reset, restarting the renderer");
    st.gpu.uploader = Uploader::new();
    let mut attempts = 1;
    while let Err(e) = st.gpu.renderer.recover() {
        if attempts == RECOVERIES {
            return Err(format!("cannot restart the renderer: {e}").into());
        }
        attempts += 1;
        std::thread::sleep(RECOVERY_PAUSE);
    }
    st.gpu.scanout_targets.clear();
    st.gpu.capture_targets.clear();
    for o in &mut st.outputs {
        (o.damage, o.frozen, o.gpu_frame, o.retry) = Default::default();
    }
    capture::gpu_lost(st);
    st.changed.scene = true;
    Ok(())
}

pub fn free_garbage(st: &mut State) {
    let (dead, stages) = {
        let mut bin = st.gpu.garbage.borrow_mut();
        (std::mem::take(&mut bin.buffers), std::mem::take(&mut bin.stages))
    };
    for &(serial, texture) in &dead {
        texture.into_iter().chain(st.gpu.capture_targets.remove(&serial)).for_each(|t| st.gpu.renderer.free(t));
    }
    st.backend.forget(&dead.iter().map(|d| d.0).collect::<Vec<_>>());
    let (done, copying): (Vec<_>, Vec<_>) =
        stages.into_iter().partition(|s| s.done.load(std::sync::atomic::Ordering::Acquire));
    done.iter().for_each(|s| st.gpu.renderer.unstage(s.stage));
    st.gpu.garbage.borrow_mut().stages.extend(copying);
}

pub fn finished(st: &mut State) {
    st.gpu.renderer.poll();
    for (seq, gpu) in st.gpu.renderer.gpu_times() {
        let Some(o) = st.outputs.iter_mut().find(|o| o.gpu_frame == Some(seq)) else { continue };
        o.gpu_frame = None;
        o.gpu_cost = gpu;
        st.profile.gpu(o.id, gpu);
    }
    surface::release_retired(st);
}
