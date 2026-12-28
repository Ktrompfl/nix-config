use crate::{
    State,
    buffer::{Buffer, Staged},
    shm,
};
use rustix::event::{EventfdFlags, eventfd};
use std::{
    os::fd::OwnedFd,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Release},
        mpsc,
    },
    thread,
};
use wm::Rect;

struct Job {
    file: OwnedFd,
    offset: usize,
    stride: usize,
    rect: Rect,
    stage: gfx::Stage,
    done: Arc<AtomicBool>,
    signal: OwnedFd,
}

pub struct Uploader {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Uploader {
    pub fn new() -> Self {
        let (jobs, rx) = mpsc::channel::<Job>();
        match thread::Builder::new().name("upload".into()).spawn(move || rx.into_iter().for_each(run)) {
            Ok(thread) => Self { jobs: Some(jobs), thread: Some(thread) },
            Err(e) => {
                log::warn!("no upload thread, shm buffers upload on the main thread: {e}");
                Self { jobs: None, thread: None }
            }
        }
    }
}

impl Drop for Uploader {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(mut job: Job) {
    for (row, y) in job.stage.bytes().chunks_exact_mut(job.rect.w as usize * 4).zip(job.rect.y as usize..) {
        let at = job.offset + y * job.stride + job.rect.x as usize * 4;
        shm::read(&job.file, row, at);
    }
    job.done.store(true, Release);
    let _ = rustix::io::write(&job.signal, &1u64.to_ne_bytes());
}

pub fn start(st: &mut State, buffer: &Rc<Buffer>, rect: Rect) -> Option<OwnedFd> {
    let jobs = st.gpu.uploader.jobs.as_ref()?;
    let shm = buffer.shm()?;
    let (file, offset) = shm.file().ok()?;
    let fence = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).ok()?;
    let signal = fence.try_clone().ok()?;
    let len = u64::try_from(rect.w).ok()? * u64::try_from(rect.h).ok()? * 4;
    let stage = st.gpu.renderer.stage(len).inspect_err(|e| log::warn!("no stage for an shm upload: {e}")).ok()?;
    let done = Arc::new(AtomicBool::new(false));
    let id = stage.id;
    let job = Job { file, offset, stride: shm.stride(), rect, stage, done: done.clone(), signal };
    if jobs.send(job).is_err() {
        st.gpu.renderer.unstage(id);
        return None;
    }
    buffer.stage(Staged { stage: id, rect, done });
    Some(fence)
}
