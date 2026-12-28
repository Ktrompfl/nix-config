use gfx::*;
use wm::Rect;

#[test]
fn renders_fills_and_textures() {
    let mut renderer = match Renderer::new() {
        Ok(renderer) => renderer,
        Err(e) => return eprintln!("skipping, no GPU: {e}"),
    };
    let red = Pixels { data: vec![0xffff0000; 16], width: 4, height: 4 };
    let tex = renderer.upload(None, &red).unwrap();
    let (source, dst, clip) = ([0.0, 0.0, 4.0, 4.0], Rect::new(4, 4, 4, 4), Rect::new(0, 0, 8, 8));
    let ops = [
        Op::fill(clip, 0xff00ff00),
        Op { paint: Paint::Texture { tex, source, transform: 0, alpha: 1.0, opaque: false }, dst, clip },
    ];
    let mut out = vec![0; 64];
    renderer
        .render(ops.into_iter(), Frame { size: (8, 8), transform: 0 }, Destination::Memory(&mut out), None)
        .unwrap();
    assert_eq!((out[0], out[63]), (0xff00ff00, 0xffff0000));
    assert!(!renderer.formats().is_empty());
}

#[test]
fn uploads_regions_and_premultiplies_fills() {
    let Ok(mut renderer) = Renderer::new() else { return };
    let red = Pixels { data: vec![0xffff0000; 16], width: 4, height: 4 };
    let tex = renderer.upload(None, &red).unwrap();
    let (frame, full) = (Frame { size: (4, 4), transform: 0 }, Rect::new(0, 0, 4, 4));
    let draw = [Op {
        paint: Paint::Texture { tex, source: [0.0, 0.0, 4.0, 4.0], transform: 0, alpha: 1.0, opaque: false },
        dst: full,
        clip: full,
    }];
    let mut out = vec![0; 16];
    renderer.render(draw.iter().copied(), frame, Destination::Memory(&mut out), None).unwrap();
    let green = Pixels { data: vec![0xff00ff00; 16], width: 4, height: 4 };
    assert_eq!(renderer.upload_region(tex, &green, Rect::new(0, 0, 2, 2)).unwrap(), tex);
    renderer.render(draw.iter().copied(), frame, Destination::Memory(&mut out), None).unwrap();
    assert_eq!((out[0], out[5], out[15]), (0xff00ff00, 0xff00ff00, 0xffff0000));
    renderer.render([Op::fill(full, 0x80ffffff)].iter().copied(), frame, Destination::Memory(&mut out), None).unwrap();
    assert!((0x7f..=0x81).contains(&(out[0] & 0xff)) && out[0] >> 24 == 0xff, "{:x}", out[0]);
}

#[test]
fn transformed_textures_are_sampled_with_the_inverse_transform() {
    let Ok(mut renderer) = Renderer::new() else { return };
    let tex = renderer.upload(None, &Pixels { data: vec![0xffff0000, 0xff00ff00], width: 2, height: 1 }).unwrap();
    let (frame, dst) = (Frame { size: (1, 2), transform: 0 }, Rect::new(0, 0, 1, 2));
    let mut out = vec![0; 2];
    for (transform, expected) in [(1, [0xffff0000, 0xff00ff00]), (3, [0xff00ff00, 0xffff0000])] {
        let op = Op {
            paint: Paint::Texture { tex, source: [0.0, 0.0, 2.0, 1.0], transform, alpha: 1.0, opaque: false },
            dst,
            clip: dst,
        };
        renderer.render([op].iter().copied(), frame, Destination::Memory(&mut out), None).unwrap();
        assert_eq!(out, expected);
    }
}

#[test]
fn rotated_frames_map_logical_space_onto_the_framebuffer() {
    let Ok(mut renderer) = Renderer::new() else { return };
    let frame = Frame { size: (4, 8), transform: 1 };
    assert_eq!(frame.logical_size(), (8, 4));
    let ops = [Op::fill(Rect::new(0, 0, 8, 4), 0xff00ff00), Op::fill(Rect::new(0, 0, 4, 4), 0xffff0000)];
    let mut out = vec![0; 32];
    renderer.render(ops.iter().copied(), frame, Destination::Memory(&mut out), None).unwrap();
    assert_eq!((out[0], out[31]), (0xff00ff00, 0xffff0000));
}

#[test]
fn staging_memory_is_returned_after_a_large_upload() {
    let Ok(mut renderer) = Renderer::new() else { return };
    let large = Pixels { data: vec![0xffff0000; 1024 * 1024], width: 1024, height: 1024 };
    let tex = renderer.upload(None, &large).unwrap();
    let (frame, dst) = (Frame { size: (4, 4), transform: 0 }, Rect::new(0, 0, 4, 4));
    let draw = [Op {
        paint: Paint::Texture { tex, source: [0.0, 0.0, 4.0, 4.0], transform: 0, alpha: 1.0, opaque: false },
        dst,
        clip: dst,
    }];
    let mut out = vec![0; 16];
    renderer.render(draw.iter().copied(), frame, Destination::Memory(&mut out), None).unwrap();
    let before = renderer.staging_size();
    assert!(before >= 4 << 20);
    for _ in 0..1000 {
        renderer.render(draw.iter().copied(), frame, Destination::Memory(&mut out), None).unwrap();
    }
    assert!(renderer.staging_size() + (4 << 20) <= before, "{before} -> {}", renderer.staging_size());
    assert_eq!(out[0], 0xffff0000);
}

#[test]
fn the_renderer_runs_on_the_gpu_that_drives_a_display() {
    let Ok(renderer) = Renderer::new() else { return };
    let nodes = std::fs::read_dir("/dev/dri").into_iter().flatten().flatten();
    let nodes = nodes.filter(|e| e.file_name().to_string_lossy().starts_with("renderD"));
    let best = nodes.filter_map(|e| rustix::fs::stat(e.path()).ok()).map(|s| display_rank(s.st_rdev)).max();
    assert_eq!(Some(display_rank(renderer.render_node())), best);
}

#[test]
fn textures_marked_opaque_replace_what_is_below_instead_of_blending() {
    let Ok(mut renderer) = Renderer::new() else { return };
    let tex = renderer.upload(None, &Pixels { data: vec![0x00ff0000; 4], width: 2, height: 2 }).unwrap();
    let (frame, full) = (Frame { size: (2, 2), transform: 0 }, Rect::new(0, 0, 2, 2));
    let mut out = vec![0; 4];
    for (opaque, expected) in [(false, 0xffffff00), (true, 0xffff0000)] {
        let texture = Op {
            paint: Paint::Texture { tex, source: [0.0, 0.0, 2.0, 2.0], transform: 0, alpha: 1.0, opaque },
            dst: full,
            clip: full,
        };
        renderer
            .render([Op::fill(full, 0xff00ff00), texture].iter().copied(), frame, Destination::Memory(&mut out), None)
            .unwrap();
        assert_eq!(out[0], expected, "opaque {opaque}: {:x}", out[0]);
    }
}

#[test]
fn readbacks_queued_beyond_the_submission_ring_all_arrive_intact() {
    let Ok(mut renderer) = Renderer::new() else { return };
    let (size, full) = ((1024, 1024), Rect::new(0, 0, 1024, 1024));
    let frame = Frame { size, transform: 0 };
    let colors: Vec<u32> = (0..40).map(|i| 0xff000000 | (i * 6) << 16 | (255 - i * 6) << 8 | 0x40).collect();
    let mut queued = vec![];
    for &color in &colors {
        let id = renderer.readback(size).unwrap();
        let mut ops = vec![Op::fill(full, 0x20ffffff); 200];
        ops.push(Op::fill(full, color));
        renderer.render(ops.iter().copied(), frame, Destination::Readback(id), None).unwrap();
        queued.push((id, color));
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while queued.iter().any(|&(id, _)| renderer.read(id).is_none()) {
        assert!(std::time::Instant::now() < deadline, "readbacks did not complete");
        renderer.poll();
    }
    for (id, color) in queued {
        let pixels = renderer.read(id).unwrap();
        assert_eq!((pixels[0], pixels[pixels.len() - 1]), (color, color));
        renderer.free_readback(id);
    }
}

#[test]
fn a_recovered_renderer_forgets_old_ids_and_never_reuses_them() {
    let Ok(mut renderer) = Renderer::new() else { return };
    let red = Pixels { data: vec![0xffff0000; 16], width: 4, height: 4 };
    let old = renderer.upload(None, &red).unwrap();
    let (frame, full) = (Frame { size: (4, 4), transform: 0 }, Rect::new(0, 0, 4, 4));
    let mut out = vec![0; 16];
    renderer.render([Op::fill(full, 0xff00ff00)].iter().copied(), frame, Destination::Memory(&mut out), None).unwrap();
    let submitted = renderer.submitted();
    let readback = renderer.readback((4, 4)).unwrap();
    let stage = renderer.stage(64).unwrap().id;
    renderer.lose();
    assert!(renderer.lost());
    renderer.recover().unwrap();
    assert!(!renderer.lost() && !renderer.has(old) && renderer.read(readback).is_none());
    assert_eq!(renderer.submitted(), submitted);
    assert!(renderer.upload_staged(None, (4, 4), true, stage, full).is_err());
    let new = renderer.upload(None, &red).unwrap();
    assert_ne!(new, old);
    renderer.free(old);
    assert!(renderer.has(new));
    renderer.render([Op::fill(full, 0xff0000ff)].iter().copied(), frame, Destination::Memory(&mut out), None).unwrap();
    assert_eq!(out, [0xff0000ff; 16]);
}

#[test]
fn a_stage_can_be_written_after_its_renderer_is_gone() {
    let mut renderer = Renderer::new().unwrap();
    let mut stage = renderer.stage(8 << 20).unwrap();
    drop(renderer);
    stage.bytes().fill(1);
    assert!(stage.bytes().iter().all(|&b| b == 1));
}
