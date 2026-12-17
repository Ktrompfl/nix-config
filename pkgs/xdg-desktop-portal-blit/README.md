# xdg-desktop-portal-blit

An xdg-desktop-portal backend for `ScreenCast` and `Screenshot` on top of
`ext-image-copy-capture-v1`, with an optional workspace source protocol
(`protocol/blit-workspace-capture-v1.xml`).

## Configuration

`xdg-desktop-portal-blit/config` is read from `$XDG_CONFIG_HOME`, then from each
entry of `$XDG_CONFIG_DIRS`. Each key is looked up in the section named after
an entry of `$XDG_CURRENT_DESKTOP`, then in `[default]`:

```ini
[default]
log=info
max-fps=1000
screenshots=~/Pictures/Screenshots

[getaway]
chooser=getaway --pick

[sway]
chooser=slurp -f 'region:%x,%y,%w,%h'
```

| key           | meaning                                                                 |
|---------------|-------------------------------------------------------------------------|
| `chooser`     | shell command that picks a source; without it, interactive requests fail |
| `log`         | `error`, `warning`, `info` (default) or `debug`, on standard error       |
| `max-fps`     | highest frame rate offered to consumers, 1 to 1000                       |
| `screenshots` | absolute or `~/` directory; by default `$XDG_RUNTIME_DIR/xdg-desktop-portal-blit`, where screenshots older than five minutes are removed |

## Chooser protocol

The chooser gets one candidate per line on standard input,
`<target><TAB><label>`, and `BLIT_TYPES` lists the kinds it may
answer with (`output toplevel workspace region`). It prints one target and
exits with status 0; anything after a tab is ignored, so dmenu-like tools can
echo a candidate line. Targets:

- `output:<name>`, `toplevel:<foreign toplevel identifier>`, `workspace:<ext-workspace id>`
- `region:<x>,<y>,<w>,<h>` or slurp's `<x>,<y> <w>x<h>`, in logical compositor coordinates
- `Monitor: <name>` and `Window: <identifier>` as written by xdg-desktop-portal-wlr choosers

Screenshots accept every kind, but only shown workspaces, since a hidden one
has no image. Screen casts accept a region only when it covers exactly one
output.

## Tests

`tests/e2e.sh` runs the portal under AddressSanitizer against a headless
getaway, a private session bus and PipeWire, from the `pkgs/` devshell
(`nix develop .#rust`). `E2E_DIR=<dir>` keeps its logs.
