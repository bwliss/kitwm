# Full Parity Sweep Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make KitWM a daily-driver replacement for the mangofx-hyprlandish fork: screenshots/screencast, full IPC + watch, fractional scaling, shell protocols, remaining layouts, game_mode, open/close animations, gestures, overview/switcher/groups/scratchpad, Hyprland focus-grab + toplevel-export for Lucid, and layer-shell blur — all tested on the real GPU nested path and in the VM, with captures dumped from inside Kit only.

**Architecture:** Smithay (pinned rev `54cf9c1`) provides most protocol states; missing ones (ext-workspace, tearing, wlr-screencopy, hyprland focus-grab/toplevel-export) are hand-rolled globals over `wayland-protocols`/fork XML types in new handler modules. Rendering stays manual-pass (wallpaper → per-window local blur → layers → chrome → genie → fade → cursor) in both DRM and nested Vulkan loops; layer surfaces are drawn for the first time in the Vulkan paths, with the same capture-blur-clip pattern as windows. Fractional scaling threads one `scale: f64` from the Smithay `Output` through the manual loops; layout/input already work in logical space.

**Tech Stack:** Rust, Smithay pinned, vendored smithay-renderer-vulkan (Abgr8888 capture), Python config (`python/kitwm/__init__.py`), `wayland-scanner` for custom protocol codegen if needed.

**Spec:** user request 2026-12-09 (this session) + `docs/parity.md` inventory + fork sources in `../mangofx-hyprlandish-fork` (read-only reference).

## Global Constraints

- Multi-monitor stays out of scope (no test device). Single-output semantics where a mango dispatcher assumes several.
- Screenshots are the shell's job; Kit only serves the screencopy protocols. No file pickers in Kit; portal backend choice (wlr/kde/gnome) is the user's.
- Virtual keyboard: skip (user decision). Shortcuts-inhibit: implement.
- Never screenshot the host desktop. Captures come from inside Kit (QEMU monitor screendump in VM; grim against Kit's own socket nested on host).
- Live mangowm session must not be altered. VM guest stays the DRM test bed.
- Config is Python; mango `.conf` compatibility is not a goal.
- Existing uncommitted work (local per-window blur, supersampled masks) stays in the same tree; this plan builds on it.

## Review Focus

- Screencopy requested mid-frame or after output resize: expect the last presented frame at the new size, never a torn mix of two frames.
- Layer blur with xray on: layer backdrop must be wallpaper-only even over a window; with xray off it must include windows below the layer band, clipped to the layer rect.
- Fractional scale 1.25/1.5: blur capture offsets and corner radii must scale with output, not drift by a pixel at edges.
- IPC watch subscriber disconnects mid-stream: server must not wedge or leak the connection thread.
- Game mode on a focused gaming window: no shadow/border/rounding/blur/animation for that window only; other windows keep eyecandy.

---

### Task 1: Layer drawing + layer-shell blur

**Files:**
- Modify: `crates/kitwm/src/scene.rs` (new `draw_layers`), `crates/kitwm/src/drm.rs` (call sites after wallpaper pass for Background/Bottom, after windows for Top/Overlay), `crates/kitwm/src/winit_vk.rs` (same), `crates/kitwm/src/settings.rs` (`Effects.blur_layers`, `blur_layer_xray`), `python/kitwm/__init__.py` (`blur(layers=, layer_xray=)`), `docs/configuration.md`
- Test: VM layer-shell client screenshot (checkerboard behind a translucent panel)

**Interfaces:**
- Consumes: `capture_target_region` (scene.rs:970), `NativeBlur::render`, `layer_map_for_output(output).layers_on(band)`, `layer_geometry(layer)`, layer `render_elements`.
- Produces: `pub fn draw_layers(renderer, target, state, output, band: Layer, wallpaper_blur: Option<&VulkanTexture>, blur: &mut NativeBlur) -> anyhow::Result<()>`; settings keys `effects.blur_layers: bool` (default false), `effects.blur_layer_xray: bool` (default false); `get blur` IPC echoes both.

- [ ] Step 1: Write failing test: layer client mapped in nested/VM shows panel (today: invisible in Vulkan paths).
- [ ] Step 2: Run VM nested test, confirm layer absent.
- [ ] Step 3: Implement `draw_layers` mirroring `draw_windows_local_blur` per-layer loop (capture region behind layer rect unless xray, blur, clip to rect, draw elements at rect loc with output scale). Wire both loops at the band call sites. Perf: skip entirely when `blur_layers` off and draw layers plain; when on, one capture+blur per visible layer surface only.
- [ ] Step 4: Run VM screenshot: blurred checkerboard visible through translucent panel, sharp outside; xray on ignores a window under the panel.
- [ ] Step 5: Settings/python/docs + `cargo test --workspace` green.

### Task 2: Protocol bundle (Smithay states)

**Files:**
- Modify: `crates/kitwm/src/state.rs` (state fields + init), `crates/kitwm/src/handlers/*` (new modules), `crates/kitwm/src/input.rs` (relative motion/gesture sends, shortcuts-inhibit gate)
- Test: `weston-info`-equivalent via a small probe client or `wayland-info` if present; unit tests where pure

**Interfaces:**
- Consumes: Smithay states inventoried 2026-12-09 (`FractionalScaleManagerState`, `ViewporterState`, `SinglePixelBufferState`, `AlphaModifierState`, `PresentationState`, `CursorShapeManagerState`, `PointerConstraintsState`, `RelativePointerManagerState`, `PointerGesturesState`, `KeyboardShortcutsInhibitState`, `PrimarySelectionState`, ext+wlr `DataControlState`, `IdleNotifierState`, `IdleInhibitManagerState`, `XdgActivationState`, `ForeignToplevelListState`, `DmabufState`, `DrmSyncobjState` where available).
- Produces: globals advertised in `Kitwm::new`; foreign-toplevel handles created/destroyed with windows (mapping stored on `ClientEntry`); activation tokens wired to focus; idle notify driven from input timestamps, inhibit state stored.

- [ ] Step 1: Probe client lists globals on a nested instance (baseline missing list).
- [ ] Step 2: Add states + minimal handlers one protocol at a time, building after each.
- [ ] Step 3: Wire lifecycle hooks: toplevel create/destroy in add/remove_window; activation request → focus unless inhibited window; idle timers from last input event (`state.rs` input paths); shortcuts-inhibit checked before binding dispatch.
- [ ] Step 4: Probe client again: all globals present; clipboard via wl-copy/wl-paste round-trip inside Kit.
- [ ] Step 5: `cargo test --workspace` green.

### Task 3: Screencopy (ext-image-copy-capture + wlr-screencopy), async

**Files:**
- Create: `crates/kitwm/src/handlers/screencopy.rs`
- Modify: `crates/kitwm/src/state.rs` (pending capture list), `crates/kitwm/src/drm.rs` + `winit_vk.rs` (fulfill after present/readback), `crates/kitwm/src/scene.rs` (capture helper reuse)
- Test: host `grim` against nested Kit socket; `wf-recorder` smoke test

**Interfaces:**
- Consumes: `ImageCopyCaptureState`, `OutputCaptureSourceState` (constraints: output physical size; shm Argb8888/Xrgb8888; dmabuf when renderer advertises), `capture_target_region`/target texture after frame render.
- Produces: `Kitwm.pending_captures: Vec<PendingCapture>` fulfilled at end of the same frame's render (last presented frame, never blocking the loop); wlr-screencopy manager global v1 with shm (+dmabuf if import path proves out) `buffer`/`flags`/`ready` events.

- [ ] Step 1: Failing test: `grim -g 200x100+0+0 out.png` against nested Kit fails (no protocol).
- [ ] Step 2: Implement ext-image-copy-capture handler: constraints callback, session store, frame callback → enqueue pending capture (non-blocking; buffer imported as texture, `frame.capture_into` from live target at fulfill time, then `frame.success`).
- [ ] Step 3: Implement wlr-screencopy global with the same fulfill path (copy request → pending capture → buffer event + ready).
- [ ] Step 4: `grim` dump from inside Kit matches the nested window content; resize output mid-capture doesn't tear.
- [ ] Step 5: `cargo test --workspace` green.

### Task 4: Fractional scaling

**Files:**
- Modify: `crates/kitwm/src/settings.rs` (`appearance.scale: Option<f64>`), `crates/kitwm/src/drm.rs`, `crates/kitwm/src/winit.rs`, `crates/kitwm/src/winit_vk.rs`, `crates/kitwm/src/scene.rs`, `genie.rs`, `cursor.rs`, `lock_screen.rs`, `python/kitwm/__init__.py` (`appearance(scale=)`)
- Test: nested at scale 1.25 screenshot; protocol probe shows fractional-scale preferred_scale

**Interfaces:**
- Consumes: `Scale::Fractional(f64)` on Smithay `Output`; `FractionalScaleState::set_preferred_scale` per surface on enter/configure; `ViewportCachedState` in `window.render_elements` (Smithay applies).
- Produces: one `scale: f64` threaded through manual loops replacing `Scale::from(1.0)` sites; DRM logical size = mode/scale; nested host window physical = logical×scale.

- [ ] Step 1: Failing check: nested scale 1.25 config ignored, everything renders 1:1.
- [ ] Step 2: Output scale from settings (default 1.0); fractional/viewporter globals from Task 2 already present.
- [ ] Step 3: Thread scale through the 22 hardcoded sites + wallpaper dest + capture sizes; blur tex/target ratio mapping already generalizes.
- [ ] Step 4: Screenshot at 1.25: window fills logical area, blur aligned, no 1px drift at borders.
- [ ] Step 5: `cargo test --workspace` green.

### Task 5: IPC watch + full dispatcher set

**Files:**
- Modify: `crates/kit-ipc/src/server.rs` (watch dedup + push), `crates/kitwm/src/state.rs` (`dispatch_binding`, `ipc_get` additions: layouts, all-layers, all-devices, keyboardlayout caps, cursorpos), `crates/talkit/src/main.rs` (unchanged expected), `docs/ipc.md`
- Test: `talkit watch all-tags` streams changes only; dispatch smoke tests per action group

**Interfaces:**
- Consumes: existing `EventBus` publish in `genie::notify_done`; publish points `add_window`/`remove_window`/`switch_tag`/`set_focus`.
- Produces: watch streams for all-tags/all-clients/all-monitors/genie with dedup; dispatchers from the 105-name list mapped to real state ops (monitor/physical ones degrade to logged no-ops on single output, honestly).

- [ ] Step 1: Failing test: two identical polls emit duplicates; `dispatch movewindow` trace-logs unimplemented.
- [ ] Step 2: Watch: dedup consecutive identical payloads in `watch_client`; publish genie/tag/focus events via EventBus at existing hooks.
- [ ] Step 3: Dispatchers in groups: window/focus, tag/view, layout (setlayout/incnmaster/setmfact/incgaps/togglegaps…), spawn variants, setoption bridge to settings, setkeymode/switch_keyboard_layout stubs tied to keymap state.
- [ ] Step 4: Smoke-test each group via talkit against nested instance.
- [ ] Step 5: `cargo test --workspace` green; update `docs/ipc.md`.

### Task 6: Remaining layouts

**Files:**
- Modify: `crates/kit-layout/src/lib.rs` (+ new modules grid/deck/fair/center), `crates/kit-layout/src/tests.rs`, `crates/kitwm/src/settings.rs` (layout name parsing), `crates/kitwm/src/view.rs` (per-tag layout state if missing)
- Test: `cargo test -p kit-layout`

**Interfaces:**
- Consumes: existing `arrange_placements` signature and `LayoutKind` enum (kit-layout/lib.rs:183).
- Produces: `LayoutKind::{Grid, Deck, CenterMaster, RightMaster, Fair, VerticalFair}` with mango-matching geometry (fork `src/layout/{horizontal,vertical}.c`, `arrange.c` layouts table), names `grid/deck/center/right/fair/vertical-fair` accepted by settings.

- [ ] Step 1: Failing geometry tests per layout (placements for 1, 2, 5 clients).
- [ ] Step 2: Implement geometry in kit-layout only.
- [ ] Step 3: Wire names in settings parsing; `cargo test -p kit-layout` + workspace green.

### Task 7: game_mode per-window eyecandy kill-switch

**Files:**
- Modify: `crates/kitwm/src/view.rs` (`ClientEntry.game_mode/game_style`), `crates/kitwm/src/decor.rs` (`effective()` hard override after fullscreen block), `crates/kitwm/src/settings.rs` (`RuleConfig.game_mode`, `WindowStyle.game_mode` + both merge lists), `crates/kitwm/src/state.rs` (rule apply, `on()` setter, dispatcher), `crates/kitwm/src/scene.rs` (skip blur patch for game windows), `python/kitwm/__init__.py` (`rule(game_mode=…)`, `on(..., game_mode=…)`)
- Test: VM screenshot: game window sharp-edged unblurred, neighbour window still blurred

**Interfaces:**
- Consumes: fullscreen hard-override pattern in `effective()` (decor.rs:238).
- Produces: `game_mode: bool` on rules/styles/events; dispatcher `togglegamemode [on|off|toggle]`; effective radius/border/shadow forced off, blur patch skipped, animations skipped (Task 8 hook).

- [ ] Step 1: Failing test/screenshot: rule `game_mode=True` window still blurred.
- [ ] Step 2: Implement plumbing above.
- [ ] Step 3: VM screenshot verifies exemption; `cargo test --workspace` green.

### Task 8: Open/close animations (Hyprland-grade curves)

**Files:**
- Modify: `crates/kitwm/src/settings.rs` (`open_curve/close_curve: [f64;4]`, durations exist as `open_ms/close_ms`), `crates/kitwm/src/state.rs` (opened_at stamp, closing retention list), `crates/kitwm/src/view.rs`, `crates/kitwm/src/scene.rs` (alpha/scale consume), `crates/kitwm/src/workspace.rs` (reuse `bezier`)
- Test: VM capture sequence during map/unmap; unit tests for curve sampling

**Interfaces:**
- Consumes: `workspace::bezier(curve, t)`, per-window `content_alpha` in scene loops, genie_minimized retention pattern.
- Produces: `ClientEntry.opened_at: Option<Instant>`, `Kitwm.closing: Vec<(Window, Instant)>`; close keeps window mapped (content only, no input) until curve completes; game_mode windows skip.

- [ ] Step 1: Failing check: window pops instantly (no fade).
- [ ] Step 2: Settings curves in Python `effects(open_curve=…)`.
- [ ] Step 3: Stamp-on-map, retain-on-close, consume alpha (+optional scale) in scene loops.
- [ ] Step 4: VM frame sequence shows fade; `cargo test --workspace` green.

### Task 9: Hyprland focus-grab + toplevel-export (Lucid)

**Files:**
- Create: `crates/kitwm/src/handlers/hyprland.rs` (+ generated protocol types from fork XMLs in `../mangofx-hyprlandish-fork/protocols/`)
- Modify: `crates/kitwm/src/state.rs` (grab registry, focus intercept), `crates/kitwm/src/input.rs` (press interception), `crates/kitwm/src/handlers/mod.rs` (foreign handle → window map for export)
- Test: probe client implementing grab dismiss + ScreencopyView-style copy against nested Kit

**Interfaces:**
- Consumes: fork semantics (`focus-grab.c`: pending→commit, root-surface match, `cleared` on outside press/copy-focus; `toplevel-export.c`: v2 `capture_toplevel_with_wlr_toplevel_handle`, shm `copy` renders surface tree via existing genie capture path).
- Produces: globals `hyprland_focus_grab_manager_v1`, `hyprland_toplevel_export_manager_v1` v2; `cleared` events; export frames with 33ms cache like fork.

- [ ] Step 1: Failing probe: globals missing.
- [ ] Step 2: Generate/bind protocol types (wayland-scanner codegen committed under handlers/ or build.rs).
- [ ] Step 3: Focus-grab registry + input/focus hooks.
- [ ] Step 4: Toplevel-export via foreign handle map + offscreen surface-tree capture + CPU readback into shm.
- [ ] Step 5: Probe dismiss + preview copy works; `cargo test --workspace` green.

### Task 10: Ext-workspace + tearing (custom, small)

**Files:**
- Create: `crates/kitwm/src/handlers/ext_workspace.rs`, `tearing.rs` (or fold into hyprland.rs-style module)
- Modify: `crates/kitwm/src/state.rs` (tag change → workspace update events)
- Test: probe client receives workspace list matching tags; activate switches tag

**Interfaces:**
- Consumes: `wayland_protocols::ext::workspace::v1` types; `wp::tearing_control::v1` types.
- Produces: one group per output, workspace per tag with active/urgent/hidden bits; `activate` → `switch_tag`; tearing preference stored per toplevel (presentation path may ignore initially, state must exist).

- [ ] Steps 1–4: probe fails → implement globals → probe passes → tests green.

### Task 11: Gestures + shortcuts-inhibit enforcement

**Files:**
- Modify: `crates/kitwm/src/drm.rs` (libinput gesture events → `PointerGesturesState` sends; swipe→workspace action), `crates/kitwm/src/input.rs` (gesture handling in nested where available), `crates/kitwm/src/state.rs` (inhibit gate in key dispatch)
- Test: unit for gesture direction mapping; VM/nested manual swipe impossible → protocol-level send verified by probe client receiving gesture events from synthetic input path

**Interfaces:**
- Consumes: Task 2 states; libinput gesture events already decoded by smithay DRM input backend types.
- Produces: `gesture_swipe_*`/`pinch`/`hold` forwarded to seat pointer; 4-finger swipe left/right switches workspace (configurable later); binding skipped while focused surface holds shortcuts-inhibit.

- [ ] Steps 1–4: probe → wire sends → gate bindings → tests green.

### Task 12: Overview, switcher, groups, scratchpad/specials

**Files:**
- Modify: `crates/kitwm/src/state.rs` (overview/switcher state, named specials in `View`), `crates/kitwm/src/scene.rs` (thumbnail grid draw), `crates/kitwm/src/view.rs` (special_names/active_special, group ids), `crates/kitwm/src/decor.rs`/`ui.rs` (switcher rows reuse)
- Test: dispatch toggleoverview/switcher/toggle_named_special in nested, screenshot from inside Kit

**Interfaces:**
- Consumes: genie offscreen capture for thumbnails; named-special IPC fields lucid expects (client `special`, tag `-1..-7`, monitor `active_special`).
- Produces: dispatchers `toggleoverview/enteroverview/leaveoverview/switcher/groupjoin/groupleave/groupfocus/toggle_named_special/tag_named_special/toggle_scratchpad/toggle_named_scratchpad`; thumbnails from `capture_window`.

- [ ] Step 1: Failing dispatch checks.
- [ ] Step 2: Specials state + IPC fields + dispatchers.
- [ ] Step 3: Overview grid (thumbnails, click/enter focus), switcher list (cycle + focus), groups (shared frame, groupfocus cycles).
- [ ] Step 4: Screenshots from inside Kit; `cargo test --workspace` green.

### Task 13: Text-input / input-method minimal relay

**Files:**
- Modify: `crates/kitwm/src/state.rs`, `crates/kitwm/src/handlers/mod.rs` (TextInputActivation forwarding), input hookup in `input.rs`
- Test: probe client activates/deactivates on focus change

**Interfaces:**
- Consumes: `TextInputManagerState`, `InputMethodManagerState` (popup surface mapped near parent geometry; rendered above focused window in scene chrome pass).
- Produces: activation follows keyboard focus; IM popup surfaces drawn; preedit/commit forwarded by Smithay seat internals.

- [ ] Steps 1–4: probe → wire → popup draw → tests green. (Virtual keyboard explicitly skipped.)

### Task 14: Real-GPU nested validation + docs sweep

**Files:**
- Modify: `docs/parity.md` (status refresh), `docs/configuration.md`, `docs/ipc.md`, `README.md` (status stale), `python/example.py` if present
- Test: nested Kit on host GPU (winit/Vulkan WSI, mangowm untouched), `grim` dump from Kit socket; VM DRM rerun

**Interfaces:**
- Consumes: Tasks 1–13.
- Produces: verified-on-hardware note per feature; updated parity matrix; suggested commit subjects per slice (no self-commits).

- [ ] Step 1: Nested kit on host, grim screencopy dump from inside Kit; compare against nested window pixels.
- [ ] Step 2: VM DRM regression: blur, layers, lock, xterm map.
- [ ] Step 3: Docs sweep + full `cargo test --workspace` + python tests.
