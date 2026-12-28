#[test]
fn edid_identity() {
    let mut edid = vec![0u8; 128];
    edid[8..10].copy_from_slice(&0x0472u16.to_be_bytes());
    edid[12..16].copy_from_slice(&0x1234u32.to_le_bytes());
    edid[57] = 0xfc;
    edid[59..72].copy_from_slice(b"VG270U P\n    ");
    assert_eq!(kms::edid_identity(&edid), ["ACR".to_string(), "VG270U P".into(), "0x00001234".into()]);
    edid[75] = 0xff;
    edid[77..90].copy_from_slice(b"ABC123\n      ");
    assert_eq!(kms::edid_identity(&edid)[2], "ABC123");
}

mod planes {
    use gfx::{Dmabuf, Frame, Op, Paint};
    use kms::{Layer, Planes, assign};
    use wm::Rect;

    const SCREEN: Frame = Frame { size: (1000, 800), transform: 0 };

    fn dmabuf(size: (i32, i32)) -> Dmabuf {
        Dmabuf { size, format: 0x3432_5258, modifier: 0, planes: vec![] }
    }

    fn window(key: u64, dmabuf: &Dmabuf, (x, y): (i32, i32)) -> Layer<'_> {
        let (w, h) = dmabuf.size;
        let (source, dst) = ([0.0, 0.0, f64::from(w), f64::from(h)], Rect::new(x, y, w, h));
        let paint = Paint::Texture { tex: Default::default(), source, transform: 0, alpha: 1.0, opaque: true };
        (Op { paint, dst, clip: dst }, Some((key, dmabuf)))
    }

    fn fill(rect: Rect, color: u32) -> Layer<'static> {
        (Op::fill(rect, color), None)
    }

    fn chosen(layers: &[Layer], frame: Frame, plane: bool) -> String {
        match assign(layers, frame, |_| plane) {
            Planes::Scanout(c) => format!("scanout {} at {:?}", c.key, c.at),
            Planes::Overlay(i, c) => format!("overlay {} at {:?}, layer {i}", c.key, c.at),
            Planes::Composed(why) => why.into(),
        }
    }

    #[test]
    fn a_covering_buffer_is_scanned_out_and_a_smaller_one_only_over_black() {
        let (full, small) = (dmabuf((1000, 800)), dmabuf((800, 600)));
        let screen = Rect::new(0, 0, 1000, 800);
        assert_eq!(chosen(&[fill(screen, 0xff112233), window(1, &full, (0, 0))], SCREEN, true), "scanout 1 at (0, 0)");
        let on = |color| [fill(screen, color), window(2, &small, (100, 100))];
        assert_eq!(chosen(&on(0xff000000), SCREEN, true), "scanout 2 at (100, 100)");
        assert_eq!(chosen(&on(0xff112233), SCREEN, true), "overlay 2 at (100, 100), layer 1");
        let turned = Frame { transform: 1, ..SCREEN };
        assert_eq!(chosen(&[window(1, &full, (0, 0))], turned, true), "output transformed");
    }

    #[test]
    fn a_covering_buffer_that_is_not_opaque_is_composed() {
        let full = dmabuf((1000, 800));
        let mut layer = window(1, &full, (0, 0));
        let Paint::Texture { alpha, .. } = &mut layer.0.paint else { unreachable!() };
        *alpha = 0.5;
        assert_eq!(chosen(&[layer], SCREEN, true), "transformed, cropped or translucent");
    }

    #[test]
    fn the_overlay_plane_takes_the_topmost_window_that_fits() {
        let (big, tiny) = (dmabuf((400, 400)), dmabuf((20, 20)));
        let back = fill(Rect::new(0, 0, 1000, 800), 0xff112233);
        let two = [back, window(1, &big, (0, 0)), window(2, &big, (500, 0))];
        assert_eq!(chosen(&two, SCREEN, true), "overlay 2 at (500, 0), layer 2");
        assert_eq!(chosen(&two, SCREEN, false), "refused by the plane");
        let covered = [back, window(1, &big, (0, 0)), window(2, &tiny, (10, 10))];
        assert_eq!(chosen(&covered, SCREEN, true), "covered");
        assert_eq!(chosen(&[back, window(2, &tiny, (10, 10))], SCREEN, true), "small");
        assert_eq!(chosen(&[back, window(1, &big, (700, 0))], SCREEN, true), "off or covering the output");
        let mut clipped = window(1, &big, (0, 0));
        clipped.0.clip = Rect::new(0, 0, 300, 400);
        assert_eq!(chosen(&[back, clipped], SCREEN, true), "clipped");
        let mut scaled = window(1, &big, (0, 0));
        (scaled.0.dst, scaled.0.clip) = (Rect::new(0, 0, 200, 200), Rect::new(0, 0, 200, 200));
        assert_eq!(chosen(&[back, scaled], SCREEN, true), "scaled");
        assert_eq!(chosen(&[back], SCREEN, true), "no dmabuf");
    }
}
