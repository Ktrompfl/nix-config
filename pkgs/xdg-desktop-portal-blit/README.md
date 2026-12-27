# xdg-desktop-portal-blit

A small [xdg-desktop-portal](https://flatpak.github.io/xdg-desktop-portal/)
backend for screen casts and screenshots on Wayland compositors with
`ext-image-copy-capture-v1`, such as sway.

- Screen casts of outputs and windows over PipeWire, zero-copy with dmabuf,
  with damage and cursor metadata
- Screenshots of the desktop, a window or a region
- Picking the color of a point on the screen
- Any program can pick the source: fuzzel, slurp, a script, …

Workspaces can be shared too, with compositors that implement
[blit-workspace-capture-v1](protocol/blit-workspace-capture-v1.xml).

## Building

```sh
meson setup build
meson install -C build
```

It needs wayland, PipeWire, libsystemd, gbm, libdrm and zlib, plus scdoc for
the man page. `meson test -C build` runs the tests against headless sway.

## Usage

Choose blit in `portals.conf`:

```ini
[preferred]
org.freedesktop.impl.portal.ScreenCast=blit
org.freedesktop.impl.portal.Screenshot=blit
```

Then set a chooser in `~/.config/xdg-desktop-portal-blit/config`, as described
in `xdg-desktop-portal-blit(5)`.
