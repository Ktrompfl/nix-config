# getaway-tests

Conformance and robustness tests for the getaway Wayland server. The
compositor runs in-process on its own thread (`server::embed`) with a
scripted headless backend; tests talk to it over a real Unix socket using
a dynamic client that is driven by the protocol XML in `PROTOCOL_DIR`.

Run from the devshell (needs a Vulkan device with a DRM render node):

    cargo test -p getaway-tests                 # everything
    cargo test -p getaway-tests --test xdg      # one area
    GETAWAY_TEST_LOG=trace cargo test ... -- --nocapture

## Pieces

- `Compositor::new()` / `Compositor::with(Options { .. })` starts a server
  with one 800x600 output by default and the tiling wm without borders or
  titles. Options: `outputs`, `caps` (privilege by executable name),
  `manual_vblank`, `cursor_plane` (64x64 hardware cursor plane),
  `config` (per-output `OutputConfig`), `settings` (the configuration file:
  bindings, theme, `xwayland`, which supervises `xwayland-satellite` from
  `PATH`). Dropping it
  stops the server and fails the test if the server panicked or returned an
  error.
- `comp.input(InputEvent)` / `comp.inputs(..)` / `comp.inject(Event)` feed
  backend events and return once the server has taken them; follow with a
  client roundtrip before asserting on client-visible effects.
- `comp.command(&["focus", "left"])` sends a command to the control socket;
  `comp.configure(text)` replaces the configuration file and reloads it.
- `comp.add_output`, `add_output_info`, `change_output` (mode changes;
  configure also reports `Changed` like KMS), `remove_output`,
  `session(active)` (VT switch), `vblank(output)` / `wait_pending` (with
  `manual_vblank`), `pixel(output, (x, y))` (last presented frame including a
  plane cursor; the cursor starts at the output centre), `composited_pixel`
  (the same frame before the plane cursor is overlaid), `plane_cursor`,
  `frame_size`.
- `Client`: `send(obj, "request", args![..])` returns the id of a created
  object (new_id arguments are allocated automatically and must be omitted
  from `args!`); `bind`, `bind_latest`, `roundtrip`, `ok` (roundtrip that
  must succeed), `wait(pred)`, `find`, `last`, `count`, `mark`/`since`,
  `expect_error(obj, "interface", "enum.entry")` for fatal protocol
  errors, `raw(bytes, fds)` for malformed traffic. Event arguments are read
  with `int/uint/fixed/str/obj/array/words/fd`.
- `util`: `Globals`, `Window::new` (maps a toplevel and waits for its frame
  callback), `Window::unmapped` + `map_nowait` (for hidden windows, which
  get no frame callbacks), `Shm::buffer`, `memfd`, `Seat`, input
  constructors.
- `Client::reuse_ids` opts into libwayland-style id reuse after `delete_id`;
  by default ids are never reused so event lookups by id stay unambiguous.

Not simulated: KMS modesetting/planes and libinput (no vkms or uinput in
the build environment); those still need a real-hardware check.

## Conventions

- One file per protocol area in `tests/`. Name tests after the behaviour
  they require, not after the bug they caught.
- A test asserts what the specification requires. Tests for open items
  in `../ISSUES.md` fail until the item is fixed.
- Misbehaving-client tests check the specific error (object and code), and
  that the server keeps serving other clients (`comp.alive_and_serving()`).
