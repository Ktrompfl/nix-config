use geom::{Rect, Region};

#[test]
fn regions_cover_rectangles_made_of_their_parts() {
    let mut region = Region::default();
    region.add(Rect::new(0, 0, 50, 100));
    region.add(Rect::new(50, 0, 50, 100));
    assert!(region.covers(Rect::new(0, 0, 100, 100)), "two halves");
    assert!(!region.covers(Rect::new(0, 0, 101, 100)), "one pixel past the edge");
    region.subtract(Rect::new(40, 40, 20, 20));
    assert!(!region.covers(Rect::new(0, 0, 100, 100)), "a hole");
    assert!(region.covers(Rect::new(0, 0, 40, 100)), "beside the hole");
    assert!(Region::default().covers(Rect::default()), "nothing is always covered");
}
