# getaway

A small tiling Wayland compositor for the desktop. Windows are a flat list of
tiles: a new window splits the focused one, and edges can be selected and moved
like windows, so any layout is a few key presses away.

Not in scope: floating windows, graphics tablets, input methods, native X11
(xwayland-satellite runs instead) and more than one GPU. The session relies on
systemd.

## Usage

`getaway` starts the compositor. In a session, `getaway <command>` controls it:

    getaway workspace 3
    getaway mirror HDMI-A-1 eDP-1         # and `off` to stop
    grim -g "$(getaway focused window)"   # or workspace, output

`getaway help` lists the commands. The package installs man pages and shell
completions.

## Configuration

`getaway default-config` prints the defaults with every option explained.
`~/.config/getaway/config.toml` needs only what differs:

    mod = "Alt"

    [outputs.eDP-1]
    scale = 1.25

    [binds]
    "Mod+Return" = "exec alacritty"
    "XF86AudioMute" = "--locked exec wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"
    "Mod+m" = "none"

A binding is a `getaway` command. `getaway check` finds mistakes and
`getaway reload` applies the file; a file with mistakes changes nothing. At
startup, getaway logs them and uses the defaults instead.

X11 is not part of getaway: run xwayland-satellite as a service of its own and
set `DISPLAY` under `[environment]`.

A program that needs a privileged protocol, such as a bar or a screen locker, has
to be listed under `[permissions]`.

The file is the only configuration: nothing done with a command is saved. Outputs
changed by `getaway mirror`, kanshi or shikane keep those changes across a
reload, until getaway exits.

## Design

    wire      the protocol XML turned into types, senders and checked dispatch
    wm        tiling: pure geometry and state, no I/O
    gfx       rendering with Vulkan, dmabufs, fences
    kms       displays, planes, input devices and the seat, behind `Backend`
    getaway   the compositor: protocols, surfaces, input, outputs
    tests     the compositor in-process, on a headless `Backend`

Everything flows one way: **events → state → scene → layers → screen**. `serve`
waits, runs the handler of each event, then calls `settle`, which brings
everything derived up to date once.

1. Derive, don't notify. A handler changes state and marks what is stale in
   `Changed`; only `settle` acts on it.
2. Every fact has one owner. `State` is made of parts (`shell`, `seat`, `gpu`,
   `display`, ...) that own theirs; per-object state lives in the client's object.
3. Declare what is regular, write what is not. Protocols, globals, clipboard
   protocols, double-buffered state, settings and commands are tables or
   generated.
4. Check once, at the edge. Object types, coordinates and strings are checked
   while decoding, so nothing behind it checks again.
5. Three kinds of failure. A client's mistake disconnects that client, a
   device's is logged and recovered from or the device is dropped, one at startup
   exits. Nothing a client sends may panic.
6. `unsafe` only in `gfx` and `getaway/src/sys.rs`.

Color management would touch the pipelines in `gfx/src/vulkan.rs`, the plane
properties in `kms` and one protocol file; other GPUs only `gfx` and `kms`.

Development: `dev.sh`, [tests](tests/README.md) and [known issues](ISSUES.md).
