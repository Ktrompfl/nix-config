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
    b.bind(0, key::DELETE, |_, cx| cx.quit());
    b.always(0, key::PAGE_UP, |_, cx| cx.step_vt(-1));
    let mut shell = Shell::new(Nothing, b);
    let mut cx = Cx::default();
    assert_eq!(shell.key(0, key::DELETE, Restrict::Locked, &mut cx), None);
    assert_eq!(shell.key(0, key::PAGE_UP, Restrict::Locked, &mut cx), Some(false));
    assert_eq!(shell.key(0, key::DELETE, Restrict::None, &mut cx), Some(false));
    assert!(matches!(cx.requests[..], [Request::StepVt(-1), Request::Quit]));
}

#[test]
fn always_bindings_fire_in_modes() {
    let mut b = Bindings::default();
    b.always(CTRL, key::FN[0], |_, cx| cx.switch_vt(1));
    b.bind(0, key::DELETE, |_, cx| cx.quit());
    b.bind(0, key::R, |_, cx| cx.enter_mode("resize"));
    b.mode("resize").bind(0, key::ESC, |_, cx| cx.exit_mode());
    let mut shell = Shell::new(Nothing, b);
    let mut cx = Cx::default();
    shell.key(0, key::R, Restrict::None, &mut cx);
    assert_eq!(shell.key(0, key::DELETE, Restrict::None, &mut cx), None);
    assert_eq!(shell.key(CTRL, key::FN[0], Restrict::Locked, &mut cx), Some(false));
    assert_eq!(shell.key(0, key::ESC, Restrict::Locked, &mut cx), None);
    assert!(matches!(cx.requests[..], [Request::SwitchVt(1)]));
}

#[test]
fn inhibited_shortcuts_only_skip_bindings_marked_inhibitable() {
    let mut b = Bindings::default();
    b.bind(LOGO, key::TAB, |_, cx| cx.quit());
    b.bind(LOGO, key::Q, |_, cx| cx.quit()).inhibitable();
    b.always(CTRL | ALT, key::FN[0], |_, cx| cx.switch_vt(1)).inhibitable();
    b.bind(0, key::R, |_, cx| cx.enter_mode("resize"));
    b.mode("resize").bind(0, key::ESC, |_, cx| cx.exit_mode()).inhibitable();
    let mut shell = Shell::new(Nothing, b);
    let mut cx = Cx::default();
    assert_eq!(shell.key(LOGO, key::TAB, Restrict::Inhibited, &mut cx), Some(false), "not inhibitable");
    assert_eq!(shell.key(LOGO, key::Q, Restrict::Inhibited, &mut cx), None);
    assert_eq!(shell.key(CTRL | ALT, key::FN[0], Restrict::Inhibited, &mut cx), None);
    assert_eq!(
        shell.key(CTRL | ALT, key::FN[0], Restrict::Locked, &mut cx),
        Some(false),
        "locking ignores inhibitable"
    );
    assert_eq!(shell.key(LOGO, key::Q, Restrict::None, &mut cx), Some(false));
    shell.key(0, key::R, Restrict::None, &mut cx);
    assert_eq!(shell.key(0, key::ESC, Restrict::Inhibited, &mut cx), None, "mode bindings honour the toggle");
    assert_eq!(shell.key(CTRL | ALT, key::FN[0], Restrict::Inhibited, &mut cx), None, "so do base fallbacks in modes");
    assert_eq!(shell.key(0, key::ESC, Restrict::None, &mut cx), Some(false));
}
