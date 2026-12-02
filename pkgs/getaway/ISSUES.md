# getaway: known issues

Spec audit of 2026-12-01 against the protocol XML in `pkgs.getaway.protocols`,
extended by the test suite in `tests/` (727 tests, all passing). Every fixed
item below is covered by a test that asserts the spec-correct behaviour.

Scope (decided 2026-12-01): desktop tiling only. Out of scope: touch,
tablets, text-input/input-method, stacking/floating window management,
native X11 (xwayland-satellite covers it), color management (later, if
needed). Kept extras: profiling, output mirroring, gamma control, output
power. Dropped: the nested backend (the test harness replaces it) and the
legacy duplicates wlr-data-control, wlr-foreign-toplevel-management, KDE
server-decoration, wlr virtual-pointer and zwp virtual-keyboard.

## Open

### Deviations and stubs (spec-permitted, but worth knowing)

- A synchronized subsurface that still has queued commits (fence or
  timestamp) gets the parent's cached state appended to its own queue, so
  that child loses atomicity with the parent commit (surface.rs).
- The 33rd and later queued commits are merged into the last queued one
  instead of being kept separately (bounded memory, same final state).
- A toplevel attached with xdg-toplevel-drag follows the pointer but keeps its
  tile and is not raised.
- `wl_surface.set_opaque_region` ignored; no occlusion culling. Idle-inhibit
  visibility only considers fully opaque buffers above the inhibitor.
- A `wl_buffer` destroyed while an `xdg_toplevel_icon_v1` still holds it is dropped from the
  icon instead of raising `no_buffer`: Wine's Wayland driver (11.x) does exactly that whenever a
  window's icon changes, which disconnected every Proton Wayland game at startup.
- `wp_content_type_v1` stored, never used.
- dmabuf surface feedback ignores the surface (no scanout tranche, never
  re-sent); `set_sampling_device` only checks the size.
- `preferred_buffer_transform` never sent.
- presentation feedback never sets `zero_copy`, even on direct scanout.
- presentation-time: the frame count is used as MSC when the backend has none.
- xdg_wm_base `ping` is never sent; hung clients are not detected.
- `xdg_toplevel.set_parent`, xdg-dialog modality, toplevel icons and the
  system bell are accepted (with all spec errors) but do not affect policy.
- wlr-output-management: flipped transforms 4-7 fail; `test` checks each
  output alone, not cross-output CRTC limits; custom modes are passed to the
  backend, which picks the nearest connector mode.
- ext-workspace: groups have no capabilities, workspaces only `activate`.
- Keyboard repeat rate and delay are compiled in.
- Windows hidden behind the session lock get no frame callbacks until
  unlock, including windows mapped while locked.
- Cursor capture sessions size the cursor image with the scale of the output
  under the pointer; with mixed output scales positions can be off by a
  pixel at output edges.
- Pointer relative motion sends `wl_pointer.frame` to every pointer of the
  client, including ones that got no relative event.
- A new pointer constraint is accepted while a defunct oneshot constraint
  object still exists (wlroots raises `already_constrained`).
- xwayland: stale `/tmp/.X*-lock` files are skipped, not cleaned.

### Design

- Privileged protocols are gated by the client's `/proc/<pid>/exe` basename
  (client.rs); spoofable by renaming a binary or pid races. Replace with
  security-context-v1 or socket-based privilege.

### Missing protocols in scope

- security-context v1 (sandboxed clients; replaces exe-name gating)
- drm-lease (only if VR is ever needed)

### Test suite

- `cursor_on_a_rotated_output_is_placed_in_logical_coordinates` timed out
  once in a full parallel run (3 s deadline over ~480k locked pixel reads per
  snapshot); it passes alone and in reruns.

### Untested by the harness

- KMS specifics (direct scanout, plane assignment, gamma blobs, VT switch),
  libinput event coverage (absolute pointer motion and keyboard LEDs are still
  unsupported), xwayland-satellite supervision. The headless backend renders
  into memory, so these need a real-hardware check.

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
`caps::SHORTCUTS_INHIBIT`; active only while its surface has keyboard focus
and the session is unlocked; only bindings marked `.inhibitable()` are
passed to the client, everything else, including `always` bindings, keeps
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

Removed with the dropped protocols: the wlr-data-control v1 offer leak,
virtual keyboard/pointer stuck keys and buttons, virtual-pointer relative
motion, unsealed virtual keymaps, wlr-foreign-toplevel minimize/maximize
stubs.
