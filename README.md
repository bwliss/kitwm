# Kit

Kit is a Rust Wayland compositor built on [Smithay](https://github.com/Smithay/smithay),
targeting 1:1 behavioural parity with the C `mangofx-hyprlandish-fork` while
replacing its wlroots/scenefx foundation.

- `kitwm` — the compositor binary.
- `glint` — the sibling `libglint` repository, built as `libglint.so`
  (Material 3 Expressive UI renderer, shapes, typography, motion, layout,
  input/accessibility and effect geometry; Vulkan renderer adapter).
- `kit-config` — mango-compatible configuration parser.
- `kit-layout` — pure layout geometry.
- `kit-ipc` — mango-style Unix-socket IPC.
- `talkit` — the IPC client (the old name `mmsg` is gone).

The C fork remains in `../mangofx-hyprlandish-fork` as the reference and
fallback until parity is proven. Nothing here installs over `/usr/local/bin/mango`.

## Foundations

- Smithay pinned to the exact revision niri uses
  (`54cf9c10fe214066f2e69f43784aafde0d921682`). The API is not allowed to float.
- Niri's renderer/effects code is adapted under GPL-3.0-or-later; see `NOTICE`.
- Scenefx's blur algorithm is MIT; see `NOTICE`.
- Mango's configuration and IPC semantics are the compatibility target.

## Build

KitWM expects a sibling checkout of `https://git.buwryy.net/bwliss/libglint`
at `../libglint`:

```sh
cargo build --workspace
```

### Glint features

`libglint`'s `compositor` feature pulls in Smithay and the vendored Vulkan
renderer for KitWM. Native clients such as Bwliss that only need the UI
renderer and C ABI loader use defaults (`client`) without `compositor`:

```toml
glint = { path = "../libglint", default-features = false, features = ["client"] }
```

## Run nested

```sh
./target/debug/kitwm -c gtk3-demo
```

This opens an SDL3 window (Vulkan presentation on the SDL3 Wayland/X11
surface) and starts a nested Wayland socket. The compositor never touches the
live session.

The primary nested path requires hardware Vulkan and SDL3 (`libSDL3`). On
machines without hardware Vulkan, the legacy Smithay/winit GLES fallback is
still available by building with `--features winit-gles` and setting
`KIT_GLES=1`; it is opt-in so the default build does not link winit.

## Run on a DRM output

Kit acquires the GPU through libseat (logind on a normal desktop, or seatd on a
minimal system). Start it from its own VT, not from inside another graphical
session:

```sh
kitwm --drm --xwayland-display 2
```

`--xwayland-display` avoids colliding with an existing X server. Input devices
and DRM master are scoped to the active session; VT switches pause rendering
and the compositor resumes automatically. Root is not required. For a
development VM without logind/seatd, `KIT_DRM_DIRECT=1` keeps the old direct
open path, but that needs the device permissions and DRM master.

Session locking is `ext-session-lock`. The shell owns the lock client; if that
client dies while the screen is locked, Kit keeps the screen covered and shows
a compositor-drawn PAM password prompt instead of unlocking.

## Status

A working nested vertical slice:

- SDL3 nested host window (+ opt-in legacy winit/GLES fallback), xdg-shell, layer-shell, xdg-decoration;
- per-output tags and master-stack / vertical / dwindle / scroller /
  vertical-scroller / monocle layouts, with gaps from the config;
- `kit-config` parses the live mango config tree (400 entries, 153 binds);
- config-driven key bindings and a small dispatcher;
- `kit-ipc` and `talkit` (`get version`, monitors, clients, tags, `dispatch`);
- `glint` CPU masks and shader sources; the Vulkan renderer from
  `smithay-renderer-vulkan` is vendored, patched to the pinned Smithay, and its
  141 tests pass.

Implemented: DRM backend via libseat (logind/seatd, unprivileged) with VT
pause/resume, Vulkan scanout readback path, XWayland, layer-shell with
compositor-side blur, ext-session-lock with PAM fallback, per-window and
per-layer Kawase blur, Python configuration with live reload and event
expressions, titlebars/borders/shadows/genie, workspace slide/fade
transitions, open/close animations, game_mode, fractional scaling,
screencopy (`ext-image-copy-capture` + `wlr-screencopy`), most shell
protocols (foreign toplevels both flavours, ext-workspace, xdg-activation,
idle notify/inhibit, data-control + primary selection, dmabuf, tearing
control, shortcuts-inhibit, pointer gestures/relative pointer), Hyprland
focus-grab and toplevel-export for Lucid, all 14 layouts, and IPC
`get`/`dispatch`/`watch` (watch streams deduplicated state).

Known gaps (honest list):

- Single output only. No multi-monitor support yet.
- No `virtual-keyboard`, no colour-management/HDR output.
- Tearing preference is stored, but the DRM flip path cannot tear yet
  (legacy page-flip with deferred wait; async flip not implemented).
- App parity is good but not perfect: OBS screen capture preview is black
  (dmabuf screencopy works for stills/grim; the live preview path is not
  diagnosed), and early Vulkan/SDL/winit apps needed seed-size handling
  that is still being shaken out app by app.
- Animations are close to Hyprland's model (animated goal/current rects,
  stretch-then-crop rendering, real-time backdrop blur) but not pixel
  perfect: genie warps are approximations, close uses a one-time
  whole-frame capture (the only snapshot in the tree), and layout-driven
  resizes stretch client buffers briefly until the client commits.
- Stability: the DRM session is daily-driven, but the stack is early.
  Quickshell on Vulkan can deadlock inside the NVIDIA driver (shell-side;
  the autolaunch therefore uses OpenGL), and VT switching depends on the
  session backend cooperating (libseat, with logind/ioctl fallbacks).
- Shadows: exterior falloff is correct; client-drawn CSD shadows plus the
  compositor shadow can still double up at window junctions.

Kit is developed against a live native DRM session at 120Hz; nested runs
remain the fastest way to iterate.

To talk to a nested instance:

```sh
KIT_INSTANCE_SIGNATURE=/run/user/1000/kit-<pid>.sock \
  ./target/debug/talkit get all-monitors
```
