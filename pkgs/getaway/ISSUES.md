# getaway: known issues

Spec audit of 2026-12-01 against the protocol XML in `pkgs.getaway.protocols`,
extended by the test suite in `tests/` (836 tests, all passing). Every fixed
item below is covered by a test that asserts the spec-correct behaviour.

Scope (decided 2026-12-01, touch added 2026-12-28): desktop tiling only. Out of
scope: tablets, text-input/input-method, stacking/floating window management,
outputs on a second GPU,
native X11 (xwayland-satellite covers it), color management (later, if
needed). Kept extras: profiling, output mirroring, gamma control, output
power. Dropped: the nested backend (the test harness replaces it) and the
legacy duplicates wlr-data-control, wlr-foreign-toplevel-management, wlr
virtual-pointer and zwp virtual-keyboard. KDE server-decoration was dropped
too and restored on 2026-12-02: GTK 3 (Firefox) only learns about server-side
decorations from it.

## Open

### Deviations and stubs (spec-permitted, but worth knowing)

- presentation-time: the frame count is used as MSC when the backend has none
  (only the headless backend; KMS reports the vblank sequence).
- dmabuf `set_sampling_device` only checks the size (one GPU).
- wlr-output-management: `test` checks each output alone, not cross-output
  CRTC limits; custom modes are passed to the backend, which picks the
  nearest connector mode.
- Occlusion culling (render.rs `Ops::cull`) finds every op hidden by a single
  opaque op above it, but ops hidden only by several together only in scenes
  of up to 64 ops (16 occluders); beyond that the test would cost too much.

### Decided (deliberate, with the reason)

- The 33rd and later queued commits are merged into the last queued one
  instead of being kept separately: bounded memory, same final state.
- `wl_data_device.set_selection` with an already used source is ignored
  instead of raising `used_source` (the spec says "may"): Firefox reuses its
  source on copy and was disconnected every time. ext-data-control, whose
  spec makes the error mandatory, still raises it; `start_drag` too.
- A new pointer constraint is accepted while a defunct oneshot constraint
  object still exists (wlroots raises `already_constrained`): holding the
  modifier lifts every constraint, so oneshot ones die often, and a client
  that asks again before destroying the old object should not be killed.
- Tiling policy: a toplevel attached with xdg-toplevel-drag follows the
  pointer but keeps its tile and is not raised.
- content-type, toplevel-icon and toplevel-tag are not offered: nothing here
  would use them, and foot, GTK, Qt, SDL, mpv and Wine work without them (foot
  and Wine log a warning).
- xdg_wm_base `ping` is never sent: there is no "not responding" dialog;
  Mod+Shift+Q kills a hung client directly.
- Windows hidden behind the session lock get no frame callbacks until
  unlock, including windows mapped while locked: nothing is shown, so nothing
  is rendered.
- Touch is basic: tapping focuses a window and clients get the touches, but there
  is no drag and drop, window management or picking by touch.
- A closed lid switches the laptop panel off only while another output shows
  something of its own; it overrides wlr-output-management, whose clients see the
  panel as disabled.
- ext-workspace: groups have no capabilities, workspaces only `activate`,
  which is what a bar needs.

### Design

- Clients on the main socket are still gated by their `/proc/<pid>/exe`
  basename (client.rs), which a process of the same user can spoof by
  renaming a binary. Such a process is not confined anyway; sandboxed
  clients connect through security-context-v1 and get no privileges.

- Shm buffers are read with `pread`, never mapped, so a client that truncates its
  file cannot crash getaway. The descriptor has to support it, which every memfd
  or tmpfs file does; a file on a hung network or FUSE mount would still block.
- On kernels that cannot attach a fence to a dmabuf (before 6.0), presenting
  waits for the GPU for up to a second instead.

### Missing protocols in scope

- drm-lease (only if VR is ever needed)

### Untested by the harness

- KMS specifics (gamma blobs, VT switch, `IN_FORMATS` in the scanout tranche,
  `zero_copy` presentation feedback), libinput event coverage (absolute pointer
  motion and keyboard LEDs are handled but only checked through the headless
  backend). The headless backend renders into memory, so these need a
  real-hardware check.
- `kms/tests/vkms.rs` covers flips, vblank events, the legacy cursor, tearing
  fallback, direct and offset scanout and the overlay plane on vkms. It needs
  `sudo modprobe vkms enable_cursor=1 enable_overlay=1`, then
  `nix develop ../..#rust -c cargo test -p getaway-kms --test vkms -- --nocapture`
  in this directory, then `sudo modprobe -r vkms` (Jay would pick up the
  virtual output). Without vkms the tests pass without testing.

### Manual test plan (rendering and latency changes of 2026-12-06)

Run with `./dev.sh run`; the stats line in `target/dev/getaway.log` reads
`NAME fps scanout overlay missed cpu gpu latency [latch] [cursor] [idle (reasons)]`,
and `target/dev/env` enables debug logs for render and KMS.

1. Overlay plane: a windowed game or mpv in a tile shows `overlay N` at its
   frame rate with near-zero gpu time; the log says `overlay plane in use` or
   why not. Popups over it, moving and resizing it end and resume the overlay
   without black or stale areas; grim and portal screencasts include it.
2. Shm uploads: foot in a large tile (`seq 1 10000000`, scrolling, selecting),
   Xwayland clients and resizes show no torn, stale or garbled regions, and
   `cpu .../max` no longer spikes to 20-30 ms.
3. Hidden surfaces and vblank callbacks: video in Firefox or Discord on another
   workspace resumes at once when shown and causes no `idle (...[frame])`;
   changing the layout of a hidden workspace leaves no window at its old size;
   smooth scrolling and video on the 60 Hz output stay smooth with `missed` 0
   and `latch` at a few ms.
4. Cursor: smooth on the VRR output on an idle desktop (`idle (cursor N)`),
   no `cursor update blocked` around fullscreen switches or the overlay turning
   on; animated cursors, drag icons, crossing outputs, Xwayland clients, VT
   switch, `wlopm` off/on and the lock screen all show it correctly.
5. Fullscreen games: direct scanout with tearing (`scanout` = fps, latency
   about 0.2 ms); a visible cursor (Deadlock's shop) barely raises it.
6. Letterboxed scanout: a fullscreen game rendering unscaled below native
   resolution counts as `scanout`.

## Resolved (2026-12-28)

- GPU resets: `gfx::Renderer::recover` replaces a lost Vulkan device and keeps
  counting ids, so every old texture id is unknown and buffers upload or import
  again when next drawn (`gpu::recover`). getaway quits if that fails for ten
  seconds. The harness only simulates the loss (`Event::GpuLost`); try it on
  hardware with `cat /sys/kernel/debug/dri/*/amdgpu_gpu_recover`.
- Several keyboard layouts (`us,ru`); bindings fall back to the first layout.
  Unknown layouts and variants are configuration errors, unknown XKB options are
  not noticed.
- `[binds]` take mouse buttons and touchpad swipes (`wm::Trigger`).
- wl_touch, the lid switch, `last-workspace` and `[cursor]`. The libinput side of
  touch and lid is untested by the harness.

- Robustness: coordinates are limited to ±2^20 while decoding, subsurfaces and
  popups nest at most 32 deep (`bad_parent`, `invalid_popup_parent`), scales are
  0.1 to 10, activation tokens are random, a descriptor that cannot be sent
  disconnects the client instead of desynchronizing it, and a failed hotplug scan
  or input read is logged instead of ending the session (that last one is
  untested, as it needs a failing device).

## Resolved (2026-12-27)

Configuration and CLI: `config.toml` is laid over `getaway/src/default.toml`
and deserialized straight into the structs the compositor uses
(`kms::settings!`, `Theme`, `KeymapNames`, `Repeat`), and bindings are parsed
by the same clap definitions as the command line (`getaway/src/cli.rs`), so a new
option or action is one field or variant; a test fails until `default.toml`
documents a new option. `getaway reload` applies everything but the permissions
of connected clients and the variables systemd services get. Untested by the
harness: re-applying libinput settings to connected devices.

## Resolved (2026-12-07)

Logging: the session entry starts getaway through `systemd-cat`, so its output
and that of its children goes to the journal under the identifier `getaway`;
under the journal (`JOURNAL_STREAM`)
every line carries its syslog priority. Panics are logged at error priority
with a backtrace. The `log` and `stats` options, or `getaway log` and
`getaway stats` at runtime, set the filter and the stats interval.

## Resolved (2026-12-05)

Dialogs: a toplevel with a parent splits the parent's tile; an xdg-dialog
modal child takes the focus whenever its parent would get it, and closing a
focused dialog focuses its parent. `xdg_system_bell_v1.ring` marks an
unfocused window urgent (its workspace shows as urgent in ext-workspace).
Mod+Shift+Q kills the focused window's client (SIGKILL, except the
compositor itself, sandboxed clients and xwayland-satellite). Screen-share
picker: `getaway pick` (the chooser of xdg-desktop-portal-blit)
connects to `<wayland socket>.control`; the WM enters pick mode (arrows move,
Tab switches window/output, Enter or a click picks, Escape cancels) and the
answer is `toplevel:<foreign toplevel identifier>`, `workspace:<name>` or
`output:<name>`; when `BLIT_TYPES` lists `region`, a drag answers
`region:<x>,<y>,<w>,<h>` in logical layout coordinates instead (a click
still picks), and `point:<x>,<y>` when it asks for a point alone
(PickColor). Pick mode holds the pointer (crosshair cursor). Workspaces are captured through
`blit_workspace_image_capture_source_manager_v1` (from an
ext-workspace handle): the source streams the workspace area of the output
showing it, freezes without rendering while the workspace is hidden (also
when it is empty and drops out of ext-workspace) and never stops, since
workspaces are never destroyed. Tab in
pick mode cycles window, workspace, output (Shift+Tab backwards); Enter and
Escape work with or without Mod, as do digits, arrows and Mod+Tab for moving
between workspaces. The WM overlay (picker and focus frame, edge selection)
is drawn above top-layer surfaces such as bars.
Mouse: with Mod held the WM has the pointer; within 8 px of a separator it
selects that edge piece (resize cursor) as Mod+Ctrl+arrow would, and Mod
release ends such a hover selection. Dragging a selected edge previews it
and moves it on release (Mod+Shift+drag moves the whole straight line);
dragging a window swaps it with the window it is dropped on or moves it to
another output's workspace. A drag keeps the pointer until the button is
released. Edges snap within 12 px to halves between the neighbouring tiles,
thirds of the area and other tiles' lines; keyboard resizing stops at the
same positions when a step passes one.
Rendering: per-surface damage reaches output damage (only the changed part
of a surface is redrawn and reported to capture clients), up to four
disjoint damage rectangles per frame, opaque content drawn without
blending, the render budget no longer keeps a stale GPU time during
scanout, dmabuf feedback is refreshed only when rendering.

## Resolved (2026-12-03)

Flipped output transforms 4-7 (renderer and output management);
security-context-v1 (clients from a context get no capabilities and no
manager global, listeners outlive their creator and stop on close_fd hangup);
keyboard LEDs from the keymap's Num/Caps/Scroll Lock indicators via libinput;
absolute pointer motion mapped onto the output layout; cursor capture images
use the scale of the captured output or window instead of the output under
the pointer; a parent commit carrying a synchronized child's state waits until
that child's queued commits have latched, so both latch atomically. Test
snapshots copy the frame under one lock (the rotated-cursor timeout).

## Resolved (2026-12-01)

Surfaces and buffers: offset/attach offsets replace within a commit; fifo
barriers on synchronized subsurfaces; subsurface bookkeeping no longer keyed
by reusable ids; shm/dmabuf buffers above 16384 accepted (GPU limit enforced
at import); dmabuf `y_invert` supported; `invalid_format`, `out_of_bounds`
and plane-count errors; 33+ queued commits no longer disconnect;
`defunct_role_object`; subsurface role kept after destroy; place_above/below
edge cases; object arguments type-checked by the wire dispatcher
(`invalid_object`); shm pool resize error code; commit-timing far-future
timestamps; timed commits apply on idle outputs (busy loop fixed); buffers
shown elsewhere are not released; presentation v1 refresh under VRR; region
memory bounded.

xdg-shell and shell: zero-size anchor rects; toplevel drag follows the
pointer; fullscreen demotes the top layer only on its own output; lock
surfaces for removed outputs; `locked` sent even when the screen does not
change; configure after (un)set_maximized; reactive popups follow their
parent; layer margins only on anchored edges; second xdg_surface/role object
errors; error codes raised on the right objects; `not_constructed`; stale
serials after unmap; `invalid_size`, `invalid_resize_edge`; popup grab and
topmost checks; dialog/icon errors; `unconfigured_buffer`; window geometry
clamped and including subsurfaces; xdg-output `description`.

Input and selection: `missing_capability` for touch; seat `name` before
`capabilities`; keyboard `leave` when the focused surface is destroyed;
cursor reset when the pointer focus disappears; redundant `modifiers`
events; cursor hotspot updates; exact confinement within region and input
region; pointer-warp limited to the focused surface and the confinement;
gestures count as idle activity; idle inhibitors under opaque surfaces;
selection and drag serial/origin validation; foreign-protocol sources are
an `invalid_object` error.

Outputs and privileged: `wl_output.geometry` make and physical size (also
`zwlr_output_head.physical_size`); fresh global names for re-plugged
outputs; `ack_global_remove` validation; capture cursor sessions; capture
partial damage; `paint_cursors` for toplevel sources; capture of powered-off
outputs; output-management `already_used`, finished modes lead to
`cancelled`, custom modes; gamma tables from pipes, exact size check;
ext-workspace initial `done`; xwayland-satellite give-up withdraws the X
display. The event loop no longer hangs after a backend `Close`.

Second round (behaviour suites: focus, tiling, display, cursor, lifecycle,
stress, xwayland): new outputs adopt orphaned workspaces instead of hiding
their windows; subsurface seams at fractional scales; unchanged commits no
longer present frames; no frame callbacks behind the lock; linear scene
layout (thousands of subsurfaces no longer stall other clients); button
releases only go to the client that got the press; cursor drawn on every
output it overlaps; cursor sessions report the hotspot position, enter on
overlap, work for toplevel sources, and go silent while locked;
xwayland-satellite supervised via pidfd (also in the embedded server).

Added 2026-12-02: keyboard-shortcuts-inhibit (privileged:
`shortcuts-inhibit`; active only while its surface has keyboard focus
and the session is unlocked; only bindings marked `--inhibitable` are
passed to the client, everything else, including `--locked` bindings, keeps
working) and xdg-foreign v2 (unprivileged; random 128-bit handles; imports
parent a toplevel via the same parent hint as xdg_toplevel.set_parent,
revoked when the export, its toplevel or its client goes away).

Added 2026-12-02: `wm-tiles` replaces `wm-tree` (tabs, nested splits and
the resize mode are gone): automatic placement (split the largest tile along
its longer side), neighbours absorb closed tiles, grid-art templates with
persistent tiles, nearest-centre navigation, and edge editing without a key
mode (Mod+Ctrl+arrow selects the edge on that side; with an edge selected,
Mod+arrow walks edges, Mod+Shift+arrow moves it or grows/shrinks the
selection, Mod+R rotates, Mod+Ctrl+arrow returns to a window). The selected
edge is drawn in `Arrangement::overlay`, above windows. Arrow keys no longer
move the hidden tile focus while a window is fullscreen.

Changed 2026-12-04 in `wm-tiles`: templates are gone. A new window splits
the focused tile along its longer side (the largest tile once the focused
one would drop below twice the minimum size); a closed tile goes to the
side with the fewest neighbours that fit, ties to the most recently
focused, which also takes the focus. Edges are selected per segment
between any two junctions (T or crossing); Mod+Ctrl+arrow selects exactly
the window's side. A selection moves smoothly when no window on either side
overhangs it; when exactly one window on one side overhangs it, flush with
one of its ends, Mod+Shift+arrow towards that window pushes the edge
through it in one jump (that window keeps the rest, the other side grows
across). Selections that can do neither are skipped when walking or
growing. Every real pointer motion is reported to the WM, so moving inside
the window an edge was taken from returns focus to it.

Resolved 2026-12-02 from the deviations list: dmabuf surface feedback gets a
scanout tranche (the display device and the primary plane's opaque formats
that the renderer imports) while the surface fills a fullscreen window
covering an output, re-sent whenever that changes; `wl_surface.set_opaque_region`
is honoured (ARGB buffers whose opaque region covers the surface scan out
directly, count as occluders, and hide idle inhibitors); occlusion culling of
ops hidden by opaque ones; presentation feedback sets `zero_copy` for buffers
scanned out directly; `preferred_buffer_transform` is sent (the outputs'
transform when they agree); relative motion frames only the wl_pointers that
got relative events; stale `/tmp/.X*-lock` files (dead pid, display socket
free) are replaced; key repeat rate and delay are `Config::repeat`.

Also 2026-12-02: window management. Mod+arrow and Mod+Ctrl+arrow continue on
the next output (nearest window or edge to where the move enters it; ties go
to the window focused last); an edge has the focus (no window is focused or
activated, keys go nowhere, the pointer moves to the edge); in edge mode
Mod+arrow along a line continues on the line it ends against, the opposite
arrow goes back, Mod+Shift+arrow along grows or shrinks the selection like a
text selection and shrinks the other end where the line ends; Mod+R and
Mod+Shift+R turn the two sides of an edge clockwise and counterclockwise,
Mod+M swaps them; Mod+Shift+Ctrl+arrow is gone. Nothing is drawn between or
around windows: no titles (text rendering, pango and cairo are gone), no
separators; holding the modifier frames the focused window in the overlay and
takes the pointer from all clients (pointer constraints lifted until release).
Children no longer inherit `RUST_LOG`.

Removed with the dropped protocols: the wlr-data-control v1 offer leak,
virtual keyboard/pointer stuck keys and buttons, virtual-pointer relative
motion, unsealed virtual keymaps, wlr-foreign-toplevel minimize/maximize
stubs.
