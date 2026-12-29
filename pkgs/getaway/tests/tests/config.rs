use getaway::{Capability, config::Restrict};
use getaway::{
    cli::{Action, Direction},
    config::{Chord, Config, DEFAULT},
};
use getaway_tests::{
    args,
    headless::{self, Compositor, Options, SETTINGS},
    util::{Globals, Seat, Window, key},
};
use kms::Mode;
use kms::{DeviceKind, InputDevice, KeymapNames};
use std::time::{Duration, Instant};
use wm::{ALT, CTRL, LOGO, SHIFT, Trigger, key as sym};

const META: u32 = 125;

fn parse(text: &str) -> Config {
    Config::parse(text).unwrap_or_else(|e| panic!("{e}"))
}

fn error(text: &str) -> String {
    Config::parse(text).map(|_| ()).expect_err(text)
}

fn action(config: &Config, mods: u32, key: wm::Keysym) -> Option<Action> {
    config.binds.get(&Chord { mods, trigger: Some(Trigger::Key(key)) }).map(|b| b.action.clone())
}

fn chord(comp: &Compositor, modifier: u32, code: u32) {
    comp.inputs(vec![key(modifier, true), key(code, true), key(code, false), key(modifier, false)]);
}

fn options(error: &str) -> Vec<String> {
    let list = error.rsplit_once("expected ").expect(error).1;
    list.split('`').skip(1).step_by(2).map(String::from).collect()
}

#[test]
fn an_empty_file_gives_the_defaults() {
    let config = parse("");
    assert_eq!(action(&config, LOGO, sym::h), Some(Action::Focus { direction: Direction::Left }));
    assert_eq!(config.window_management_key.mods, LOGO);
    assert!(config.binds.values().any(|b| b.action == Action::SwitchVt { number: 12 }));
}

#[test]
fn the_default_configuration_mentions_every_option() {
    let mut missing = vec![];
    for table in ["", "[keymap]", "[repeat]", "[theme]", "[cursor]", "[outputs.x]", "[inputs.x]"] {
        let error = error(&format!("{table}\nunknown-option = 1"));
        let options = options(&error);
        assert!(options.len() > 1, "{error}");
        missing.extend(options.into_iter().filter(|o| {
            let documented = |line: &str| {
                let line = line.trim_start_matches("# ");
                line.starts_with(&format!("{o} = ")) || line == format!("[{o}]")
            };
            !DEFAULT.lines().any(documented)
        }));
    }
    let protocols = error("permissions.x = [\"unknown\"]");
    missing.extend(options(&protocols).into_iter().filter(|p| !DEFAULT.contains(p.as_str())));
    assert!(missing.is_empty(), "undocumented: {missing:?}");
}

#[test]
fn the_documented_examples_are_valid() {
    let examples = DEFAULT.lines().filter_map(|l| l.strip_prefix("# "));
    let examples =
        examples.filter(|l| l.starts_with('[') || l.split_once(" = ").is_some_and(|(k, _)| !k.contains(' ')));
    let config = parse(&examples.collect::<Vec<_>>().join("\n"));
    assert_eq!(config.outputs["eDP-1"].mirror.as_deref(), Some("HDMI-A-1"));
    assert_eq!(config.inputs["touchpad"].scroll_button, Some(274));
}

#[test]
fn user_settings_are_laid_over_the_defaults() {
    let config = parse(
        "keymap.layout = \"de\"\ntheme.background = \"#102030\"\npermissions.mine = [\"gamma\"]\n\
         [binds]\n\"Shift+Mod+q\" = \"quit\"\n\"Super+f\" = \"none\"\n\"Mod+Return\" = \"exec a  'b  c' | d\"",
    );
    assert_eq!(config.keymap, KeymapNames { layout: "de".into(), ..Default::default() });
    assert_eq!((config.theme.background, config.theme.border_width), (0xff102030, 1));
    assert_eq!(action(&config, LOGO | SHIFT, sym::q), Some(Action::Quit), "another spelling replaces the default");
    assert_eq!(action(&config, LOGO, sym::f), None, "so does Mod written out");
    assert_eq!(action(&config, LOGO, sym::Return), Some(Action::Exec { command: vec!["a  'b  c' | d".into()] }));
    assert!(action(&config, LOGO, sym::q).is_some());
    let granted = |name| config.permissions(name);
    assert_eq!(
        (granted("mine"), granted("swaylock")),
        (Capability::Gamma.bit(), Capability::LayerShell.bit() | Capability::SessionLock.bit())
    );
    assert_eq!(granted("other"), 0);
}

#[test]
fn mod_moves_every_binding_and_the_window_management_key() {
    let config = parse("mod = \"Alt+Ctrl\"");
    let alt = ALT | CTRL;
    assert!(action(&config, alt, sym::h).is_some() && action(&config, LOGO, sym::h).is_none());
    assert_eq!(config.window_management_key.mods, alt);
    assert_eq!(parse("window-management-key = \"Alt\"").window_management_key.mods, ALT);
}

fn repeats(config: &Config, mods: u32, key: wm::Keysym, picking: bool, restrict: Restrict) -> Option<bool> {
    config.bind(mods, Trigger::Key(key), picking, restrict).map(|b| b.repeat)
}

#[test]
fn only_locked_bindings_and_vt_switches_fire_while_locked() {
    let config = parse("[binds]\nDelete = \"quit\"\nPrior = \"--locked --repeat flip\"");
    assert_eq!(repeats(&config, 0, sym::Delete, false, Restrict::Locked), None);
    assert_eq!(repeats(&config, 0, sym::Prior, false, Restrict::Locked), Some(true));
    assert_eq!(repeats(&config, CTRL | ALT, sym::F1, false, Restrict::Locked), Some(false));
    assert_eq!(repeats(&config, 0, sym::Delete, false, Restrict::None), Some(false));
}

#[test]
fn picking_leaves_only_its_own_and_locked_bindings() {
    let config = parse("binds.Delete = \"quit\"");
    assert!(repeats(&config, 0, sym::Escape, false, Restrict::None).is_none());
    assert!(repeats(&config, 0, sym::Delete, true, Restrict::None).is_none());
    assert!(repeats(&config, CTRL | ALT, sym::F1, true, Restrict::Locked).is_some());
    assert!(repeats(&config, 0, sym::Escape, true, Restrict::Locked).is_none());
    assert!(repeats(&config, 0, sym::Escape, true, Restrict::None).is_some());
    assert!(repeats(&config, 0, sym::Delete, false, Restrict::None).is_some());
}

#[test]
fn inhibited_shortcuts_only_skip_bindings_marked_inhibitable() {
    let config = "binds = { a = \"flip\", b = \"--inhibitable flip\", c = \"--locked --inhibitable flip\", \
                  \"Ctrl+Alt+F1\" = \"--inhibitable switch-vt 1\" }\npick-binds.d = \"--inhibitable flip\"";
    let config = parse(config);
    assert!(repeats(&config, 0, sym::a, false, Restrict::Inhibited).is_some());
    assert!(repeats(&config, 0, sym::b, false, Restrict::Inhibited).is_none());
    assert!(repeats(&config, 0, sym::b, false, Restrict::None).is_some());
    assert!(repeats(&config, 0, sym::c, false, Restrict::Inhibited).is_none());
    assert!(repeats(&config, 0, sym::c, false, Restrict::Locked).is_some(), "locking ignores --inhibitable");
    assert!(repeats(&config, CTRL | ALT, sym::F1, false, Restrict::Inhibited).is_some(), "never for switching the vt");
    assert!(repeats(&config, 0, sym::d, true, Restrict::Inhibited).is_none());
    assert!(repeats(&config, 0, sym::c, true, Restrict::Inhibited).is_none(), "nor do fallbacks while picking");
}

#[test]
fn unbinding_the_virtual_terminals_needs_a_replacement() {
    let unbound: String = (1..=12).map(|n| format!("\"Ctrl+Alt+F{n}\" = \"none\"\n")).collect();
    let unbound = format!("[binds]\n{unbound}");
    assert!(error(&unbound).contains("switch-vt"));
    let one = format!("{unbound}\"Mod+F1\" = \"switch-vt 1\"\n\"Mod+F2\" = \"switch-vt 1\"\n");
    assert!(error(&one).contains("switch-vt"), "getaway may itself run on the only one");
    parse(&format!("{unbound}\"Mod+F1\" = \"switch-vt 1\"\n\"Mod+F2\" = \"switch-vt 2\"\n"));
    let elsewhere = format!("{unbound}[pick-binds]\n\"F1\" = \"switch-vt 1\"\n\"F2\" = \"switch-vt 2\"\n");
    assert!(error(&elsewhere).contains("switch-vt"), "picking is not always possible");
}

#[test]
fn mistakes_are_explained() {
    for (text, expected) in [
        ("[binds]\n\"Mod+q\" = \"clsoe\"", "similar subcommand exists: 'close'"),
        ("[binds]\n\"Mod+q\" = \"focus lft\"", "'left'"),
        ("[binds]\n\"Mod+q\" = \"workspace 10\"", "10 is not in 0..10"),
        ("[binds]\n\"Mod+q\" = \"\"", "\"none\""),
        ("[binds]\n\"Mod+nokey\" = \"close\"", "unknown key \"nokey\""),
        ("[binds]\n\"q+Mod\" = \"close\"", "comes last"),
        ("[binds]\n\"Mod+Shift\" = \"close\"", "no key"),
        ("[binds]\n\"Mod+q\" = \"close\"\n\"Super+Q\" = \"kill\"", "twice"),
        ("mod = \"Mod\"", "only modifiers"),
        ("window-management-key = \"Super_L\"", "only modifiers"),
        ("[binds]\n\"MouseWheel\" = \"close\"", "unknown key"),
        ("[binds]\n\"Swipe2Left\" = \"close\"", "unknown key"),
        ("keymap.layout = \"nonsense\"", "keymap: no such layout"),
        ("keymap.layout = \"us,nonsense\"", "keymap: no such layout"),
        ("keymap.layout = \"\"", "keymap: no such layout"),
        ("keymap.variant = \"nonsense\"", "variant \"nonsense\""),
        ("inputs.a.keymap.layout = \"nonsense\"", "inputs.a.keymap: no such layout"),
        ("theme.background = \"red\"", "#rrggbb"),
        ("outputs.a.mode = \"big\"", "<width>x<height>@<hz>"),
        ("outputs.a.scale = 0.0", "from 0.1 to 10"),
        ("outputs.a.scale = 0.001", "from 0.1 to 10"),
        ("outputs.a.workspaces = [10]", "0 to 9"),
        ("outputs.a.transform = \"45\"", "flipped-270"),
        ("\n\ninputs.a.tpa = true", "line 3"),
        ("permissions.a = [\"root\"]", "layer-shell"),
    ] {
        let message = error(text);
        assert!(message.contains(expected), "{text}\n{message}");
    }
}

#[test]
fn the_most_specific_rule_wins_per_option() {
    let config = parse(
        "[outputs]\n\"*\" = { scale = 2.0, vrr = true }\nheadless = { scale = 1.5 }\nHEADLESS-1 = { vrr = false }\n\
         [inputs]\npointer = { accel-profile = \"flat\", tap = true }\nMouse = { tap = false }",
    );
    let output = config.output(&headless::output_info(1, (800, 600)));
    assert_eq!((output.scale, output.vrr), (Some(1.5), Some(false)));
    let mouse = InputDevice { name: "Mouse", kind: DeviceKind::Pointer, vendor: 0, product: 0 };
    let mouse = config.input_rules()(&mouse);
    assert_eq!((mouse.accel_profile, mouse.tap), (Some(kms::AccelProfile::Flat), Some(false)));
}

#[test]
fn reloading_applies_bindings_theme_outputs_and_keymap() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let seat = Seat::new(&mut c);
    let w = Window::new(&mut c, &g, 0xffff0000);
    c.roundtrip();
    let mark = c.mark();
    let settings = "keymap.layout = \"de\"\nrepeat.rate = 50\noutputs.\"*\".scale = 2.0\n\
                    [theme]\nbackground = \"#00ff00\"\n[binds]\n\"Mod+x\" = \"workspace 3\"\n";
    assert_eq!(comp.configure(settings), Ok(String::new()));
    c.roundtrip();
    let of = |name: &str| c.since(mark).iter().filter(|e| e.is(seat.keyboard, name)).collect::<Vec<_>>();
    assert_eq!(of("keymap").len(), 1);
    assert_eq!(of("repeat_info").last().map(|e| e.int(0)), Some(50));
    assert_eq!(comp.command(&["focused", "output"]), Ok("0,0 400x300\n".into()));
    chord(&comp, META, 45);
    assert_eq!(comp.command(&["focused", "workspace", "--id"]), Ok("workspace:3\n".into()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while comp.pixel(1, (700, 500)) & 0xffffff != 0x00ff00 {
        assert!(Instant::now() < deadline, "the new background is drawn");
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = w;
}

#[test]
fn a_broken_file_keeps_the_running_configuration() {
    let comp = Compositor::new();
    let error = comp.configure("[binds]\n\"Mod+2\" = \"wrkspace 2\"").unwrap_err();
    assert!(error.contains("config.toml") && error.contains("line 2"), "{error}");
    chord(&comp, META, 3);
    assert_eq!(comp.command(&["focused", "workspace", "--id"]), Ok("workspace:2\n".into()));
}

#[test]
fn reloading_with_the_same_file_changes_nothing_for_clients() {
    let comp = Compositor::new();
    let mut c = comp.connect();
    let manager = c.bind("zwlr_output_manager_v1", 4);
    let _seat = Seat::new(&mut c);
    c.roundtrip();
    let mark = c.mark();
    assert_eq!(comp.configure(SETTINGS), Ok(String::new()));
    c.roundtrip();
    assert!(!c.since(mark).iter().any(|e| e.is(manager, "done")), "shikane would apply its profile again");
    assert!(!c.since(mark).iter().any(|e| e.name == "keymap"));
}

#[test]
fn mirroring_is_switched_at_runtime_and_survives_a_reload() {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (800, 600)], ..Default::default() });
    let mut c = comp.connect();
    let manager = c.bind("zwlr_output_manager_v1", 4);
    let g = Globals::new(&mut c);
    let _w = Window::new(&mut c, &g, 0xffff0000);
    let state = |comp: &Compositor| comp.command(&["outputs"]).unwrap().lines().nth(1).unwrap().to_string();
    assert!(state(&comp).contains("at 800,0"));
    assert_eq!(comp.command(&["mirror", "HEADLESS-2", "HEADLESS-1"]), Ok(String::new()));
    assert!(state(&comp).contains("mirrors HEADLESS-1"));
    c.roundtrip();
    let mark = c.mark();
    assert_eq!(comp.command(&["mirror", "HEADLESS-2", "HEADLESS-1"]), Ok(String::new()));
    c.roundtrip();
    assert!(!c.since(mark).iter().any(|e| e.is(manager, "done")), "repeating it is no change");
    comp.configure(SETTINGS).unwrap();
    assert!(state(&comp).contains("mirrors HEADLESS-1"));
    comp.command(&["mirror", "HEADLESS-2", "off"]).unwrap();
    assert!(state(&comp).contains("at 800,0"));
    for (args, expected) in [
        (["mirror", "DP-9", "HEADLESS-1"], "no output DP-9"),
        (["mirror", "HEADLESS-1", "DP-9"], "no output DP-9"),
        (["mirror", "HEADLESS-1", "HEADLESS-1"], "itself"),
    ] {
        assert!(comp.command(&args).unwrap_err().contains(expected));
    }
    comp.command(&["mirror", "HEADLESS-2", "HEADLESS-1"]).unwrap();
    assert!(comp.command(&["mirror", "HEADLESS-1", "HEADLESS-2"]).unwrap_err().contains("itself mirrors"));
}

#[test]
fn an_output_configuration_client_keeps_the_mirror() {
    let comp = Compositor::with(Options { outputs: vec![(800, 600), (800, 600)], ..Default::default() });
    comp.command(&["mirror", "HEADLESS-2", "HEADLESS-1"]).unwrap();
    let mut c = comp.connect();
    let manager = c.bind("zwlr_output_manager_v1", 4);
    c.roundtrip();
    let serial = c.last(manager, "done").unwrap().uint(0);
    let heads: Vec<_> = c.find(manager, "head").iter().filter_map(|e| e.obj(0)).collect();
    let config = c.send(manager, "create_configuration", args![serial]);
    for head in heads {
        let head = c.send(config, "enable_head", args![head]);
        c.send(head, "set_scale", args![2.0]);
    }
    c.send(config, "apply", args![]);
    c.wait(|e| e.is(config, "succeeded"));
    assert!(comp.command(&["outputs"]).unwrap().lines().nth(1).unwrap().contains("mirrors HEADLESS-1"));
}

#[test]
fn the_focused_source_is_printed_for_scripts() {
    let comp = Compositor::new();
    assert!(comp.command(&["focused", "window"]).is_err());
    let mut c = comp.connect();
    let g = Globals::new(&mut c);
    let _w = Window::new(&mut c, &g, 0xffff0000);
    let _v = Window::new(&mut c, &g, 0xff0000ff);
    assert_eq!(comp.command(&["focused", "window"]), Ok("400,0 400x600\n".into()));
    assert!(comp.command(&["focused", "window", "--id"]).unwrap().starts_with("toplevel:"));
    assert_eq!(comp.command(&["focused", "output", "--id"]), Ok("output:HEADLESS-1\n".into()));
    comp.command(&["focus", "left"]).unwrap();
    assert_eq!(comp.command(&["focused", "window"]), Ok("0,0 400x600\n".into()));
    assert!(comp.command(&["focus", "lft"]).unwrap_err().contains("left"));
}

#[test]
fn the_control_socket_serves_others_while_one_client_picks_or_stalls() {
    let comp = Compositor::new();
    let path = comp.socket.with_extension("control");
    let stalled = std::os::unix::net::UnixStream::connect(&path).unwrap();
    let socket = comp.socket.clone();
    let picker = std::thread::spawn(move || getaway::request(&socket, &["pick".into(), "output".into()]).unwrap());
    while comp.command(&["pick-next"]).is_err() {}
    assert!(comp.command(&["outputs"]).unwrap().starts_with("HEADLESS-1\t"));
    while !picker.is_finished() {
        comp.command(&["pick-cancel"]).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(picker.join().unwrap().is_err());
    drop(stalled);
    assert!(comp.command(&["inputs"]).is_ok());
}

#[test]
fn options_removed_from_the_file_return_to_their_defaults() {
    let mut comp = Compositor::with(Options { outputs: vec![], ..Default::default() });
    let mut info = headless::output_info(1, (800, 600));
    info.modes.push(Mode { width: 640, height: 480, refresh: 60_000 });
    comp.add_output_info(info);
    let state = |comp: &Compositor| comp.command(&["outputs"]).unwrap();
    let limited = format!("{SETTINGS}outputs.HEADLESS-1 = {{ mode = \"640x480\", transform = \"90\" }}");
    comp.configure(&limited).unwrap();
    assert_eq!(comp.command(&["focused", "output"]), Ok("0,0 480x640\n".into()));
    comp.configure(SETTINGS).unwrap();
    assert!(state(&comp).contains("800x600@60"), "{}", state(&comp));
    assert_eq!(comp.command(&["focused", "output"]), Ok("0,0 800x600\n".into()));
}

#[test]
fn bindings_take_mouse_buttons_and_swipes() {
    let config = parse(
        "[binds]\n\"Mod+MouseSide\" = \"close\"\n\"mouseback\" = \"flip\"\n\"Swipe4Up\" = \"fullscreen\"\n\
         \"Swipe3Left\" = \"none\"",
    );
    let action = |mods, trigger| config.binds.get(&Chord { mods, trigger: Some(trigger) }).map(|b| b.action.clone());
    assert_eq!(action(LOGO, Trigger::Button(0x113)), Some(Action::Close));
    assert_eq!(action(0, Trigger::Button(0x116)), Some(Action::Flip));
    assert_eq!(action(0, Trigger::Swipe(4, wm::Dir::Up)), Some(Action::Fullscreen));
    assert_eq!(action(0, Trigger::Swipe(3, wm::Dir::Left)), None);
    assert_eq!(action(0, Trigger::Swipe(3, wm::Dir::Right)), Some(Action::PreviousWorkspace));
}

fn workspace(comp: &Compositor) -> String {
    comp.command(&["focused", "workspace", "--id"]).unwrap().trim().rsplit(':').next().unwrap().into()
}

#[test]
fn last_workspace_goes_back_and_forth() {
    let comp = Compositor::new();
    comp.command(&["last-workspace"]).unwrap();
    assert_eq!(workspace(&comp), "1");
    comp.command(&["workspace", "4"]).unwrap();
    comp.command(&["workspace", "7"]).unwrap();
    comp.command(&["workspace", "7"]).unwrap();
    for expected in ["4", "7", "4"] {
        comp.command(&["last-workspace"]).unwrap();
        assert_eq!(workspace(&comp), expected);
    }
}

#[test]
fn bindings_work_by_the_first_layout_while_another_is_active() {
    let settings = "keymap = { layout = \"us,ru\", options = [\"grp:win_space_toggle\"] }\n\
                    binds.\"Mod+x\" = \"workspace 5\"";
    let comp = Compositor::with(Options { settings, ..Default::default() });
    let mut c = comp.connect();
    let seat = Seat::new(&mut c);
    let keymap = c.last(seat.keyboard, "keymap").unwrap();
    let mut text = vec![0; keymap.uint(2) as usize];
    let file = std::fs::File::from(keymap.fd(1).try_clone_to_owned().unwrap());
    std::os::unix::fs::FileExt::read_exact_at(&file, &mut text, 0).unwrap();
    assert!(String::from_utf8_lossy(&text).contains("Cyrillic_che"));
    comp.inputs(vec![key(125, true), key(57, true), key(57, false), key(45, true), key(45, false)]);
    assert_eq!(workspace(&comp), "5");
}

#[test]
fn the_environment_and_cursor_theme_reach_started_programs() {
    let comp = Compositor::new();
    let out = comp.socket.with_file_name("environment");
    let settings = format!(
        "{SETTINGS}\nenvironment.DISPLAY = \":7\"\ncursor = {{ theme = \"Test\", size = 48 }}\n\
         binds.a = 'exec echo $XCURSOR_THEME $XCURSOR_SIZE $DISPLAY > {}'",
        out.display()
    );
    comp.configure(&settings).unwrap();
    comp.tap_key(30);
    let start = Instant::now();
    while std::fs::read_to_string(&out).unwrap_or_default() != "Test 48 :7\n" {
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", std::fs::read_to_string(&out));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn log_filter_and_stats_come_from_the_configuration_and_change_at_runtime() {
    assert_eq!(parse("log = \"warn\"\nstats = 2.5").stats, 2.5);
    assert!(error("log = \"loud\"").contains("unknown log level"));
    let comp = Compositor::new();
    assert_eq!(comp.command(&["stats", "5"]), Ok(String::new()));
    assert_eq!(comp.command(&["stats"]), Ok("5\n".into()));
    assert!(comp.command(&["log", "loud"]).is_err());
}
