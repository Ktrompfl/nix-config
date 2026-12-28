# getaway

A small tiling Wayland compositor for the desktop. Windows are a flat list of
tiles: a new window splits the focused one, and edges can be selected and moved
like windows, so any layout is a few key presses away.

Not in scope: floating windows, touch and tablets, input methods, native X11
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

A program that needs a privileged protocol, such as a bar or a screen locker, has
to be listed under `[permissions]`.

The file is the only configuration: nothing done with a command is saved. Outputs
changed by `getaway mirror`, kanshi or shikane keep those changes across a
reload, until getaway exits.

Development: `dev.sh`, [tests](tests/README.md) and [known issues](ISSUES.md).
