use wm::*;

struct Nothing;

impl WindowManager for Nothing {
    fn outputs_changed(&mut self, _: &[Output]) {}
    fn window_added(&mut self, _: WindowId, _: &WindowInfo) {}
    fn window_removed(&mut self, _: WindowId) {}
    fn focus(&mut self, _: WindowId, _: Cause) {}
    fn arrange(&self, _: &mut Arrangement) {}
}

#[test]
fn only_always_bindings_fire_while_locked() {
    let mut b = Bindings::default();
    b.bind(0, key::Delete, |_, cx| cx.quit());
    b.always(0, key::Prior, |_, cx| cx.step_vt(-1));
    let mut shell = Shell::new(Nothing, b);
    let mut cx = Cx::default();
    assert_eq!(shell.key(0, key::Delete, Restrict::Locked, &mut cx), None);
    assert_eq!(shell.key(0, key::Prior, Restrict::Locked, &mut cx), Some(false));
    assert_eq!(shell.key(0, key::Delete, Restrict::None, &mut cx), Some(false));
    assert!(matches!(cx.requests[..], [Request::StepVt(-1), Request::Quit]));
}

#[test]
fn always_bindings_fire_in_modes() {
    let mut b = Bindings::default();
    b.always(CTRL, key::F1, |_, cx| cx.switch_vt(1));
    b.bind(0, key::Delete, |_, cx| cx.quit());
    b.bind(0, key::r, |_, cx| cx.enter_mode("resize"));
    b.mode("resize").bind(0, key::Escape, |_, cx| cx.exit_mode());
    let mut shell = Shell::new(Nothing, b);
    let mut cx = Cx::default();
    shell.key(0, key::r, Restrict::None, &mut cx);
    assert_eq!(shell.key(0, key::Delete, Restrict::None, &mut cx), None);
    assert_eq!(shell.key(CTRL, key::F1, Restrict::Locked, &mut cx), Some(false));
    assert_eq!(shell.key(0, key::Escape, Restrict::Locked, &mut cx), None);
    assert!(matches!(cx.requests[..], [Request::SwitchVt(1)]));
}

#[test]
fn inhibited_shortcuts_only_skip_bindings_marked_inhibitable() {
    let mut b = Bindings::default();
    b.bind(LOGO, key::Tab, |_, cx| cx.quit());
    b.bind(LOGO, key::q, |_, cx| cx.quit()).inhibitable();
    b.always(CTRL | ALT, key::F1, |_, cx| cx.switch_vt(1)).inhibitable();
    b.bind(0, key::r, |_, cx| cx.enter_mode("resize"));
    b.mode("resize").bind(0, key::Escape, |_, cx| cx.exit_mode()).inhibitable();
    let mut shell = Shell::new(Nothing, b);
    let mut cx = Cx::default();
    assert_eq!(shell.key(LOGO, key::Tab, Restrict::Inhibited, &mut cx), Some(false), "not inhibitable");
    assert_eq!(shell.key(LOGO, key::q, Restrict::Inhibited, &mut cx), None);
    assert_eq!(shell.key(CTRL | ALT, key::F1, Restrict::Inhibited, &mut cx), None);
    assert_eq!(shell.key(CTRL | ALT, key::F1, Restrict::Locked, &mut cx), Some(false), "locking ignores inhibitable");
    assert_eq!(shell.key(LOGO, key::q, Restrict::None, &mut cx), Some(false));
    shell.key(0, key::r, Restrict::None, &mut cx);
    assert_eq!(shell.key(0, key::Escape, Restrict::Inhibited, &mut cx), None, "mode bindings honour the toggle");
    assert_eq!(shell.key(CTRL | ALT, key::F1, Restrict::Inhibited, &mut cx), None, "so do base fallbacks in modes");
    assert_eq!(shell.key(0, key::Escape, Restrict::None, &mut cx), Some(false));
}
