# Kit — agent checkpoint

State as of Dec 2026. Read this before touching engine code.

## What this is

One repo: `kitwm` (compositor) + `copland` (render/effects lib) + `kit-layout`,
`kit-ipc`, `talkit`, vendored `smithay-renderer-vulkan` under `third_party/`.
Forgejo `buwryy/kitwm` is canonical; GitHub is a mirror only.

## Daily-driver facts (do not break)

- Installed: `/usr/local/bin/kitwm` + `/usr/local/bin/talkit` from release
  builds of this tree. SDDM session `Kit` runs `kitwm --drm`.
- Panel: eDP-1 1920x1080@120 on Intel card1 (scanout), Vulkan renders on the
  NVIDIA render node. GBM zero-copy PRIME present with probe + permanent
  readback fallback. DRM card is picked by connected connector, never assume
  card0. Render device is independent of scanout card.
- User config: `~/.config/kit/config.py` (Python, live-reloads on mtime).
  Lucid Settings writes `lucid_overrides.py` (settings) and
  `lucid_binds.py` (keybinds), both imported last by config.py's snippet —
  never hand-edit those two files, edit config.py or Settings.
- Shell autolaunch must stay on the NVIDIA OpenGL path
  (`~/.config/lucid/launch-shell-intel-gl.sh` Kit branch): Qt Vulkan
  deadlocks in the NVIDIA driver, Intel EGL falls to llvmpipe. Do not
  "fix" this back to Vulkan auto-detect without testing a full session.

## Invariants (hard-won, do not regress)

- Blur is realtime: backdrop caches are version-exact only. No age reuse,
  no stretched patch reuse during animations/transitions. The one allowed
  snapshot is close (windowsOut texture), captured whole-frame once.
- Render order per window (Hyprland): shadow -> backdrop blur -> client
  surface (rounding clip in clip space) -> border/titlebar. Content draws
  at natural texel alignment via the shader clip rect; never crop-resample
  the source rect (that softens text at fractional scales). Only an axis where
  a moving frame is still larger than the new content is stretched to fill it.
- The opening animation starts with a window's first drawn frame, and the other
  tiles only make room then. Closing windows leave the layout at once.
- Animations ease frame rects (goal/current model, Hyprland windowsMove
  semantics): layout changes retarget mid-flight, manual drags/resizes are
  direct (animate_manual_resizes=false in the reference config).
- Tiled windows never exceed their cell. Grids widen tracks for minimum sizes
  when they fit; otherwise the content is scaled. Dialogs and fixed-size
  windows float (`window_wants_float`), a rule's `floating` overrides that.
  A tiled window only floats after a drag passes the threshold.
- Windows sized by the layout get the xdg tiled states, and are reminded of
  their size if they resize themselves (`hold_layout_size`). Client surface
  coordinates go through `surface_point_on_screen`: a window may be drawn
  stretched or have a shadow inset, so never just add them to the frame.
- Refresh rate changes come in through wlr-output-management
  (`handlers/output_management.rs`) and are applied in the DRM loop. The
  output is named after its connector. Confirming, undoing and saving a rate
  is the shell's job.
- Binding lookup is last-wins. Backdrop patch captures are sequential
  per entry (band-unified capture erases same-band surfaces).
- DRM presents through tiled GBM buffers (`scanout.rs`). Asking for LINEAR only
  puts NVIDIA on the slow CPU readback path; check the log for "zero-copy".
- XWayland needs its key: the DRM session publishes `DISPLAY` and `XAUTHORITY`
  to systemd/D-Bus (`publish_x11_env`), since the shell launches apps through
  systemd and passes only `DISPLAY` itself. Nested instances must not publish.
- Input is flushed to clients right after dispatch, never only at the end of a
  frame: drawing can block on the GPU. Client cursor images are drawn at their
  hotspot (Roblox's shift lock icon is one).
- A Wayland app hides in the tray by committing a null buffer (Discord) and later
  commits without one to ask for a new configure. `xdg_shell::handle_commit` must
  not send that configure in the hiding commit, or the app waits for it forever.
  Hidden and minimized windows never get the focus.
- X11 windows may ask for fullscreen before they map (GPU Screen Recorder's
  overlay), and invisible probe windows are answered with the output's centre.
- Nothing may read the disk while a frame is drawn. App icons and names are looked
  up by `appicon::load_in_background`.
- VT switching goes libseat -> logind SwitchTo -> VT_ACTIVATE, all logged.

## Reference material

- `references/hyprland/` — sparse clone of hyprwm/Hyprland, gitignored.
  Behaviour questions answered there first (animation tree, geometric
  animated vars, render order, squish/resize semantics).
- User's tuned values live in `~/.config/hypr/custom/general.lua`;
  Hyprland speed converts as ms = speed * 100.

## Build / test

```sh
cargo test -p kitwm            # 75 tests
cargo build --release -p kitwm -p talkit
```

Nested: `kitwm --socket kit-test9 --window-size 1280x800` inside a session,
apps via `WAYLAND_DISPLAY=kit-test9`, IPC socket is `kit-<pid>.sock`
(not the Wayland socket). No pointer/keyboard injection exists — input
paths are code-audited, visuals verified with grim from inside the session.

## Known flaws (see also README)

- OBS live preview black (stills/grim via screencopy work).
- Genie warp and close shrink are approximations of Hyprland's.
- CSD client shadows can double with the compositor shadow at junctions.
- Single output only; no virtual-keyboard; no HDR/colour-management.
- Early Vulkan/SDL/winit apps are sensitive to seed configure sizes.
