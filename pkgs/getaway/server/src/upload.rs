#![allow(unsafe_code)]

use crate::{
    State,
    buffer::{Buffer, Staged},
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
    dst: Dst,
    done: Arc<AtomicBool>,
    signal: OwnedFd,
}

struct Dst(*mut u8);

unsafe impl Send for Dst {}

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

fn run(job: Job) {
    let (w, h) = (job.rect.w as usize * 4, job.rect.h as usize);
    let dst = unsafe { std::slice::from_raw_parts_mut(job.dst.0, w * h) };
    for (row, y) in dst.chunks_exact_mut(w).zip(job.rect.y as usize..) {
        let at = job.offset + y * job.stride + job.rect.x as usize * 4;
        read_row(&job.file, row, at as u64);
    }
    job.done.store(true, Release);
    let _ = rustix::io::write(&job.signal, &1u64.to_ne_bytes());
}

fn read_row(file: &OwnedFd, mut row: &mut [u8], mut at: u64) {
    while !row.is_empty() {
        match rustix::io::pread(file, &mut *row, at) {
            Ok(n) if n > 0 => (row, at) = (&mut row[n..], at + n as u64),
            Err(rustix::io::Errno::INTR) => {}
            _ => return row.fill(0),
        }
    }
}

pub fn start(st: &mut State, buffer: &Rc<Buffer>, rect: Rect) -> Option<OwnedFd> {
    let jobs = st.uploader.jobs.as_ref()?;
    let shm = buffer.shm()?;
    let (file, offset) = shm.file().ok()?;
    let fence = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).ok()?;
    let signal = fence.try_clone().ok()?;
    let len = u64::try_from(rect.w).ok()? * u64::try_from(rect.h).ok()? * 4;
    let stage = st.renderer.stage(len).inspect_err(|e| log::warn!("no stage for an shm upload: {e}")).ok()?;
    let done = Arc::new(AtomicBool::new(false));
    let job = Job { file, offset, stride: shm.stride(), rect, dst: Dst(stage.ptr), done: done.clone(), signal };
    if jobs.send(job).is_err() {
        st.renderer.unstage(stage.id);
        return None;
    }
    buffer.stage(Staged { stage: stage.id, rect, done });
    Some(fence)
}
