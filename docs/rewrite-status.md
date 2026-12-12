# Hyprland 1:1 rewrite — status

Evolve-in-place campaign (decided Dec 2026). Kit keeps: copland/Vulkan
renderer, GBM PRIME present, libseat session, Python config, talkit IPC.
Phases land as new modules first, then get wired into `state.rs` /
`scene.rs` by the integrator — shared files are never edited by two
workers at once.

| Phase | Scope | Module | Owner |
|---|---|---|---|
| 0 | Parity harness (nested, scripted, grim crops) | `scripts/parity/` | main |
| 1 | Animation tree (leaves, bezier + spring, animated vars) | `anim_tree.rs` | subagent |
| 2 | Workspace objects (persistent/named/special) over tags | `workspaces.rs` | subagent |
| 3 | Effect rules engine + Hyprland layout semantics | `rules.rs` | subagent |
| 4 | Input completeness (follow-mouse, submaps, bind flags, gestures) | `input_ext.rs` | subagent |
| 5 | Output/presentation model + present-path spec, OBS diagnosis | `output_ext.rs` + `docs/output-presentation.md` | subagent |

## Known bug backlog (from checkpoint + session log)

- OBS live preview black (stills/grim via screencopy OK) — Phase 5 diag.
- Present path: per-flip `wait_target_idle` empty-frame drain in
  `drm.rs` serializes submission; correct fix is PRIME sync-fence
  flip, probe-gated — Phase 5 spec, not blind edits.
- Slow frames (stale binary, pre-relogin): `windows=` draw phase
  dominates (~50ms at 40+ windows); re-measure after relogin to the
  current installed binary before optimizing further.
- Shadow doubling with CSD client shadows at junctions (known).
- Genie/close animations approximate Hyprland — Phase 1 tree is the
  replacement path; close snapshot remains the sole allowed snapshot.
- Tearing/HDR/multi-output: stored/modelled only, hardware-gated.

## Config/IPC decisions (locked)

- Python config stays; Hyprland semantics mirrored in it. No Lua layer.
- talkit/mango IPC stays (Lucid depends on it); hyprctl-style event
  stream may be added alongside later, never replacing talkit.
- Animation values ported from `~/.config/hypr/custom/general.lua`
  (ms = speed x 100).

## Integration state (Dec 12 campaign)

- Phase 1: `anim_tree.rs` wired (manager field, Effects->leaf mirror
  in `apply_config`, `tick_all` per frame in drm + winit_vk,
  `workspace::bezier` delegates to its solver). Bespoke open/move/
  maximize paths not yet replaced — replacement is the next step,
  guarded by the parity harness.
- Phase 2: `workspaces.rs` wired (manager field, seeding, membership,
  focus memory, switch/toggle/ext-workspace through outcomes, swipe
  mirror). Tag masks still drive rendering. Bugs 1-13, 15 from
  docs/workspaces.md fixed except: u32->u64 mask widening (layer
  ready, masks still u32) and window_data workspace-0 spelling for
  named specials (IPC shape kept for Lucid compat).
- Phase 3: `rules.rs` engine landed, NOT yet wired to Python config.
  `Settings::rule_for` now accumulate-all (was first-match-wins);
  config reload recomputes rule effects + game_mode from defaults.
- Phase 4: `input_ext.rs` landed; wired fixes in input.rs (key-repeat
  distinction via keys_down, bindr locked/inhibited/grab gates,
  Super-repeat tap reset, desktop-click focus through
  focus_window_inner). Follow-mouse/submap adoption pending.
- Phase 5: `output_ext.rs` landed (not yet wired to make_output).
  Present path: bounded fence poll (KIT_PRESENT_SYNC_WAIT_MS),
  GBM failure needs 5 consecutive fails (KIT_GBM_WAIT_IDLE=0 probe
  hatch), readback flip errors no longer kill the session.
  OBS: dmabuf capture waits its batch fence before ready/success.
- Tests: 190 passed, 0 failed (baseline was 75).

## Rendering parity pass (R1-R6)

- R1 audit: `docs/render-parity-audit.md` — Hyprland-vs-Kit artifact catalog.
- R2: `window_frame.rs` — unified per-window draw plan (clip/stretch/
  crop/radii/alpha) + single-sample FrameClock. Main wires into scene.rs
  (draw_windows + draw_windows_local_blur currently duplicate entry math).
- R3: `titlebar_frame.rs` — titlebar as native frame geometry (attached/
  detached/fullscreen-overlay, junction radii, border/shadow rects).
- R4: `genie_warp.rs` + genie.rs clock fixes (no draw-side clock restart,
  single progress, timeout) — genie as frame transform seam.
- R5: decor.rs blur/shadow/border artifact fixes (exclusive decor owner).
- R6: state.rs anim helpers driven by anim_tree (signatures preserved).

scene.rs (4877 lines) integration is main-agent owned: unify the two
entry-build sites behind window_frame/titlebar_frame plans.

### R-pass integration outcome

- Done: window_frame plan drives radii+alpha in both draw paths
  (transform/clip kept as-is: plan's margin handling differs for CSD
  windows, scene math is proven there); titlebar_frame plan drives
  all arrange builders + drag patch sites (tiled/max/fullscreen/
  floating, set_window_geometry, move_window_frame); decor shadow
  hole coordinate bug fixed (attached windows lost top shadow);
  bar-shadow suppression now attached-only; ShadowSig+fingerprint
  include margins/bottom_radius; genie clock/timeout/bezier fixes +
  warp seam + scene-hash transform; global/overlay windows no
  longer slide during workspace transitions; anim tree drives
  open alpha/scale + move tick (MoveAnim compat mirror retained).
- Squish audit verdict: no inversion needed — Kit crops where
  Hyprland crops, stretches only popin/buffer-lag (Hyprland's
  small-surface branch).
- Remaining (documented in docs/render-parity-audit.md steps 5,8,9,10):
  close pre-unmap capture + plane-ordered replay, layer/popup/
  fullscreen alpha channels, genie live-draw mesh (side-path draw
  remains, now clock-safe), damage union, MoveAnim deletion,
  FrameClock threading through state helpers.
- Tests 246 passed; parity harness 6/6 nested on bd036e9b.

### R remaining items (done Dec 12 wrap-up)

- FrameClock: open/maximize helpers take the present's single
  `now` sample (scene fns + frame_needed + begin hook sample once).
- MoveAnim deleted: manager WindowsMove var is sole move state;
  tick loop rewritten over manager vars, drm tick order swapped
  (tick_move before tick_all), scene reads manager goal.
- Alpha channels: layer fadeLayersIn (first-seen map in state,
  applied to surface + masked patch, pruned on Background,
  frame_needed pumps during fades); fullscreen fadeIn via
  `fs_since` (set at all fullscreen assignment sites, applied to
  content + chrome alpha). Window popup alpha already multiplied
  by parent frame alpha (verified in draw loops).
- Close: live pre-blur for the live-elements capture path (sharp
  outer backdrop stored, re-blurred at dest size/frame at
  sqrt(alpha) under the content snapshot); clean-scene fallback
  keeps baked snapshot when the surface is already gone.
- Genie/closing draw in the window plane (after im popups, below
  Top/Overlay) in both backends.
- Damage: alpha-zero entries skip all draw work in both window
  paths. Full damage union still deferred: manual passes bypass
  smithay's tracker and the vendored renderer has no per-element
  damage plumbing; backdrop cache + opaque skip already bound
  the steady-state cost. Genie warp_grid remains the CPU-side
  seam; the shader inverse-warp retained (plane fixed).
- Tests 246 passed; harness 6/6; close-ghost + genie flights
  grim-verified nested over a shell wallpaper layer.

### Shadow inset bug + live config (Dec 12)

- Shadow: `draw_windows` placed the shadow at `entry.location +
  decoration.offset`, but offset is relative to CONTENT loc while
  entry.location is surface origin (content loc − client inset):
  shadow shifted top-left by the inset (25px on GTK, ~28px
  Electron) and appeared smaller (right/bottom falloff hidden
  behind the window). Fixed to `entry.content.loc + offset`;
  verified symmetric falloff profiles on all sides, blur on/off.
- Live config: winit_vk loop now polls config (nested never
  reloaded); `refresh_output_scale` only touches outputs/surfaces
  when scale actually changed (was re-poking every surface on
  every reload → flicker on unrelated toggles); titlebar revision
  bumps only when style changed; backdrop+layer versions bump on
  every apply_config so blur/xray changes recapture atomically.
  Verified live: mid-run xray toggle flips frost between
  wallpaper-only (magenta) and realtime (window beneath) with no
  restart and no flicker frame.

### Genie mesh + damage union (Dec 12 wrap)

- Genie: fragment-shader inverse warp replaced by forward mesh
  (`draw_mesh_texture` wrapper added to vendored renderer;
  `genie_warp::warp_grid_shader` ports the shader's exact
  lead/trail/absorb/curvature math forward; tail fade via global
  alpha). Shader compile gate + warmup removed. Screenshot-verified
  mid-flight fold and clean completion.
- Damage union: `scene::compute_frame_damage` per present diffs
  per-client snapshots (frame rects, buffer geometry, element
  commit counters, title/hover, shadow rect) and layer snapshots
  (+ overlapping windows of changed layers); animating clients
  always damaged; transitions/genie/overview/config-reload force
  full (85% area cap). Backends clear only damaged rects (retained
  target otherwise); draw paths skip disjoint entries incl.
  backdrop capture. Verified nested: shrink/move/close leave zero
  stale pixels, shadow/frost intact after moves.
- Note: genie.rs was slice-edited mid-task and reconstructed from
  HEAD capture_window/wait_frame + R4 draw head; tests green.

### GTK no-CSD (Rust shim + compositor forcing) + GPU shadow/border

- `preload/kit-gtk-nocsd` (Rust cdylib): hooks GTK3/4 decoration
  setters (no-op while active, never touches the `decorated`
  property so GTK can restore its own header), property-level
  titlebar/decorated interception, and a present-time hook that
  hides the titlebar widget before GTK shapes the surface
  (square top; Kit clip supplies rounding). No crash handler.
  Gated by `KIT_GTK_NOCSD` env (set by compositor spawn env) and
  a live flag file (`kit-titlebars.enabled`, per-instance path via
  `KIT_TITLEBAR_FLAG`) rechecked per hook; a watcher thread +
  GLib idle restores visibility on toggle-off for running apps.
- Compositor: GTK app ids (`gtk4*`, `org.gnome.*`, `org.gtk.*`)
  forced SSD while titlebars enabled (`refresh_decoration_modes`
  re-negotiates live on config apply; client preference tracked).
  Spawn env injects the shim for kit-spawned apps.
- Per-app titlebars: `kit.rule(title=..., titlebar=False)` (also
  app_id, or both) hides the kit bar live on reload and on title
  change; removing the rule restores the decoration-mode default.
- GPU shadow/border: vendored `draw_shadow_direct`/
  `draw_border_direct` wrappers; analytic shadow mass + hole and
  gradient border shaders replace CPU textures when eligible
  (shadow: zero client margins; border: <=2 gradient stops).
  CPU paths remain as fallback. Verified symmetric falloff and
  border line nested, blur on/off. Bug fixed along the way:
  border `geo_bounds` must be normalized [0,0,1,1].
- Nested config poll: 250ms timer folded into the 16ms pacer
  (redraw-driven polling starved when idle).
