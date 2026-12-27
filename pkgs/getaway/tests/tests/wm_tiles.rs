use geom::Rect;
use wm::*;
use wm_tiles::*;

const SELECTION: Color = 7;
const FOCUSED: Color = 2;

fn theme() -> Theme {
    Theme { background: 0, border_focused: FOCUSED, selection: SELECTION, border_width: 0 }
}

fn output(wm: &mut TileWm, w: i32, h: i32) {
    let area = Rect::new(0, 0, w, h);
    wm.outputs_changed(&[Output { id: 1, full: area, usable: area, workspaces: vec![1] }]);
}

fn new_wm() -> TileWm {
    let mut wm = TileWm::new(theme(), LOGO);
    output(&mut wm, 100, 100);
    wm
}

const fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect::new(x, y, w, h)
}

fn add(wm: &mut TileWm, ids: &[u64]) {
    for &id in ids {
        wm.window_added(WindowId(id), &WindowInfo::default());
    }
}

fn remove(wm: &mut TileWm, id: u64) {
    wm.window_removed(WindowId(id));
}

fn focus(wm: &mut TileWm, id: u64) {
    wm.focus(WindowId(id), Cause::Keyboard);
}

fn arrangement(wm: &TileWm) -> Arrangement {
    let mut a = Arrangement::default();
    wm.arrange(&mut a);
    a
}

fn placed(wm: &TileWm) -> Vec<(u64, Rect)> {
    let mut placed: Vec<_> = arrangement(wm).windows.iter().map(|p| (p.window.0, p.rect)).collect();
    placed.sort_by_key(|p| p.0);
    placed
}

fn two() -> TileWm {
    let mut wm = new_wm();
    add(&mut wm, &[1, 2]);
    wm
}

fn grid() -> TileWm {
    let mut wm = new_wm();
    add(&mut wm, &[1, 2, 3]);
    focus(&mut wm, 1);
    add(&mut wm, &[4]);
    wm
}

const GRID: [(u64, Rect); 4] =
    [(1, r(0, 0, 50, 50)), (2, r(50, 0, 50, 50)), (3, r(50, 50, 50, 50)), (4, r(0, 50, 50, 50))];

fn drag(wm: &mut TileWm, window: u64, side: Dir, to: Dir, steps: &[i32]) {
    focus(wm, window);
    wm.switch(side);
    for &px in steps {
        wm.rearrange(to, px);
    }
}

fn pinwheel() -> TileWm {
    let mut wm = new_wm();
    add(&mut wm, &[1, 2]);
    focus(&mut wm, 1);
    add(&mut wm, &[3, 4, 5]);
    drag(&mut wm, 2, Dir::Left, Dir::Right, &[17, 17]);
    drag(&mut wm, 1, Dir::Down, Dir::Up, &[17, 17]);
    drag(&mut wm, 3, Dir::Right, Dir::Right, &[9]);
    drag(&mut wm, 5, Dir::Up, Dir::Up, &[9]);
    drag(&mut wm, 5, Dir::Right, Dir::Right, &[1]);
    focus(&mut wm, 5);
    wm
}

const A: Rect = r(0, 0, 67, 33);
const B: Rect = r(67, 0, 33, 67);
const D: Rect = r(0, 33, 33, 67);
const E: Rect = r(33, 33, 34, 34);
const C: Rect = r(33, 67, 67, 33);

#[test]
fn new_windows_split_the_focused_tile_along_its_longer_side() {
    let mut wm = new_wm();
    add(&mut wm, &[1]);
    assert_eq!(placed(&wm), [(1, r(0, 0, 100, 100))]);
    add(&mut wm, &[2]);
    assert_eq!(placed(&wm), [(1, r(0, 0, 50, 100)), (2, r(50, 0, 50, 100))]);
    add(&mut wm, &[3, 4]);
    assert_eq!(
        placed(&wm),
        [(1, r(0, 0, 50, 100)), (2, r(50, 0, 50, 50)), (3, r(50, 50, 25, 50)), (4, r(75, 50, 25, 50))]
    );
    assert_eq!(wm.focused(), Some(WindowId(4)));
    focus(&mut wm, 1);
    add(&mut wm, &[5]);
    assert_eq!(placed(&wm)[0], (1, r(0, 0, 50, 50)));
    assert_eq!(placed(&wm)[4], (5, r(0, 50, 50, 50)));
}

#[test]
fn a_focused_tile_too_small_to_halve_leaves_the_split_to_the_largest_tile() {
    let mut wm = new_wm();
    add(&mut wm, &(1..=60).collect::<Vec<_>>());
    assert_covered(&wm, "sixty windows");
    let area = |r: &Rect| r.w * r.h;
    let smallest = placed(&wm).iter().map(|(_, r)| area(r)).min().unwrap();
    assert!(smallest > 0, "no tile collapsed to nothing");
}

#[test]
fn portrait_outputs_split_the_focused_tile_too() {
    let mut wm = new_wm();
    output(&mut wm, 60, 100);
    add(&mut wm, &[1, 2]);
    assert_eq!(placed(&wm), [(1, r(0, 0, 60, 50)), (2, r(0, 50, 60, 50))]);
    add(&mut wm, &[3, 4]);
    assert_eq!(
        placed(&wm),
        [(1, r(0, 0, 60, 50)), (2, r(0, 50, 30, 50)), (3, r(30, 50, 30, 25)), (4, r(30, 75, 30, 25))]
    );
}

#[test]
fn closing_a_window_gives_its_space_to_neighbours_that_exactly_cover_one_side() {
    let mut wm = grid();
    focus(&mut wm, 2);
    remove(&mut wm, 1);
    assert_eq!(placed(&wm), [(2, r(0, 0, 100, 50)), (3, r(50, 50, 50, 50)), (4, r(0, 50, 50, 50))]);
    remove(&mut wm, 2);
    assert_eq!(placed(&wm), [(3, r(50, 0, 50, 100)), (4, r(0, 0, 50, 100))]);
    remove(&mut wm, 3);
    assert_eq!(placed(&wm), [(4, r(0, 0, 100, 100))]);
    remove(&mut wm, 4);
    assert!(placed(&wm).is_empty());
    assert!(wm.tiles().is_empty());
    add(&mut wm, &[5]);
    assert_eq!(placed(&wm), [(5, r(0, 0, 100, 100))]);
}

#[test]
fn among_equal_takers_the_most_recently_focused_window_grows_and_takes_focus() {
    let mut wm = grid();
    focus(&mut wm, 3);
    focus(&mut wm, 4);
    remove(&mut wm, 4);
    assert_eq!(placed(&wm)[2], (3, r(0, 50, 100, 50)));
    assert_eq!(wm.focused(), Some(WindowId(3)));
    let mut wm = grid();
    remove(&mut wm, 4);
    assert_eq!(placed(&wm)[0], (1, r(0, 0, 50, 100)));
    assert_eq!(wm.focused(), Some(WindowId(1)));
}

#[test]
fn closing_a_window_right_after_opening_it_restores_the_layout() {
    let mut wm = grid();
    for id in [1, 2, 3, 4] {
        focus(&mut wm, id);
        let before = placed(&wm);
        add(&mut wm, &[9]);
        remove(&mut wm, 9);
        assert_eq!(placed(&wm), before, "opened from {id}");
        assert_eq!(wm.focused(), Some(WindowId(id)));
    }
}

#[test]
fn the_pinwheel_is_built_by_pushing_an_edge_through_a_window() {
    let wm = pinwheel();
    assert_eq!(placed(&wm), [(1, A), (2, B), (3, D), (4, E), (5, C)]);
}

#[test]
fn arrows_circle_the_pinwheel_and_the_inward_arrow_reaches_the_centre() {
    let mut wm = pinwheel();
    let moves = [
        (1, Dir::Right, 2),
        (2, Dir::Down, 5),
        (5, Dir::Left, 3),
        (3, Dir::Up, 1),
        (1, Dir::Down, 4),
        (2, Dir::Left, 4),
        (5, Dir::Up, 4),
        (3, Dir::Right, 4),
        (4, Dir::Up, 1),
        (4, Dir::Right, 2),
        (4, Dir::Down, 5),
        (4, Dir::Left, 3),
        (1, Dir::Up, 1),
        (1, Dir::Left, 1),
    ];
    for (from, dir, to) in moves {
        focus(&mut wm, from);
        wm.navigate(dir);
        assert_eq!(wm.focused(), Some(WindowId(to)), "{from} {dir:?}");
    }
}

#[test]
fn grid_navigation_moves_to_the_adjacent_tile() {
    let mut wm = grid();
    focus(&mut wm, 1);
    for (dir, to) in [(Dir::Right, 2), (Dir::Down, 3), (Dir::Left, 4), (Dir::Up, 1)] {
        wm.navigate(dir);
        assert_eq!(wm.focused(), Some(WindowId(to)), "{dir:?}");
    }
}

#[test]
fn moving_a_window_swaps_it_with_the_neighbour_and_keeps_the_layout() {
    let mut wm = pinwheel();
    focus(&mut wm, 1);
    wm.rearrange(Dir::Down, 10);
    assert_eq!(placed(&wm), [(1, E), (2, B), (3, D), (4, A), (5, C)]);
    assert_eq!(wm.focused(), Some(WindowId(1)));
}

#[test]
fn a_window_no_neighbour_can_replace_leaves_an_empty_tile_for_the_next_window() {
    let mut wm = pinwheel();
    remove(&mut wm, 4);
    assert_eq!(placed(&wm), [(1, A), (2, B), (3, D), (5, C)]);
    assert_eq!(wm.tiles().len(), 5);
    add(&mut wm, &[6]);
    assert_eq!(placed(&wm)[4], (6, E));
}

#[test]
fn an_empty_tile_can_be_focused_and_receives_the_next_window() {
    let mut wm = pinwheel();
    remove(&mut wm, 4);
    focus(&mut wm, 2);
    wm.navigate(Dir::Left);
    assert_eq!(wm.focused(), None);
    assert_eq!(arrangement(&wm).pointer, Some(E));
    wm.navigate(Dir::Up);
    assert_eq!(wm.focused(), Some(WindowId(1)));
    wm.navigate(Dir::Down);
    add(&mut wm, &[6]);
    assert_eq!(placed(&wm)[4], (6, E));
}

fn edge(wm: &mut TileWm, window: u64, dir: Dir) {
    focus(wm, window);
    wm.switch(dir);
}

fn line(wm: &mut TileWm, window: u64, side: Dir, along: Dir, to: Dir, steps: &[i32]) {
    edge(wm, window, side);
    wm.rearrange(along, 0);
    wm.rearrange(along, 0);
    for &px in steps {
        wm.rearrange(to, px);
    }
}

fn nine() -> TileWm {
    let mut wm = new_wm();
    output(&mut wm, 300, 100);
    add(&mut wm, &[1, 2, 3]);
    output(&mut wm, 100, 300);
    for column in [1, 2, 3] {
        focus(&mut wm, column);
        add(&mut wm, &[column + 3, column + 6]);
    }
    output(&mut wm, 100, 100);
    line(&mut wm, 1, Dir::Right, Dir::Down, Dir::Left, &[17, 17]);
    line(&mut wm, 2, Dir::Right, Dir::Down, Dir::Left, &[9]);
    line(&mut wm, 1, Dir::Down, Dir::Right, Dir::Up, &[17, 17]);
    line(&mut wm, 4, Dir::Down, Dir::Right, Dir::Up, &[9]);
    focus(&mut wm, 9);
    wm
}

#[test]
fn nine_windows_form_a_grid_of_thirds() {
    let wm = nine();
    let cut = [0, 33, 67, 100];
    let expected: Vec<(u64, Rect)> = (0..9)
        .map(|i| {
            let (x, y) = (i % 3, i / 3);
            (i as u64 + 1, r(cut[x], cut[y], cut[x + 1] - cut[x], cut[y + 1] - cut[y]))
        })
        .collect();
    assert_eq!(placed(&wm), expected);
}

#[test]
fn switching_selects_the_edge_on_that_side_and_moving_it_resizes_both_windows() {
    let mut wm = two();
    edge(&mut wm, 1, Dir::Right);
    assert!(wm.editing());
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 100)));
    wm.rearrange(Dir::Right, 10);
    assert_eq!(placed(&wm), [(1, r(0, 0, 60, 100)), (2, r(60, 0, 40, 100))]);
    assert_eq!(wm.selection(), Some(r(60, 0, 0, 100)));
    wm.rearrange(Dir::Left, 5);
    assert_eq!(placed(&wm), [(1, r(0, 0, 55, 100)), (2, r(55, 0, 45, 100))]);
    assert_eq!(wm.focused(), None, "the edge has the focus");
}

#[test]
fn switching_towards_the_output_border_selects_nothing() {
    let mut wm = two();
    edge(&mut wm, 1, Dir::Left);
    assert!(!wm.editing());
    wm.switch(Dir::Up);
    assert!(!wm.editing());
    let mut wm = new_wm();
    add(&mut wm, &[1]);
    wm.switch(Dir::Right);
    assert_eq!(wm.selection(), None);
    wm.rotate(true);
    wm.rearrange(Dir::Right, 10);
    assert_eq!(placed(&wm), [(1, r(0, 0, 100, 100))]);
}

#[test]
fn switching_back_prefers_the_window_you_came_from_on_that_side() {
    let mut wm = grid();
    edge(&mut wm, 3, Dir::Left);
    wm.rearrange(Dir::Up, 10);
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 100)));
    wm.switch(Dir::Right);
    assert!(!wm.editing());
    assert_eq!(wm.focused(), Some(WindowId(3)));
    edge(&mut wm, 3, Dir::Left);
    wm.switch(Dir::Left);
    assert!(!wm.editing());
    assert_eq!(wm.focused(), Some(WindowId(4)));
}

#[test]
fn in_a_grid_the_edge_moves_one_row_and_growing_it_moves_the_column() {
    let mut wm = grid();
    edge(&mut wm, 1, Dir::Right);
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 50)));
    wm.rearrange(Dir::Right, 10);
    assert_eq!(
        placed(&wm),
        [(1, r(0, 0, 60, 50)), (2, r(60, 0, 40, 50)), (3, r(50, 50, 50, 50)), (4, r(0, 50, 50, 50))]
    );
    wm.rearrange(Dir::Down, 10);
    assert_eq!(wm.selection(), Some(r(60, 0, 0, 50)), "the line ends where the bottom row continues");
    wm.rearrange(Dir::Left, 10);
    assert_eq!(placed(&wm), GRID);
    wm.rearrange(Dir::Down, 10);
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 100)));
    wm.rearrange(Dir::Right, 10);
    assert_eq!(
        placed(&wm),
        [(1, r(0, 0, 60, 50)), (2, r(60, 0, 40, 50)), (3, r(60, 50, 40, 50)), (4, r(0, 50, 60, 50))]
    );
}

#[test]
fn growing_and_shrinking_a_selection_works_like_a_text_selection() {
    let mut wm = nine();
    edge(&mut wm, 5, Dir::Left);
    assert_eq!(wm.selection(), Some(r(33, 33, 0, 34)));
    let steps = [
        (Dir::Down, r(33, 33, 0, 67)),
        (Dir::Up, r(33, 33, 0, 34)),
        (Dir::Up, r(33, 0, 0, 67)),
        (Dir::Up, r(33, 0, 0, 33)),
        (Dir::Up, r(33, 0, 0, 33)),
        (Dir::Down, r(33, 0, 0, 67)),
        (Dir::Down, r(33, 0, 0, 100)),
        (Dir::Down, r(33, 33, 0, 67)),
        (Dir::Down, r(33, 67, 0, 33)),
        (Dir::Down, r(33, 67, 0, 33)),
        (Dir::Up, r(33, 33, 0, 67)),
    ];
    for (dir, selected) in steps {
        wm.rearrange(dir, 10);
        assert_eq!(wm.selection(), Some(selected), "{dir:?}");
    }
}

#[test]
fn arrows_on_an_edge_walk_along_its_line_and_across_to_parallel_edges() {
    let mut wm = nine();
    edge(&mut wm, 5, Dir::Left);
    let steps = [
        (Dir::Down, r(33, 67, 0, 33)),
        (Dir::Down, r(33, 67, 0, 33)),
        (Dir::Right, r(67, 67, 0, 33)),
        (Dir::Right, r(67, 67, 0, 33)),
        (Dir::Up, r(67, 33, 0, 34)),
        (Dir::Left, r(33, 33, 0, 34)),
        (Dir::Left, r(33, 33, 0, 34)),
    ];
    for (dir, selected) in steps {
        wm.navigate(dir);
        assert_eq!(wm.selection(), Some(selected), "{dir:?}");
    }
    wm.switch(Dir::Right);
    assert_eq!(wm.focused(), Some(WindowId(5)), "back to the window it started from");
}

#[test]
fn rotating_turns_the_two_sides_a_quarter_at_a_time() {
    let mut wm = two();
    edge(&mut wm, 1, Dir::Right);
    wm.rearrange(Dir::Right, 10);
    let clockwise = [
        [(1, r(0, 0, 100, 60)), (2, r(0, 60, 100, 40))],
        [(1, r(40, 0, 60, 100)), (2, r(0, 0, 40, 100))],
        [(1, r(0, 40, 100, 60)), (2, r(0, 0, 100, 40))],
        [(1, r(0, 0, 60, 100)), (2, r(60, 0, 40, 100))],
    ];
    for (i, expected) in clockwise.iter().enumerate() {
        wm.rotate(true);
        assert_eq!(placed(&wm), *expected, "quarter {}", i + 1);
    }
    assert_eq!(wm.selection(), Some(r(60, 0, 0, 100)));
    for expected in clockwise.iter().rev().skip(1) {
        wm.rotate(false);
        assert_eq!(placed(&wm), *expected, "counterclockwise undoes clockwise");
    }
    assert_eq!(wm.selection(), Some(r(0, 60, 100, 0)));
}

#[test]
fn flipping_swaps_the_sides_across_the_edge() {
    let mut wm = new_wm();
    add(&mut wm, &[1, 2, 3]);
    edge(&mut wm, 1, Dir::Right);
    wm.rearrange(Dir::Right, 10);
    wm.flip();
    assert_eq!(placed(&wm), [(1, r(40, 0, 60, 100)), (2, r(0, 0, 40, 50)), (3, r(0, 50, 40, 50))]);
    assert_eq!(wm.selection(), Some(r(40, 0, 0, 100)));
    wm.flip();
    assert_eq!(placed(&wm), [(1, r(0, 0, 60, 100)), (2, r(60, 0, 40, 50)), (3, r(60, 50, 40, 50))]);
}

#[test]
fn rotating_a_grid_piece_stacks_just_that_row() {
    let mut wm = grid();
    edge(&mut wm, 1, Dir::Right);
    wm.rotate(true);
    assert_eq!(
        placed(&wm),
        [(1, r(0, 0, 100, 25)), (2, r(0, 25, 100, 25)), (3, r(50, 50, 50, 50)), (4, r(0, 50, 50, 50))]
    );
}

#[test]
fn rotating_keeps_each_side_arranged_as_it_was() {
    let mut wm = new_wm();
    add(&mut wm, &[1, 2, 3]);
    edge(&mut wm, 1, Dir::Right);
    wm.rotate(true);
    assert_eq!(placed(&wm), [(1, r(0, 0, 100, 50)), (2, r(0, 50, 100, 25)), (3, r(0, 75, 100, 25))]);
}

#[test]
fn rotating_an_edge_that_does_not_cut_a_rectangle_changes_nothing() {
    let mut wm = pinwheel();
    edge(&mut wm, 4, Dir::Left);
    assert_eq!(wm.selection(), Some(r(33, 33, 0, 34)));
    let before = placed(&wm);
    wm.rotate(true);
    wm.rotate(false);
    wm.flip();
    assert_eq!(placed(&wm), before);
    assert_eq!(wm.selection(), Some(r(33, 33, 0, 34)));
}

#[test]
fn edges_stop_at_the_minimum_tile_size() {
    let mut wm = two();
    edge(&mut wm, 1, Dir::Right);
    for _ in 0..3 {
        wm.rearrange(Dir::Right, 1000);
    }
    assert_eq!(placed(&wm), [(1, r(0, 0, 95, 100)), (2, r(95, 0, 5, 100))]);
    for _ in 0..5 {
        wm.rearrange(Dir::Left, 1000);
    }
    assert_eq!(placed(&wm), [(1, r(0, 0, 5, 100)), (2, r(5, 0, 95, 100))]);
}

#[test]
fn the_selected_edge_is_drawn_until_editing_ends() {
    let mut wm = two();
    let drawn = |wm: &TileWm| arrangement(wm).overlay.iter().any(|d| matches!(d, Deco::Fill(_, SELECTION)));
    edge(&mut wm, 1, Dir::Right);
    assert_eq!(arrangement(&wm).overlay, [Deco::Fill(r(48, 0, 4, 100), SELECTION)]);
    wm.switch(Dir::Left);
    assert!(!drawn(&wm));
    assert_eq!(wm.focused(), Some(WindowId(1)));
    edge(&mut wm, 1, Dir::Right);
    remove(&mut wm, 2);
    assert!(!wm.editing());
    assert!(!drawn(&wm));
    wm.rearrange(Dir::Right, 10);
    assert_eq!(placed(&wm), [(1, r(0, 0, 100, 100))]);
}

#[test]
fn focusing_another_window_or_opening_one_ends_editing() {
    let mut wm = two();
    edge(&mut wm, 1, Dir::Right);
    assert!(wm.pointer(Hit::Window(WindowId(2)), (75.0, 50.0), &mut Cx::default()));
    assert!(!wm.editing());
    edge(&mut wm, 2, Dir::Left);
    add(&mut wm, &[3]);
    assert!(!wm.editing());
    edge(&mut wm, 3, Dir::Up);
    wm.show(2);
    wm.show(1);
    assert!(!wm.editing());
}

#[test]
fn windows_move_between_workspaces_and_outputs() {
    let mut wm = new_wm();
    let a = Output { id: 1, full: r(0, 0, 100, 100), usable: r(0, 0, 100, 100), workspaces: vec![1] };
    let b = Output { id: 2, full: r(100, 0, 50, 100), usable: r(100, 0, 50, 100), workspaces: vec![6] };
    wm.outputs_changed(&[a.clone(), b]);
    add(&mut wm, &[1, 2]);
    wm.navigate(Dir::Right);
    assert_eq!(wm.focused(), None, "the empty output on the right");
    wm.navigate(Dir::Left);
    assert_eq!(wm.focused(), Some(WindowId(2)));
    wm.rearrange(Dir::Right, 10);
    assert_eq!(placed(&wm), [(1, r(0, 0, 100, 100)), (2, r(100, 0, 50, 100))]);
    assert_eq!(wm.focused(), Some(WindowId(2)));
    wm.rearrange(Dir::Left, 10);
    assert_eq!(placed(&wm), [(1, r(0, 0, 50, 100)), (2, r(50, 0, 50, 100))]);
    wm.move_to(3);
    assert_eq!(placed(&wm), [(1, r(0, 0, 100, 100))]);
    wm.show(3);
    assert_eq!(placed(&wm), [(2, r(0, 0, 100, 100))]);
    let names: Vec<String> = wm.workspaces().into_iter().map(|w| w.name).collect();
    assert_eq!(names, ["1", "3", "6"]);
    wm.outputs_changed(&[a]);
    assert_eq!(placed(&wm), [(2, r(0, 0, 100, 100))]);
}

#[test]
fn fullscreen_covers_the_output_and_ends_with_the_window() {
    let mut wm = two();
    wm.fullscreen(WindowId(1), true, None);
    assert_eq!(placed(&wm), [(1, r(0, 0, 100, 100))]);
    assert_eq!(wm.focused(), Some(WindowId(1)));
    remove(&mut wm, 1);
    assert_eq!(placed(&wm), [(2, r(0, 0, 100, 100))]);
    wm.toggle_fullscreen();
    assert!(arrangement(&wm).windows[0].fullscreen);
    wm.toggle_fullscreen();
    assert!(!arrangement(&wm).windows[0].fullscreen);
}

#[test]
fn arrows_leave_the_tiles_alone_while_a_window_is_fullscreen() {
    let mut wm = two();
    wm.toggle_fullscreen();
    wm.navigate(Dir::Left);
    wm.rearrange(Dir::Left, 10);
    wm.switch(Dir::Left);
    assert!(!wm.editing());
    wm.toggle_fullscreen();
    assert_eq!(wm.focused(), Some(WindowId(2)));
    assert_eq!(placed(&wm), [(1, r(0, 0, 50, 100)), (2, r(50, 0, 50, 100))]);
}

#[test]
fn activation_elsewhere_marks_urgent_until_focused() {
    let mut wm = two();
    wm.move_to(2);
    add(&mut wm, &[3]);
    wm.focus(WindowId(2), Cause::Activation);
    assert_eq!(wm.focused(), Some(WindowId(3)));
    assert!(wm.workspaces().iter().any(|w| w.name == "2" && w.urgent));
    wm.focus(WindowId(2), Cause::User);
    assert_eq!(wm.focused(), Some(WindowId(2)));
    assert!(wm.workspaces().iter().all(|w| !w.urgent));
}

#[test]
fn hovering_focuses_windows() {
    let mut wm = two();
    let mut cx = Cx::default();
    assert!(!wm.pointer(Hit::Window(WindowId(2)), (75.0, 50.0), &mut cx));
    assert!(wm.pointer(Hit::Window(WindowId(1)), (25.0, 50.0), &mut cx));
    assert_eq!(wm.focused(), Some(WindowId(1)));
}

fn fills(decos: &[Deco]) -> Vec<(Rect, Color)> {
    decos.iter().map(|Deco::Fill(rect, c)| (*rect, *c)).collect()
}

#[test]
fn nothing_is_drawn_between_tiles() {
    let mut wm = TileWm::new(Theme { border_width: 1, ..theme() }, LOGO);
    output(&mut wm, 100, 100);
    add(&mut wm, &[1, 2]);
    assert_eq!(placed(&wm), [(1, r(0, 0, 50, 100)), (2, r(50, 0, 50, 100))]);
    let a = arrangement(&wm);
    assert_eq!((a.decorations, a.overlay), (vec![], vec![]));
}

#[test]
fn holding_the_modifier_frames_the_focused_window_without_resizing_it() {
    let mut wm = TileWm::new(Theme { border_width: 1, ..theme() }, LOGO);
    output(&mut wm, 100, 100);
    add(&mut wm, &[1, 2]);
    let before = placed(&wm);
    assert!(!wm.modifiers(SHIFT), "other modifiers change nothing");
    assert_eq!(arrangement(&wm).overlay, []);
    assert!(wm.modifiers(LOGO | SHIFT));
    let a = arrangement(&wm);
    assert_eq!(placed(&wm), before);
    let frame = [r(50, 0, 50, 4), r(50, 96, 50, 4), r(50, 0, 4, 100), r(96, 0, 4, 100)].map(|r| (r, FOCUSED));
    assert_eq!(fills(&a.overlay), frame, "over window 2, inside its rectangle");
    assert!(!wm.modifiers(LOGO), "still held");
    wm.toggle_fullscreen();
    assert_eq!(fills(&arrangement(&wm).overlay)[0], (r(0, 0, 100, 4), FOCUSED), "over the fullscreen window");
    wm.toggle_fullscreen();
    wm.switch(Dir::Left);
    assert_eq!(fills(&arrangement(&wm).overlay), [(r(48, 0, 4, 100), SELECTION)], "an edge has the focus");
    wm.switch(Dir::Right);
    assert!(wm.modifiers(0));
    assert_eq!(arrangement(&wm).overlay, []);
}

#[test]
fn an_empty_focused_tile_is_framed_only_while_the_modifier_is_held() {
    let mut wm = pinwheel();
    remove(&mut wm, 4);
    focus(&mut wm, 2);
    wm.navigate(Dir::Left);
    assert_eq!(wm.focused(), None);
    assert_eq!(arrangement(&wm).decorations, []);
    wm.modifiers(LOGO);
    assert_eq!(fills(&arrangement(&wm).overlay)[0], (r(33, 33, 34, 4), FOCUSED));
}

#[test]
fn an_empty_workspace_is_framed_inside_the_bar_while_the_modifier_is_held() {
    let mut wm = new_wm();
    let usable = r(0, 10, 100, 90);
    wm.outputs_changed(&[Output { id: 1, full: r(0, 0, 100, 100), usable, workspaces: vec![1] }]);
    assert_eq!(arrangement(&wm).overlay, []);
    wm.modifiers(LOGO);
    let frame = edges(usable, 4).map(|r| (r, FOCUSED)).to_vec();
    assert_eq!(fills(&arrangement(&wm).overlay), frame, "around the usable area, leaving the bar out");
}

fn warps(wm: &TileWm) -> u64 {
    arrangement(wm).warps
}

#[test]
fn only_explicit_commands_warp_the_pointer() {
    let mut wm = new_wm();
    let a = Output { id: 1, full: r(0, 0, 100, 100), usable: r(0, 0, 100, 100), workspaces: vec![1] };
    let b = Output { id: 2, full: r(100, 0, 50, 100), usable: r(100, 0, 50, 100), workspaces: vec![6] };
    wm.outputs_changed(&[a, b]);
    let quiet: [&dyn Fn(&mut TileWm); 7] = [
        &|wm| add(wm, &[1, 2, 3]),
        &|wm| remove(wm, 3),
        &|wm| wm.focus(WindowId(1), Cause::Activation),
        &|wm| wm.toggle_fullscreen(),
        &|wm| wm.toggle_fullscreen(),
        &|wm| wm.activate_workspace("3"),
        &|wm| {
            wm.pointer(Hit::Window(WindowId(2)), (75.0, 50.0), &mut Cx::default());
            wm.pointer(Hit::Output(2), (125.0, 50.0), &mut Cx::default());
        },
    ];
    for f in quiet {
        let before = warps(&wm);
        f(&mut wm);
        assert_eq!(warps(&wm), before);
    }
    let commands: [&dyn Fn(&mut TileWm); 8] = [
        &|wm| wm.navigate(Dir::Left),
        &|wm| wm.rearrange(Dir::Right, 10),
        &|wm| wm.cycle_workspaces(true),
        &|wm| wm.show(1),
        &|wm| wm.move_to(4),
        &|wm| {
            wm.show(1);
            wm.navigate(Dir::Right);
            wm.navigate(Dir::Right);
        },
        &|wm| wm.warp_pointer(),
        &|wm| {
            wm.show(1);
            wm.switch(Dir::Left);
            wm.switch(Dir::Right);
        },
    ];
    for command in commands {
        let before = warps(&wm);
        command(&mut wm);
        assert!(warps(&wm) > before);
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as usize
    }
}

const DIRS: [Dir; 4] = [Dir::Left, Dir::Right, Dir::Up, Dir::Down];

fn assert_covered(wm: &TileWm, context: &str) {
    let tiles = wm.tiles();
    if tiles.is_empty() {
        return;
    }
    let area: i32 = tiles.iter().map(|t| t.0.w * t.0.h).sum();
    assert_eq!(area, 100 * 100, "{context}: {tiles:?}");
    for (i, a) in tiles.iter().enumerate() {
        for b in &tiles[i + 1..] {
            assert!(a.0.intersect(b.0).is_empty(), "{context}: {a:?} overlaps {b:?}");
        }
    }
}

fn focused_tile(wm: &TileWm) -> Rect {
    arrangement(wm).pointer.unwrap()
}

fn assert_reachable(wm: &mut TileWm, context: &str) {
    let tiles = wm.tiles();
    let Some(start) = tiles.iter().find_map(|t| t.1) else { return };
    let mut paths: Vec<(Rect, Vec<Dir>)> = vec![];
    focus(wm, start.0);
    let mut queue = vec![(focused_tile(wm), vec![])];
    while let Some((at, path)) = queue.pop() {
        if paths.iter().any(|p| p.0 == at) {
            continue;
        }
        paths.push((at, path.clone()));
        for dir in DIRS {
            focus(wm, start.0);
            path.iter().for_each(|&d| wm.navigate(d));
            wm.navigate(dir);
            let path = [path.clone(), vec![dir]].concat();
            queue.push((focused_tile(wm), path));
        }
    }
    for t in &tiles {
        assert!(paths.iter().any(|p| p.0 == t.0), "{context}: tile {t:?} unreachable from {start:?} in {tiles:?}");
    }
}

#[test]
fn random_edits_keep_the_output_exactly_covered_and_every_tile_reachable() {
    for seed in 0..300 {
        let mut rng = Rng(seed);
        let (mut wm, mut next, mut open) = match seed % 2 {
            0 => (pinwheel(), 6, vec![1, 2, 3, 4, 5]),
            _ => (new_wm(), 1, vec![]),
        };
        let mut log = vec![];
        for _ in 0..80 {
            let dir = DIRS[rng.next(4)];
            let op = rng.next(13);
            log.push((op, dir));
            match op {
                0..=2 => {
                    add(&mut wm, &[next]);
                    open.push(next);
                    next += 1;
                }
                3 if !open.is_empty() => remove(&mut wm, open.swap_remove(rng.next(open.len()))),
                4 if !open.is_empty() => focus(&mut wm, open[rng.next(open.len())]),
                5 | 8 => wm.navigate(dir),
                6 | 9 => wm.rearrange(dir, rng.next(60) as i32),
                7 => wm.switch(dir),
                10 => wm.rotate(rng.next(2) == 0),
                12 => wm.flip(),
                _ => {}
            }
            let context = format!("seed {seed} after {log:?}");
            assert_covered(&wm, &context);
            let mut shown: Vec<u64> = placed(&wm).iter().map(|p| p.0).collect();
            shown.sort();
            let mut expected = open.clone();
            expected.sort();
            assert_eq!(shown, expected, "{context}");
        }
        assert_reachable(&mut wm, &format!("seed {seed} after {log:?}"));
    }
}

/// The nine-tile grid on the left output (100x100) and a stack of two on the right one (50x100).
fn nine_and_stack() -> TileWm {
    let mut wm = nine();
    let a = Output { id: 1, full: r(0, 0, 100, 100), usable: r(0, 0, 100, 100), workspaces: vec![1] };
    let b = Output { id: 2, full: r(100, 0, 50, 100), usable: r(100, 0, 50, 100), workspaces: vec![6] };
    wm.outputs_changed(&[a, b]);
    wm.show(6);
    add(&mut wm, &[10, 11]);
    wm.show(1);
    wm
}

#[test]
fn walking_off_the_end_of_a_line_selects_the_line_it_ends_against_and_back() {
    let mut wm = new_wm();
    add(&mut wm, &[1, 2, 3]);
    assert_eq!(placed(&wm), [(1, r(0, 0, 50, 100)), (2, r(50, 0, 50, 50)), (3, r(50, 50, 50, 50))]);
    edge(&mut wm, 2, Dir::Down);
    assert_eq!(wm.selection(), Some(r(50, 50, 50, 0)));
    wm.navigate(Dir::Left);
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 100)), "the horizontal line ends against the vertical one");
    wm.navigate(Dir::Right);
    assert_eq!(wm.selection(), Some(r(50, 50, 50, 0)), "the opposite arrow goes back");
    wm.navigate(Dir::Left);
    wm.navigate(Dir::Up);
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 100)), "the top of the screen, no output beyond");
    wm.navigate(Dir::Right);
    assert_eq!(wm.selection(), Some(r(50, 50, 50, 0)), "across, back to where it came from");
}

#[test]
fn edges_continue_on_the_next_output_nearest_where_the_move_enters() {
    let mut wm = nine_and_stack();
    edge(&mut wm, 6, Dir::Left);
    assert_eq!(wm.selection(), Some(r(67, 33, 0, 34)));
    wm.navigate(Dir::Right);
    assert_eq!(wm.selection(), Some(r(100, 50, 50, 0)), "no vertical line there: the horizontal one");
    wm.navigate(Dir::Left);
    assert_eq!(wm.selection(), Some(r(67, 33, 0, 34)), "and back");
    wm.navigate(Dir::Up);
    wm.navigate(Dir::Right);
    assert_eq!(wm.selection(), Some(r(100, 50, 50, 0)));
    wm.show(1);
    assert!(!wm.editing(), "the workspace left behind is not editing anymore");
}

#[test]
fn switching_at_the_screen_border_selects_an_edge_on_the_next_output() {
    let mut wm = nine_and_stack();
    focus(&mut wm, 6);
    wm.switch(Dir::Right);
    assert_eq!(wm.selection(), Some(r(100, 50, 50, 0)));
    wm.switch(Dir::Up);
    assert!(!wm.editing());
    assert_eq!(wm.focused(), Some(WindowId(10)));
    focus(&mut wm, 6);
    wm.toggle_fullscreen();
    wm.switch(Dir::Down);
    assert!(!wm.editing(), "no output below");
    wm.switch(Dir::Right);
    assert_eq!(wm.selection(), Some(r(100, 50, 50, 0)), "fullscreen counts as the screen border");
    remove(&mut wm, 11);
    focus(&mut wm, 6);
    wm.switch(Dir::Right);
    assert!(!wm.editing(), "a single window has no edges");
}

#[test]
fn switching_along_an_edge_focuses_the_window_the_line_runs_into() {
    let mut wm = new_wm();
    add(&mut wm, &[1, 2, 3]);
    edge(&mut wm, 2, Dir::Down);
    wm.switch(Dir::Left);
    assert_eq!(wm.focused(), Some(WindowId(1)));
    assert!(!wm.editing());
    let mut wm = nine_and_stack();
    edge(&mut wm, 5, Dir::Right);
    wm.switch(Dir::Up);
    assert_eq!(wm.focused(), Some(WindowId(2)), "at a crossing, the tile on the side of the window");
    edge(&mut wm, 6, Dir::Down);
    assert_eq!(wm.selection(), Some(r(67, 67, 33, 0)));
    wm.switch(Dir::Right);
    assert!(!wm.editing());
    assert_eq!(wm.focused(), Some(WindowId(11)), "at the screen border, the next output");
}

#[test]
fn an_edge_takes_the_focus_and_the_pointer() {
    let mut wm = two();
    focus(&mut wm, 1);
    let before = warps(&wm);
    wm.switch(Dir::Right);
    let a = arrangement(&wm);
    assert_eq!((wm.focused(), a.focus), (None, None), "no window has the focus");
    assert_eq!(a.pointer, Some(r(50, 0, 0, 100)), "the pointer goes to the edge");
    assert!(a.warps > before);
    let edits: [fn(&mut TileWm); 3] = [|wm| wm.rearrange(Dir::Right, 10), |wm| wm.rotate(true), |wm| wm.flip()];
    for edit in edits {
        let before = warps(&wm);
        edit(&mut wm);
        assert!(warps(&wm) > before, "the pointer follows the edge");
        assert_eq!(arrangement(&wm).pointer, wm.selection());
    }
    assert!(
        wm.pointer(Hit::Window(WindowId(1)), (25.0, 50.0), &mut Cx::default()),
        "hovering a window takes the focus back"
    );
    assert!(!wm.editing());
    assert_eq!(wm.focused(), Some(WindowId(1)));
}

#[test]
fn focus_moves_to_the_nearest_window_on_the_next_output() {
    let mut wm = nine_and_stack();
    focus(&mut wm, 3);
    wm.navigate(Dir::Right);
    assert_eq!(wm.focused(), Some(WindowId(10)));
    focus(&mut wm, 9);
    wm.navigate(Dir::Right);
    assert_eq!(wm.focused(), Some(WindowId(11)));
    focus(&mut wm, 6);
    wm.navigate(Dir::Right);
    assert_eq!(wm.focused(), Some(WindowId(11)), "both are as near: the one focused last");
    focus(&mut wm, 10);
    focus(&mut wm, 6);
    wm.navigate(Dir::Right);
    assert_eq!(wm.focused(), Some(WindowId(10)));
    wm.navigate(Dir::Left);
    assert_eq!(wm.focused(), Some(WindowId(3)), "back from the top of the stack: the window beside it");
}

#[test]
fn a_segment_between_t_junctions_pushes_through_the_window_that_overhangs_it() {
    let mut wm = new_wm();
    add(&mut wm, &[1, 2, 3]);
    let start = placed(&wm);
    assert_eq!(start, [(1, r(0, 0, 50, 100)), (2, r(50, 0, 50, 50)), (3, r(50, 50, 50, 50))]);
    edge(&mut wm, 2, Dir::Left);
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 50)), "only the side of the window it came from");
    wm.rearrange(Dir::Right, 10);
    assert_eq!(placed(&wm), start, "the window on the flush side cannot be pushed into");
    wm.rearrange(Dir::Left, 10);
    assert_eq!(placed(&wm), [(1, r(0, 50, 50, 50)), (2, r(0, 0, 100, 50)), (3, r(50, 50, 50, 50))]);
    assert_eq!(wm.selection(), Some(r(50, 50, 0, 50)), "what is left of the line");
    edge(&mut wm, 1, Dir::Up);
    assert_eq!(wm.selection(), Some(r(0, 50, 50, 0)));
    wm.rearrange(Dir::Up, 10);
    assert_eq!(placed(&wm), start, "pushing the new segment back undoes it");
}

fn column_of_three() -> TileWm {
    let mut wm = new_wm();
    add(&mut wm, &[1, 2]);
    output(&mut wm, 100, 300);
    add(&mut wm, &[3]);
    add(&mut wm, &[4]);
    output(&mut wm, 100, 100);
    assert_eq!(
        placed(&wm),
        [(1, r(0, 0, 50, 100)), (2, r(50, 0, 50, 50)), (3, r(50, 50, 50, 25)), (4, r(50, 75, 50, 25))]
    );
    wm
}

#[test]
fn a_segment_that_cannot_move_either_way_is_never_selected_alone() {
    let mut wm = column_of_three();
    edge(&mut wm, 3, Dir::Left);
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 100)), "widened to the whole line");
    edge(&mut wm, 2, Dir::Left);
    wm.navigate(Dir::Down);
    assert_eq!(wm.selection(), Some(r(50, 75, 0, 25)), "walking along skips the middle segment");
    wm.navigate(Dir::Up);
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 50)));
    wm.rearrange(Dir::Down, 0);
    assert_eq!(wm.selection(), Some(r(50, 0, 0, 75)), "growing over the middle segment is fine");
    wm.rearrange(Dir::Left, 10);
    assert_eq!(
        placed(&wm),
        [(1, r(0, 75, 50, 25)), (2, r(0, 0, 100, 50)), (3, r(0, 50, 100, 25)), (4, r(50, 75, 50, 25))]
    );
}

#[test]
fn screenshot_areas_follow_the_focused_window_and_output() {
    let mut wm = two();
    let focused = arrangement(&wm).focus.map(|w| w.0);
    let rect = placed(&wm).into_iter().find(|p| Some(p.0) == focused).map(|p| p.1);
    assert_eq!(wm.focused_rect(), rect);
    let (full, usable) = wm.screen().unwrap();
    assert_eq!((full, usable), (r(0, 0, 100, 100), r(0, 0, 100, 100)));
    wm.toggle_fullscreen();
    assert_eq!(wm.focused_rect(), Some(full));
    wm.show(5);
    assert_eq!(wm.focused_rect(), None);
}

fn add_dialog(wm: &mut TileWm, id: u64, parent: u64, modal: bool) {
    wm.window_added(WindowId(id), &WindowInfo { parent: Some(WindowId(parent)), modal, ..Default::default() });
}

#[test]
fn a_dialog_splits_its_parents_tile_and_leaves_other_windows_alone() {
    let mut wm = two();
    assert_eq!(wm.focused(), Some(WindowId(2)));
    let right = placed(&wm)[1];
    add_dialog(&mut wm, 3, 1, false);
    let placed = placed(&wm);
    assert_eq!(placed[1], right);
    assert!(placed[0].1.union(placed[2].1) == r(0, 0, 50, 100), "{placed:?}");
    assert_eq!(wm.focused(), Some(WindowId(3)));
}

#[test]
fn a_modal_dialog_takes_the_focus_from_its_parent_and_returns_it_when_closed() {
    let mut wm = two();
    add_dialog(&mut wm, 3, 1, true);
    focus(&mut wm, 2);
    focus(&mut wm, 1);
    assert_eq!(wm.focused(), Some(WindowId(3)));
    wm.navigate(Dir::Right);
    wm.navigate(Dir::Left);
    assert_ne!(wm.focused(), Some(WindowId(1)), "navigating onto the parent lands on its dialog");
    focus(&mut wm, 3);
    remove(&mut wm, 3);
    assert_eq!(wm.focused(), Some(WindowId(1)));
}

#[test]
fn a_dialog_that_becomes_modal_takes_the_focus_from_its_focused_parent() {
    let mut wm = two();
    add_dialog(&mut wm, 3, 1, false);
    focus(&mut wm, 1);
    assert_eq!(wm.focused(), Some(WindowId(1)));
    wm.window_changed(WindowId(3), &WindowInfo { parent: Some(WindowId(1)), modal: true, ..Default::default() });
    assert_eq!(wm.focused(), Some(WindowId(3)));
}

#[test]
fn the_bell_marks_an_unfocused_window_urgent() {
    let mut wm = two();
    wm.bell(WindowId(2));
    assert!(wm.workspaces().iter().all(|w| !w.urgent), "the focused window rang");
    wm.move_to(3);
    wm.bell(WindowId(2));
    assert!(wm.workspaces().iter().any(|w| w.name == "3" && w.urgent));
}

const BTN: u32 = 0x110;

fn wide(ids: &[u64]) -> TileWm {
    let mut wm = TileWm::new(theme(), LOGO);
    output(&mut wm, 1000, 600);
    add(&mut wm, ids);
    wm
}

fn wide_grid() -> TileWm {
    let mut wm = wide(&[1, 2, 3]);
    focus(&mut wm, 1);
    add(&mut wm, &[4]);
    wm
}

fn hit_at(wm: &TileWm, (x, y): (f64, f64)) -> Hit {
    let window = arrangement(wm).windows.iter().find(|p| p.rect.contains(x, y)).map(|p| p.window);
    window.map_or(Hit::Output(if x >= 1000.0 { 2 } else { 1 }), Hit::Window)
}

fn hover(wm: &mut TileWm, at: (f64, f64)) -> bool {
    wm.pointer(hit_at(wm, at), at, &mut Cx::default())
}

fn mouse(wm: &mut TileWm, at: (f64, f64), pressed: bool) -> Vec<Request> {
    let mut cx = Cx::default();
    wm.button(hit_at(wm, at), at, BTN, pressed, &mut cx);
    cx.requests
}

fn drag_mouse(wm: &mut TileWm, from: (f64, f64), to: (f64, f64)) {
    hover(wm, from);
    mouse(wm, from, true);
    hover(wm, to);
    mouse(wm, to, false);
}

fn picked(requests: Vec<Request>) -> Vec<Option<Picked>> {
    requests.into_iter().filter_map(|r| if let Request::Pick(p) = r { Some(p) } else { None }).collect()
}

#[test]
fn holding_the_modifier_near_a_separator_selects_that_edge() {
    let mut wm = wide(&[1, 2]);
    assert!(!hover(&mut wm, (503.0, 300.0)));
    assert!(!wm.editing(), "without the modifier the pointer only focuses windows");
    wm.modifiers(LOGO);
    assert!(hover(&mut wm, (495.0, 300.0)));
    assert_eq!(wm.selection(), Some(r(500, 0, 0, 600)));
    assert_eq!(wm.focused(), None);
    assert_eq!(arrangement(&wm).cursor, Some("col-resize"));
    assert!(!hover(&mut wm, (505.0, 310.0)), "moving along the edge keeps it");
    assert!(hover(&mut wm, (300.0, 300.0)));
    assert_eq!((wm.editing(), wm.focused()), (false, Some(WindowId(1))), "away from it the window under the pointer");
    assert_eq!(arrangement(&wm).cursor, None);
    hover(&mut wm, (503.0, 300.0));
    assert!(wm.editing());
    assert!(wm.modifiers(0));
    assert_eq!((wm.editing(), wm.focused()), (false, Some(WindowId(1))), "releasing the modifier ends the hover");
}

#[test]
fn a_hovered_edge_can_be_moved_with_the_keyboard() {
    let mut wm = wide(&[1, 2]);
    wm.modifiers(LOGO);
    hover(&mut wm, (498.0, 300.0));
    wm.rearrange(Dir::Right, 100);
    assert_eq!(placed(&wm), [(1, r(0, 0, 600, 600)), (2, r(600, 0, 400, 600))]);
    assert!(!hover(&mut wm, (600.0, 300.0)), "the pointer on the moved edge keeps it");
}

#[test]
fn dragging_an_edge_previews_it_and_moves_it_on_release() {
    let mut wm = wide(&[1, 2]);
    wm.modifiers(LOGO);
    hover(&mut wm, (502.0, 300.0));
    assert_eq!(mouse(&mut wm, (502.0, 300.0), true).len(), 0);
    hover(&mut wm, (702.0, 300.0));
    let a = arrangement(&wm);
    assert_eq!(placed(&wm), [(1, r(0, 0, 500, 600)), (2, r(500, 0, 500, 600))], "nothing moves before the release");
    assert_eq!(fills(&a.overlay), [(r(698, 0, 4, 600), SELECTION)], "the edge is drawn where it will go");
    assert_eq!(a.cursor, Some("col-resize"));
    wm.modifiers(0);
    assert!(arrangement(&wm).pointer_held, "the drag keeps the pointer after the modifier is released");
    mouse(&mut wm, (702.0, 300.0), false);
    assert_eq!(placed(&wm), [(1, r(0, 0, 700, 600)), (2, r(700, 0, 300, 600))]);
    let a = arrangement(&wm);
    assert!(!a.pointer_held);
    assert!(!wm.editing());
}

#[test]
fn a_dragged_edge_snaps_to_halves_thirds_and_aligned_lines() {
    let mut wm = wide(&[1, 2]);
    wm.modifiers(LOGO);
    drag_mouse(&mut wm, (500.0, 300.0), (656.0, 300.0));
    assert_eq!(placed(&wm)[0].1.w, 667, "two thirds");
    drag_mouse(&mut wm, (667.0, 300.0), (510.0, 300.0));
    assert_eq!(placed(&wm)[0].1.w, 500, "a half");
    drag_mouse(&mut wm, (500.0, 300.0), (580.0, 300.0));
    assert_eq!(placed(&wm)[0].1.w, 580, "free between the snaps");
    let mut wm = wide_grid();
    wm.modifiers(LOGO);
    drag_mouse(&mut wm, (500.0, 150.0), (620.0, 150.0));
    drag_mouse(&mut wm, (500.0, 450.0), (610.0, 450.0));
    let p = placed(&wm);
    assert_eq!((p[0].1.w, p[3].1.w), (620, 620), "the lower edge lines up with the upper one");
}

#[test]
fn modifier_shift_drag_moves_the_whole_line() {
    let mut wm = wide_grid();
    wm.modifiers(LOGO | SHIFT);
    drag_mouse(&mut wm, (500.0, 150.0), (700.0, 150.0));
    let p = placed(&wm);
    assert_eq!((p[0].1, p[3].1), (r(0, 0, 700, 300), r(0, 300, 700, 300)));
}

#[test]
fn keyboard_resizing_stops_at_halves_and_thirds() {
    let mut wm = two();
    focus(&mut wm, 1);
    wm.switch(Dir::Right);
    let mut widths = vec![];
    for dir in [Dir::Right, Dir::Right, Dir::Right, Dir::Left, Dir::Left, Dir::Left] {
        wm.rearrange(dir, 10);
        widths.push(placed(&wm)[0].1.w);
    }
    assert_eq!(widths, [60, 67, 77, 67, 57, 50]);
}

#[test]
fn dragging_a_window_onto_another_swaps_them() {
    let mut wm = wide(&[1, 2]);
    wm.modifiers(LOGO);
    hover(&mut wm, (250.0, 300.0));
    mouse(&mut wm, (250.0, 300.0), true);
    hover(&mut wm, (750.0, 300.0));
    let a = arrangement(&wm);
    assert_eq!(a.cursor, Some("grabbing"));
    assert!(fills(&a.overlay).contains(&(r(500, 0, 500, 4), SELECTION)), "the target is framed");
    assert_eq!(wm.focused(), Some(WindowId(1)), "the dragged window keeps the focus");
    mouse(&mut wm, (750.0, 300.0), false);
    assert_eq!(placed(&wm), [(1, r(500, 0, 500, 600)), (2, r(0, 0, 500, 600))]);
    assert_eq!(wm.focused(), Some(WindowId(1)));
}

#[test]
fn dropping_a_window_on_another_output_moves_it_there() {
    let mut wm = wide(&[]);
    let a = Output { id: 1, full: r(0, 0, 1000, 600), usable: r(0, 0, 1000, 600), workspaces: vec![1] };
    let b = Output { id: 2, full: r(1000, 0, 500, 600), usable: r(1000, 0, 500, 600), workspaces: vec![6] };
    wm.outputs_changed(&[a, b]);
    add(&mut wm, &[1, 2]);
    wm.modifiers(LOGO);
    drag_mouse(&mut wm, (250.0, 300.0), (1250.0, 300.0));
    assert_eq!(placed(&wm), [(1, r(1000, 0, 500, 600)), (2, r(0, 0, 1000, 600))]);
    assert_eq!(wm.focused(), Some(WindowId(1)));
}

#[test]
fn dragging_in_the_picker_picks_a_region() {
    let mut wm = wide(&[1, 2]);
    wm.pick(Some(Pick::Source { region: true }));
    assert!(arrangement(&wm).pointer_held, "the picker has the pointer");
    assert_eq!(arrangement(&wm).cursor, Some("crosshair"));
    hover(&mut wm, (100.0, 100.0));
    assert_eq!(picked(mouse(&mut wm, (100.0, 100.0), true)), []);
    hover(&mut wm, (300.0, 250.0));
    let frame = edges(r(100, 100, 200, 150), 2).map(|r| (r, SELECTION)).to_vec();
    assert_eq!(fills(&arrangement(&wm).overlay), frame, "only the region is framed");
    assert_eq!(picked(mouse(&mut wm, (300.0, 250.0), false)), [Some(Picked::Region(r(100, 100, 200, 150)))]);
}

#[test]
fn a_click_in_the_picker_still_picks_the_window() {
    let mut wm = wide(&[1, 2]);
    wm.pick(Some(Pick::Source { region: true }));
    hover(&mut wm, (750.0, 300.0));
    assert_eq!(picked(mouse(&mut wm, (750.0, 300.0), true)), []);
    hover(&mut wm, (752.0, 301.0));
    assert_eq!(picked(mouse(&mut wm, (752.0, 301.0), false)), [Some(Picked::Window(WindowId(2)))]);
    wm.pick(Some(Pick::Source { region: false }));
    assert_eq!(picked(mouse(&mut wm, (250.0, 300.0), true)), [Some(Picked::Window(WindowId(1)))], "on press");
}
