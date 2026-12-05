use getaway_tests::*;

const KEY_B: u32 = 48;

fn bound() -> Options {
    Options {
        bindings: |b| {
            b.bind(0, wm::key::a, |_, _| {}).inhibitable();
            b.bind(0, wm::key::b, |_, _| {});
        },
        ..Default::default()
    }
}

struct App {
    c: Client,
    g: Globals,
    seat: Seat,
    w: Window,
}

impl App {
    fn new(comp: &Compositor) -> App {
        let mut c = comp.connect();
        let g = Globals::new(&mut c);
        let seat = Seat::new(&mut c);
        let w = Window::new(&mut c, &g, 0xff336699);
        App { c, g, seat, w }
    }

    fn keys(&self, from: usize) -> Vec<(u32, u32)> {
        let keys = self.c.since(from).iter().filter(|e| e.is(self.seat.keyboard, "key"));
        keys.map(|e| (e.uint(2), e.uint(3))).collect()
    }

    fn inhibit(&mut self) -> Id {
        let manager = self.c.bind("zwp_keyboard_shortcuts_inhibit_manager_v1", 1);
        let inhibitor = self.c.send(manager, "inhibit_shortcuts", args![self.w.surface, self.seat.seat]);
        self.c.ok();
        inhibitor
    }
}

fn tap(comp: &Compositor, app: &mut App, key: u32) -> Vec<(u32, u32)> {
    let mark = app.c.mark();
    comp.tap_key(key);
    app.c.ok();
    app.keys(mark)
}

#[test]
fn bindings_swallow_keys_without_an_inhibitor() {
    let comp = Compositor::with(bound());
    let mut a = App::new(&comp);
    assert_eq!(tap(&comp, &mut a, KEY_A), []);
    assert_eq!(tap(&comp, &mut a, KEY_B), []);
}

#[test]
fn focused_inhibitor_is_active_and_receives_bound_keys() {
    let comp = Compositor::with(bound());
    let mut a = App::new(&comp);
    let inhibitor = a.inhibit();
    assert_eq!(a.c.count(inhibitor, "active"), 1);
    assert_eq!(tap(&comp, &mut a, KEY_A), [(KEY_A, 1), (KEY_A, 0)]);
    assert_eq!(tap(&comp, &mut a, KEY_B), [], "bindings not marked inhibitable keep working");
}

#[test]
fn inhibitor_follows_keyboard_focus() {
    let comp = Compositor::with(bound());
    let mut a = App::new(&comp);
    let inhibitor = a.inhibit();
    let mut b = App::new(&comp);
    b.c.ok();
    a.c.ok();
    assert_eq!(a.seat.keyboard_focus(&a.c), None);
    assert_eq!(a.c.count(inhibitor, "inactive"), 1);
    assert_eq!(tap(&comp, &mut b, KEY_A), [], "the unfocused inhibitor must not disable bindings");
    comp.click(1, (100.0, 300.0));
    a.c.ok();
    assert_eq!(a.seat.keyboard_focus(&a.c), Some(a.w.surface));
    assert_eq!(a.c.count(inhibitor, "active"), 2);
    assert_eq!(tap(&comp, &mut a, KEY_A), [(KEY_A, 1), (KEY_A, 0)]);
}

#[test]
fn destroying_the_inhibitor_restores_bindings() {
    let comp = Compositor::with(bound());
    let mut a = App::new(&comp);
    let inhibitor = a.inhibit();
    a.c.send(inhibitor, "destroy", args![]);
    a.c.ok();
    assert_eq!(tap(&comp, &mut a, KEY_A), []);
}

#[test]
fn a_second_inhibitor_for_a_surface_is_already_inhibited() {
    let comp = Compositor::with(bound());
    let mut a = App::new(&comp);
    let manager = a.c.bind("zwp_keyboard_shortcuts_inhibit_manager_v1", 1);
    a.c.send(manager, "inhibit_shortcuts", args![a.w.surface, a.seat.seat]);
    a.c.send(manager, "inhibit_shortcuts", args![a.w.surface, a.seat.seat]);
    a.c.expect_error(manager, "zwp_keyboard_shortcuts_inhibit_manager_v1", "error.already_inhibited");
    comp.alive_and_serving();
}

#[test]
fn inhibitor_is_inactive_while_locked() {
    let comp = Compositor::with(bound());
    let mut a = App::new(&comp);
    let inhibitor = a.inhibit();
    let mut locker = comp.connect();
    let manager = locker.bind("ext_session_lock_manager_v1", 1);
    let lock = locker.send(manager, "lock", args![]);
    locker.wait(|e| e.is(lock, "locked"));
    a.c.ok();
    assert_eq!(a.c.count(inhibitor, "inactive"), 1);
    locker.send(lock, "unlock_and_destroy", args![]);
    locker.ok();
    a.c.ok();
    assert_eq!(a.c.count(inhibitor, "active"), 2);
}

#[test]
fn inhibitor_of_a_dead_client_leaves_bindings_working() {
    let comp = Compositor::with(bound());
    let mut a = App::new(&comp);
    a.inhibit();
    drop(a);
    let mut b = App::new(&comp);
    assert_eq!(tap(&comp, &mut b, KEY_A), []);
}

fn exporter(c: &mut Client) -> Id {
    c.bind("zxdg_exporter_v2", 1)
}

fn export(c: &mut Client, surface: Id) -> (Id, String) {
    let e = exporter(c);
    let exported = c.send(e, "export_toplevel", args![surface]);
    let handle = c.wait(|e| e.is(exported, "handle")).str(0).unwrap().to_owned();
    (exported, handle)
}

fn import(c: &mut Client, handle: &str) -> Id {
    let importer = c.bind("zxdg_importer_v2", 1);
    c.send(importer, "import_toplevel", args![handle])
}

#[test]
fn exported_handles_are_random_and_unique() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let (_, first) = export(&mut a.c, a.w.surface);
    let (_, second) = export(&mut a.c, a.w.surface);
    assert_eq!(first.len(), 32);
    assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(first, second);
}

#[test]
fn exporting_a_non_toplevel_is_invalid_surface() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let plain = a.g.surface(&mut a.c);
    let e = exporter(&mut a.c);
    a.c.send(e, "export_toplevel", args![plain]);
    a.c.expect_error(e, "zxdg_exporter_v2", "error.invalid_surface");
    comp.alive_and_serving();
}

#[test]
fn importing_an_unknown_handle_is_destroyed() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let imported = import(&mut a.c, "0123456789abcdef0123456789abcdef");
    a.c.ok();
    assert_eq!(a.c.count(imported, "destroyed"), 1);
    a.c.send(imported, "set_parent_of", args![a.w.surface]);
    a.c.ok();
}

#[test]
fn imports_from_another_client_parent_its_toplevel() {
    let comp = Compositor::new();
    let mut parent = App::new(&comp);
    let mut child = App::new(&comp);
    let (_, handle) = export(&mut parent.c, parent.w.surface);
    let imported = import(&mut child.c, &handle);
    child.c.send(imported, "set_parent_of", args![child.w.surface]);
    child.c.ok();
    assert_eq!(child.c.count(imported, "destroyed"), 0);
    let (_, back) = export(&mut child.c, child.w.surface);
    let reverse = import(&mut parent.c, &back);
    parent.c.send(reverse, "set_parent_of", args![parent.w.surface]);
    parent.c.ok();
    assert!(parent.c.error.is_none(), "a loop through foreign parents is refused silently, not an error");
}

#[test]
fn set_parent_of_cannot_create_a_loop_through_xdg_toplevel_parents() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let w2 = Window::new(&mut a.c, &a.g, 0xff00ff00);
    a.c.send(w2.toplevel, "set_parent", args![a.w.toplevel]);
    a.c.ok();
    let (_, handle) = export(&mut a.c, w2.surface);
    let imported = import(&mut a.c, &handle);
    a.c.send(imported, "set_parent_of", args![a.w.surface]);
    a.c.ok();
    a.c.send(a.w.toplevel, "set_parent", args![w2.toplevel]);
    a.c.expect_error(a.w.toplevel, "xdg_toplevel", "error.invalid_parent");
}

#[test]
fn the_imported_parent_is_visible_to_xdg_toplevel_loop_checks() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let child = Window::new(&mut a.c, &a.g, 0xff00ff00);
    let (_, handle) = export(&mut a.c, a.w.surface);
    let imported = import(&mut a.c, &handle);
    a.c.send(imported, "set_parent_of", args![child.surface]);
    a.c.ok();
    a.c.send(a.w.toplevel, "set_parent", args![child.toplevel]);
    a.c.expect_error(a.w.toplevel, "xdg_toplevel", "error.invalid_parent");
}

#[test]
fn revoking_the_export_destroys_imports_and_drops_the_parent() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let child = Window::new(&mut a.c, &a.g, 0xff00ff00);
    let (exported, handle) = export(&mut a.c, a.w.surface);
    let mut b = comp.connect();
    let watcher = import(&mut b, &handle);
    b.ok();
    let imported = import(&mut a.c, &handle);
    a.c.send(imported, "set_parent_of", args![child.surface]);
    a.c.send(exported, "destroy", args![]);
    a.c.ok();
    b.ok();
    assert_eq!(a.c.count(imported, "destroyed"), 1);
    assert_eq!(b.count(watcher, "destroyed"), 1);
    a.c.send(a.w.toplevel, "set_parent", args![child.toplevel]);
    a.c.ok();
}

#[test]
fn destroying_the_import_drops_the_parent() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let child = Window::new(&mut a.c, &a.g, 0xff00ff00);
    let (_, handle) = export(&mut a.c, a.w.surface);
    let imported = import(&mut a.c, &handle);
    a.c.send(imported, "set_parent_of", args![child.surface]);
    a.c.send(imported, "destroy", args![]);
    a.c.ok();
    a.c.send(a.w.toplevel, "set_parent", args![child.toplevel]);
    a.c.ok();
}

#[test]
fn closing_the_exported_toplevel_or_its_client_destroys_imports() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let other = Window::new(&mut a.c, &a.g, 0xff00ff00);
    let (_, first) = export(&mut a.c, other.surface);
    let (_, second) = export(&mut a.c, a.w.surface);
    let mut b = comp.connect();
    let one = import(&mut b, &first);
    let two = import(&mut b, &second);
    b.ok();
    a.c.send(other.toplevel, "destroy", args![]);
    a.c.ok();
    b.ok();
    assert_eq!(b.count(one, "destroyed"), 1);
    assert_eq!(b.count(two, "destroyed"), 0);
    drop(a);
    b.wait(|e| e.is(two, "destroyed"));
    let again = import(&mut b, &second);
    b.ok();
    assert_eq!(b.count(again, "destroyed"), 1, "a revoked handle stays invalid");
    comp.alive_and_serving();
}

#[test]
fn set_parent_of_a_non_toplevel_is_invalid_surface() {
    let comp = Compositor::new();
    let mut a = App::new(&comp);
    let (_, handle) = export(&mut a.c, a.w.surface);
    let imported = import(&mut a.c, &handle);
    let plain = a.g.surface(&mut a.c);
    a.c.send(imported, "set_parent_of", args![plain]);
    a.c.expect_error(imported, "zxdg_imported_v2", "error.invalid_surface");
    comp.alive_and_serving();
}

#[test]
fn shortcuts_inhibit_is_privileged_and_xdg_foreign_is_not() {
    let comp = Compositor::with(Options { caps: |_| 0, ..Default::default() });
    let mut c = comp.connect();
    assert!(c.global("zwp_keyboard_shortcuts_inhibit_manager_v1").is_none());
    for global in ["zxdg_exporter_v2", "zxdg_importer_v2"] {
        assert!(c.global(global).is_some(), "{global} must be available to every client");
    }
    let name = Compositor::with(Options { caps: |_| server::caps::SHORTCUTS_INHIBIT, ..Default::default() })
        .connect()
        .global("zwp_keyboard_shortcuts_inhibit_manager_v1")
        .expect("advertised with the capability")
        .0;
    let registry = c.registry;
    let bind = vec![Value::Uint(name), Value::Bind("zwp_keyboard_shortcuts_inhibit_manager_v1".into(), 1, Id(5000))];
    c.request(registry, "bind", bind);
    c.expect_error(registry, "wl_display", "error.invalid_object");
    comp.alive_and_serving();
}

#[test]
fn bindings_marked_inhibitable_are_the_only_ones_an_inhibitor_receives() {
    let comp = Compositor::with(Options {
        bindings: |b| {
            b.bind(0, wm::key::a, |_, _| {}).inhibitable();
            b.bind(0, wm::key::b, |_, _| {});
            b.always(0, wm::key::c, |_, _| {});
        },
        caps: |_| server::caps::SHORTCUTS_INHIBIT,
        ..Default::default()
    });
    let mut a = App::new(&comp);
    a.inhibit();
    assert_eq!(tap(&comp, &mut a, KEY_A), [(KEY_A, 1), (KEY_A, 0)]);
    assert_eq!(tap(&comp, &mut a, KEY_B), []);
    assert_eq!(tap(&comp, &mut a, 46), [], "always-bindings are not inhibitable unless marked");
}
