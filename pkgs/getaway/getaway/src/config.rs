use server::{
    Accel, Caps, Config, DeviceKind, InputConfig, InputDevice, KeymapNames, OutputConfig, OutputInfo, Repeat, caps,
};
use wm::{ALT, Bindings, CTRL, Dir, Keysym, LOGO, Rect, SHIFT, Theme, key};
use wm_tiles::TileWm;

pub type Wm = TileWm;

pub fn wm(theme: Theme) -> Wm {
    TileWm::new(theme, modifier())
}

const RESIZE_STEP: i32 = 10;

pub fn server() -> Config {
    Config {
        client_caps,
        xwayland: std::env::var_os("GETAWAY_XWAYLAND").is_none_or(|v| v != "0"),
        keymap: Some(KeymapNames { layout: "us", variant: "altgr-intl", options: &["caps:escape"] }),
        repeat: Repeat { rate: 25, delay: 600 },
        input,
        outputs,
    }
}

fn modifier() -> u32 {
    LOGO
}

fn terminal() -> &'static [&'static str] {
    &["runapp", "--scope", "--", "footclient"]
}

fn standalone_terminal() -> &'static [&'static str] {
    &["runapp", "--scope", "--", "foot"]
}

fn sh(command: &str) -> [&str; 3] {
    ["sh", "-c", command]
}

fn screenshot(r: Option<Rect>) -> Option<String> {
    let r = r.filter(|r| r.w > 0 && r.h > 0)?;
    Some(format!("grim -t ppm -g '{},{} {}x{}' - | satty --filename -", r.x, r.y, r.w, r.h))
}

const VOLUME_UP: &str = "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+ --limit 1.5";
const VOLUME_DOWN: &str = "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%- --limit 0.0";
const MUTE: &str = "wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle";
const MIC_MUTE: &str = "wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle";
const MIC_MONITOR: &str = "systemctl --user is-active -q mic-monitor && systemctl --user stop mic-monitor || systemctl --user start mic-monitor";
const CLIPBOARD_HISTORY: &str = "cliphist list | fuzzel --dmenu --with-nth 2 | cliphist decode | wl-copy";

fn launcher() -> &'static [&'static str] {
    &["fuzzel", "--launch-prefix=runapp --scope --"]
}

fn input(device: &InputDevice) -> InputConfig {
    let flat = Some(Accel::Flat(0.0));
    match device.kind {
        DeviceKind::Touchpad => {
            InputConfig { tap: Some(true), natural_scroll: Some(false), accel: flat, ..Default::default() }
        }
        DeviceKind::Pointer => InputConfig { accel: flat, ..Default::default() },
        DeviceKind::Keyboard if device.name == "AT Translated Set 2 keyboard" => InputConfig {
            keymap: Some(KeymapNames { layout: "de", variant: "qwerty", options: &["caps:escape"] }),
            ..Default::default()
        },
        _ => InputConfig::default(),
    }
}

const LAPTOP_PANEL: &str = "eDP-1";

fn outputs(info: &OutputInfo, all: &[OutputInfo]) -> OutputConfig {
    let laptop = all.iter().any(|o| o.name == LAPTOP_PANEL);
    let (workspaces, mirror, vrr) = match (info.name.as_str(), info.model.as_str()) {
        (LAPTOP_PANEL, _) => (vec![1, 2, 3, 4, 5], None, false),
        _ if laptop => (vec![], Some(LAPTOP_PANEL.into()), false),
        (_, "VG270U P") => (vec![1, 3, 5, 7, 9], None, true),
        (_, "BenQ GL2480") => (vec![2, 4, 6, 8, 0], None, false),
        _ => (vec![], None, false),
    };
    OutputConfig { enabled: true, workspaces, mirror, vrr, ..Default::default() }
}

fn theme_file() -> Option<(std::path::PathBuf, toml::Table)> {
    let home = || std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config"));
    let path =
        std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).or_else(home)?.join("getaway/theme.toml");
    let text = std::fs::read_to_string(&path).inspect_err(|e| log::info!("no theme {}: {e}", path.display())).ok()?;
    let table = text.parse().inspect_err(|e| log::warn!("invalid theme {}: {e}", path.display())).ok()?;
    Some((path, table))
}

pub fn theme() -> Theme {
    let file = theme_file();
    let value = |key: &str| file.as_ref().and_then(|(_, t)| t.get(key)?.as_str().map(str::to_owned));
    let color = |key: &str, default: u32| {
        let parsed = value(key).map(|v| (u32::from_str_radix(v.trim_start_matches('#'), 16), v));
        match parsed {
            Some((Ok(rgb), v)) if v.trim_start_matches('#').len() == 6 => 0xff00_0000 | rgb,
            Some((_, v)) => {
                log::warn!("invalid color {key} = {v:?}");
                default
            }
            None => default,
        }
    };
    Theme {
        background: color("base00", 0xff1d2021),
        border_focused: color("base0d", 0xff83a598),
        selection: color("base0a", 0xfffabd2f),
        border_width: 1,
    }
}

const DIRS: [(Keysym, Keysym, Dir); 4] = [
    (key::h, key::Left, Dir::Left),
    (key::j, key::Down, Dir::Down),
    (key::k, key::Up, Dir::Up),
    (key::l, key::Right, Dir::Right),
];

const DIGITS: [Keysym; 10] = [key::_0, key::_1, key::_2, key::_3, key::_4, key::_5, key::_6, key::_7, key::_8, key::_9];

const VTS: [Keysym; 12] =
    [key::F1, key::F2, key::F3, key::F4, key::F5, key::F6, key::F7, key::F8, key::F9, key::F10, key::F11, key::F12];

pub fn bindings(b: &mut Bindings<Wm>) {
    let m = modifier();
    for (letter, arrow, dir) in DIRS {
        for k in [letter, arrow] {
            b.repeat(m, k, move |wm, _| wm.navigate(dir));
            b.repeat(m | SHIFT, k, move |wm, _| wm.rearrange(dir, RESIZE_STEP));
            b.bind(m | CTRL, k, move |wm, _| wm.switch(dir));
        }
    }
    for (workspace, k) in DIGITS.into_iter().enumerate() {
        b.bind(m, k, move |wm, _| wm.show(workspace));
        b.bind(m | SHIFT, k, move |wm, _| wm.move_to(workspace));
    }
    b.repeat(m, key::Tab, |wm, _| wm.cycle_workspaces(true));
    b.repeat(m | SHIFT, key::Tab, |wm, _| wm.cycle_workspaces(false));

    b.bind(m, key::q, |wm, cx| cx.close(wm.focused()));
    b.bind(m | SHIFT, key::q, |wm, cx| cx.kill(wm.focused()));
    b.bind(m, key::f, |wm, _| wm.toggle_fullscreen());
    b.bind(m, key::r, |wm, _| wm.rotate(true));
    b.bind(m | SHIFT, key::r, |wm, _| wm.rotate(false));
    b.bind(m, key::m, |wm, _| wm.flip());
    b.bind(m, key::c, |wm, _| wm.warp_pointer());
    b.bind(m | SHIFT, key::e, |_, cx| cx.quit());
    b.bind(m, key::z, |_, cx| cx.freeze_mirrors(true));
    b.bind(m | SHIFT, key::z, |_, cx| cx.freeze_mirrors(false));

    b.bind(m, key::Return, |_, cx| cx.spawn(terminal()));
    b.bind(m | SHIFT, key::Return, |_, cx| cx.spawn(standalone_terminal()));
    b.bind(m, key::d, |_, cx| cx.spawn(launcher()));
    b.bind(m, key::p, |_, cx| cx.spawn(&["power-menu"]));
    b.bind(m, key::a, |_, cx| cx.spawn(&["swaync-client", "-t"]));
    b.bind(m | SHIFT, key::v, |_, cx| cx.spawn(&sh(CLIPBOARD_HISTORY)));
    b.bind(m | SHIFT, key::m, |_, cx| cx.spawn(&sh(MIC_MONITOR)));
    b.bind(0, key::Delete, |_, cx| cx.spawn(&["vesktop", "--run-shortcut", "toggleMute"]));

    let shoot = |area: fn(&Wm) -> Option<Rect>| {
        move |wm: &mut Wm, cx: &mut wm::Cx| {
            if let Some(command) = screenshot(area(wm)) {
                cx.spawn(&sh(&command));
            }
        }
    };
    b.bind(m, key::s, shoot(|wm| wm.screen().map(|s| s.0)));
    b.bind(m | SHIFT, key::s, shoot(|wm| wm.focused_rect()));
    b.bind(m | CTRL, key::s, shoot(|wm| wm.screen().map(|s| s.1)));

    b.always(0, key::XF86AudioRaiseVolume, |_, cx| cx.spawn(&sh(VOLUME_UP))).repeating();
    b.always(0, key::XF86AudioLowerVolume, |_, cx| cx.spawn(&sh(VOLUME_DOWN))).repeating();
    b.always(0, key::XF86AudioMute, |_, cx| cx.spawn(&sh(MUTE)));
    b.always(0, key::XF86AudioMicMute, |_, cx| cx.spawn(&sh(MIC_MUTE)));
    for k in [key::XF86AudioPlay, key::XF86AudioPause] {
        b.always(0, k, |_, cx| cx.spawn(&["playerctl", "play-pause"]));
    }
    b.always(0, key::XF86AudioNext, |_, cx| cx.spawn(&["playerctl", "next"]));
    b.always(0, key::XF86AudioPrev, |_, cx| cx.spawn(&["playerctl", "previous"]));
    b.always(0, key::XF86AudioStop, |_, cx| cx.spawn(&["playerctl", "stop"]));

    let pick = b.mode(wm::PICK_MODE);
    for mods in [0, m] {
        for (letter, arrow, dir) in DIRS {
            for k in [letter, arrow] {
                pick.repeat(mods, k, move |wm, _| wm.navigate(dir));
            }
        }
        for (workspace, k) in DIGITS.into_iter().enumerate() {
            pick.bind(mods, k, move |wm, _| wm.show(workspace));
        }
        pick.bind(mods, key::Return, |wm, cx| {
            if let Some(target) = wm.pick_target() {
                cx.pick(Some(target));
            }
        });
        pick.bind(mods, key::Escape, |_, cx| cx.pick(None));
    }
    pick.bind(0, key::Tab, |wm, _| wm.pick_toggle(true));
    pick.bind(SHIFT, key::Tab, |wm, _| wm.pick_toggle(false));
    pick.repeat(m, key::Tab, |wm, _| wm.cycle_workspaces(true));
    pick.repeat(m | SHIFT, key::Tab, |wm, _| wm.cycle_workspaces(false));

    for (vt, k) in (1..).zip(VTS) {
        b.always(CTRL | ALT, k, move |_, cx| cx.switch_vt(vt));
    }
}

pub fn client_caps(executable: &str) -> Caps {
    match executable {
        "swaylock" => caps::LAYER_SHELL | caps::SESSION_LOCK,
        "fuzzel" | "swaync" | "awww-daemon" => caps::LAYER_SHELL,
        "wl-copy" | "wl-paste" | "wl-clip-persist" => caps::DATA_CONTROL,
        "ninjabrain-box" => caps::LAYER_SHELL | caps::DATA_CONTROL | caps::FOREIGN_TOPLEVEL,
        "xdg-desktop-portal-blit" => caps::SCREENCOPY | caps::FOREIGN_TOPLEVEL | caps::WORKSPACES,
        "grim" => caps::SCREENCOPY | caps::FOREIGN_TOPLEVEL,
        "wl-mirror" | "wl-present" => caps::SCREENCOPY,
        "swayidle" => caps::IDLE_NOTIFY,
        "wlopm" => caps::OUTPUT_POWER,
        "waybar" => caps::LAYER_SHELL | caps::FOREIGN_TOPLEVEL | caps::WORKSPACES,
        "i3bar-wl" => caps::LAYER_SHELL | caps::WORKSPACES,
        "wlrctl" => caps::LAYER_SHELL | caps::FOREIGN_TOPLEVEL | caps::WORKSPACES,
        "wlr-randr" | "kanshi" | "shikane" | "wdisplays" => caps::OUTPUT_MANAGEMENT,
        "wlsunset" | "gammastep" => caps::GAMMA,
        "wayland-pipewire-idle-inhibit" => caps::LAYER_SHELL,
        _ => caps::NONE,
    }
}
