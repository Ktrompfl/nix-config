// Needs vkms: `sudo modprobe vkms enable_cursor=1 enable_overlay=1`, unload
// with `sudo modprobe -r vkms`. Without it every test passes without testing.

use drm::Device as _;
use getaway_kms::{
    Backend, Client, CursorImage, CursorUpdate, Event, InputConfig, Kms, OutputEvent, OutputId, Primary,
};
use std::{
    fs,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

static DEVICE: Mutex<()> = Mutex::new(());

struct Fd(OwnedFd);

impl AsFd for Fd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Fd {}

fn vkms_card() -> Option<PathBuf> {
    let entries = fs::read_dir("/dev/dri").ok()?;
    let cards = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("card")));
    cards.into_iter().find(|path| {
        let flags = rustix::fs::OFlags::RDWR | rustix::fs::OFlags::CLOEXEC;
        let Ok(fd) = rustix::fs::open(path, flags, 0.into()) else { return false };
        Fd(fd).get_driver().is_ok_and(|d| d.name().to_string_lossy() == "vkms")
    })
}

struct Vkms {
    kms: Kms,
    output: OutputId,
    size: (i32, i32),
    gbm: gbm::Device<Fd>,
    events: Vec<Event>,
}

fn vkms() -> Option<Vkms> {
    let Some(path) = vkms_card() else {
        eprintln!("no vkms device: skipped (see the comment at the top of tests/vkms.rs)");
        return None;
    };
    let mut kms = Kms::open_card(std::rc::Rc::new(|_| InputConfig::default()), &path, &[], false).expect("vkms opens");
    let mut events = vec![];
    kms.dispatch(false, &mut events);
    let info = events
        .iter()
        .find_map(|e| match e {
            Event::Output(OutputEvent::Added(info)) => Some(info.clone()),
            _ => None,
        })
        .expect("vkms has an output");
    kms.configure(info.id, None, false, true).expect("vkms output enables");
    let gbm = gbm::Device::new(Fd(open(&path))).expect("gbm on vkms");
    let mut v = Vkms { kms, output: info.id, size: (info.mode.width, info.mode.height), gbm, events: vec![] };
    v.flip(Primary::Slot(0, None), None, None);
    Some(v)
}

fn open(path: &Path) -> OwnedFd {
    rustix::fs::open(path, rustix::fs::OFlags::RDWR | rustix::fs::OFlags::CLOEXEC, 0.into()).expect("open card")
}

impl Vkms {
    fn wait(&mut self, f: impl Fn(&Event) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if let Some(i) = self.events.iter().position(&f) {
                self.events.remove(i);
                return true;
            }
            let fd = self.kms.fds()[0].try_clone_to_owned().expect("dup");
            let mut poll = [rustix::event::PollFd::new(&fd, rustix::event::PollFlags::IN)];
            let timeout = rustix::event::Timespec { tv_sec: 0, tv_nsec: 50_000_000 };
            let _ = rustix::event::poll(&mut poll, Some(&timeout));
            self.kms.dispatch(true, &mut self.events);
        }
        false
    }

    fn flipped(&mut self) -> bool {
        let output = self.output;
        self.wait(|e| matches!(e, Event::Frame { output: o, flip: Some(_) } if *o == output))
    }

    fn flip(&mut self, primary: Primary, cursor: Option<CursorImage>, overlay: Option<Client>) {
        self.kms.present(self.output, primary, cursor, overlay, false).expect("present");
        assert!(self.flipped(), "the flip completes");
        assert!(self.kms.ready(self.output));
    }

    fn buffer(&self, (w, h): (i32, i32)) -> (gbm::BufferObject<()>, gfx::Dmabuf) {
        let usage = gbm::BufferObjectFlags::SCANOUT | gbm::BufferObjectFlags::LINEAR;
        let bo = self.gbm.create_buffer_object::<()>(w as u32, h as u32, gbm::Format::Xrgb8888, usage).expect("bo");
        let plane = gfx::Plane { fd: bo.fd().expect("export"), offset: bo.offset(0), stride: bo.stride() };
        let dmabuf = gfx::Dmabuf { size: (w, h), format: 0x3432_5258, modifier: 0, planes: vec![plane] };
        (bo, dmabuf)
    }
}

#[test]
fn page_flips_complete_and_the_next_frame_can_follow() {
    let _device = DEVICE.lock();
    let Some(mut v) = vkms() else { return };
    for slot in [1, 0, 1] {
        v.flip(Primary::Slot(slot, None), None, None);
    }
}

#[test]
fn vblank_events_arrive_without_a_flip_and_are_asked_for_once() {
    let _device = DEVICE.lock();
    let Some(mut v) = vkms() else { return };
    assert!(v.kms.vblank_events(v.output));
    assert!(v.kms.request_vblank(v.output));
    assert!(v.kms.request_vblank(v.output), "a second request joins the first");
    let output = v.output;
    assert!(v.wait(|e| matches!(e, Event::Vblank { output: o, .. } if *o == output)));
    assert!(!v.events.iter().any(|e| matches!(e, Event::Frame { .. })), "no flip");
    assert!(!v.events.iter().any(|e| matches!(e, Event::Vblank { .. })), "one event for both requests");
    assert!(v.kms.request_vblank(v.output), "the next one can be asked for");
    assert!(v.wait(|e| matches!(e, Event::Vblank { output: o, .. } if *o == output)));
}

#[test]
fn the_cursor_moves_without_frames_even_while_a_flip_is_pending() {
    let _device = DEVICE.lock();
    let Some(mut v) = vkms() else { return };
    let pixels = vec![0xffff_ffffu32; 16 * 16];
    let image = |key, position| CursorImage { key, pixels: &pixels, size: (16, 16), position };
    match v.kms.set_cursor(v.output, Some(image(1, (10, 10)))) {
        CursorUpdate::Atomic => return eprintln!("no cursor plane: skipped"),
        update => assert!(matches!(update, CursorUpdate::Updated(_)), "{update:?}"),
    }
    assert_eq!(v.kms.set_cursor(v.output, Some(image(1, (10, 10)))), CursorUpdate::Unchanged);
    v.kms.present(v.output, Primary::Slot(1, None), None, None, false).expect("present");
    let moved = v.kms.set_cursor(v.output, Some(image(1, (20, 30))));
    eprintln!("cursor move with a flip pending: {moved:?}");
    assert!(matches!(moved, CursorUpdate::Updated(_)), "{moved:?}");
    assert!(v.flipped());
    assert!(matches!(v.kms.set_cursor(v.output, Some(image(2, (20, 30)))), CursorUpdate::Updated(_)), "new image");
    assert!(matches!(v.kms.set_cursor(v.output, None), CursorUpdate::Updated(_)), "hidden");
    assert_eq!(v.kms.set_cursor(v.output, None), CursorUpdate::Unchanged);
    v.flip(Primary::Slot(0, None), None, None);
    assert!(matches!(v.kms.set_cursor(v.output, Some(image(2, (5, 5)))), CursorUpdate::Updated(_)), "shown again");
}

#[test]
fn a_tearing_flip_completes_even_where_async_flips_are_refused() {
    let _device = DEVICE.lock();
    let Some(mut v) = vkms() else { return };
    v.kms.present(v.output, Primary::Slot(1, None), None, None, true).expect("present");
    assert!(v.flipped());
}

#[test]
fn a_full_client_buffer_is_scanned_out_and_held_until_replaced() {
    let _device = DEVICE.lock();
    let Some(mut v) = vkms() else { return };
    let (_bo, dmabuf) = v.buffer(v.size);
    assert!(v.kms.can_scanout(v.output, Client { key: 7, dmabuf: &dmabuf, at: (0, 0) }));
    v.flip(Primary::Client(Client { key: 7, dmabuf: &dmabuf, at: (0, 0) }), None, None);
    assert!(v.kms.scanned_out().contains(&7));
    v.flip(Primary::Slot(0, None), None, None);
    assert!(!v.kms.scanned_out().contains(&7), "released after the next flip");
}

#[test]
fn an_offset_client_buffer_is_scanned_out_or_refused_for_good() {
    let _device = DEVICE.lock();
    let Some(mut v) = vkms() else { return };
    let (_bo, dmabuf) = v.buffer((v.size.0 / 2, v.size.1 / 2));
    assert!(v.kms.can_scanout(v.output, Client { key: 8, dmabuf: &dmabuf, at: (16, 16) }));
    assert!(!v.kms.can_scanout(v.output, Client { key: 8, dmabuf: &dmabuf, at: (v.size.0, 0) }), "not past the edge");
    match v.kms.present(v.output, Primary::Client(Client { key: 8, dmabuf: &dmabuf, at: (16, 16) }), None, None, false)
    {
        Ok(()) => assert!(v.flipped()),
        Err(e) => {
            eprintln!("offset scanout refused: {e}");
            assert!(
                !v.kms.can_scanout(v.output, Client { key: 8, dmabuf: &dmabuf, at: (16, 16) }),
                "and not tried again"
            );
        }
    }
}

#[test]
fn the_overlay_plane_shows_a_client_buffer_and_lets_it_go() {
    let _device = DEVICE.lock();
    let Some(mut v) = vkms() else { return };
    let (_bo, dmabuf) = v.buffer((256, 256));
    if !v.kms.can_overlay(v.output, Client { key: 9, dmabuf: &dmabuf, at: (32, 32) }) {
        return eprintln!("no overlay plane (load vkms with enable_overlay=1): skipped");
    }
    let overlay = Client { key: 9, dmabuf: &dmabuf, at: (32, 32) };
    match v.kms.present(v.output, Primary::Slot(1, None), None, Some(overlay), false) {
        Ok(()) => assert!(v.flipped()),
        Err(e) => {
            eprintln!("overlay refused: {e}");
            return assert!(
                !v.kms.can_overlay(v.output, Client { key: 9, dmabuf: &dmabuf, at: (32, 32) }),
                "and not tried again"
            );
        }
    }
    assert!(v.kms.scanned_out().contains(&9));
    v.flip(Primary::Keep, None, Some(Client { at: (64, 64), ..overlay }));
    assert!(v.kms.scanned_out().contains(&9), "moved, still shown");
    v.flip(Primary::Slot(0, None), None, None);
    assert!(!v.kms.scanned_out().contains(&9), "off the plane after the flip");
}
