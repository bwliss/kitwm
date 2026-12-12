# Kit rendering-parity audit vs Hyprland

Scope: Kit's bespoke render/animation paths (`scene.rs`, `state.rs` animation
helpers, `workspace.rs`, `genie.rs`, `decor.rs`, `view.rs`) against the
Hyprland reference in `references/hyprland/src`. Hyprland line numbers are from
that sparse clone. Kit line numbers were re-verified against the working tree
at the time of writing; five parallel agents were editing `genie.rs`,
`state.rs`, `workspace.rs` and `drm.rs` during the audit, so Kit lines in
those files may drift by small amounts. Where a parallel change already landed
part of a fix (genie frame-transform seam, `tick_move_animations` dual-track
manager vars, workspace `frame_progress` freeze), that is noted in the item.

Sparse-clone gaps: the reference checkout does not include Hyprland's
top-level `src/workspace/`, `src/output/` or `src/animation/` directories
(they are outside the sparse patterns). Workspace-switch internals are
therefore evidenced from usage sites that are present (swipe gesture,
`WindowPresentation`, `Renderer`), not from the workspace class itself.

## The Hyprland model in one paragraph

Every animated quantity is a materialized `CAnimatedVariable`
(`helpers/AnimatedVariable.hpp:11-15` damage policies,
`desktop/view/types/GeometricAnimated.cpp:8-33`: `GEOMETRIC_CURRENT` reads the
stored value, `GEOMETRIC_GOAL` reads the goal). `Animation::mgr()->frameTick()`
runs once at frame start (`render/Renderer.cpp:2304-2305`), then a single
`NOW = Time::steadyNow()` (`Renderer.cpp:2360`) is threaded through
`renderWorkspaceWindows(..., time)` into `renderWindow(..., time)`
(`Renderer.cpp:630-631`). All geometry, alpha, decorations and damage read
only those materialized values. Open/close styles rewrite the goal/current
pair of the geometry vars themselves (`WindowAnimationController.cpp:37-65`
popin/gnomed, `:67-122` slide, `:189-197` apply: warp current to `from`, set
goal to `to`); layout move/resize only sets a new goal on the same vars, so
retargeting is free and curvature never restarts. The surface is drawn into
the CURRENT box with UV correction that crops oversized buffers and
edge-extends undersized ones (`render/pass/SurfacePassElement.cpp:40-76`,
`render/ElementRenderer.cpp:112-124`). Decorations are shader passes computed
from the current box each frame (border `CHyprBorderDecoration.cpp:72-77`,
shadow `CHyprDropShadowDecoration.cpp:200-206`), never stretched rasters.
Close is a snapshot replay exception (`desktop/state/WindowFadeout.cpp`,
`Renderer.cpp:3648-3721`), in plane order, with backing blur re-rendered at
the shrinking box. Damage is a per-monitor ring (`Renderer.cpp:2331-2332`,
`:3106-3126`); a frame with no damage is skipped entirely.

Kit inverts most of this: a single goal `frame` rect is stored per client,
each animation helper re-samples `started.elapsed()` on every call, and the
draw paths derive a "visual" rect and remap/tr stretches content, titlebar,
border, shadow and blur patch onto it per path. `anim_tree.rs` now has a
correct `AnimatedVar`/`bezier_y` core (`anim_tree.rs:260`, `:566-592`,
`:1038`), but the live paths mostly do not consume it. The catalog below is
ordered by user-visible artifact, not by file.

---

## 1. Open popin: geometry done as a dst remap instead of animated box vars

Hyprland:
- `applyPopin` rewrites `ctx.size.from`/`ctx.pos.from` (open) or `.to`
  (close) from the goal box, centre-anchored, end size clamped
  `[5px, goal]` (`WindowAnimationController.cpp:37-50`); `animateIn` starts
  from `GEOMETRIC_GOAL` for both ends and alpha `0 -> 1` (`:156-170`);
  `apply` warps the vars to `from` and sets goal `to` (`:189-197`).
- Map sets configs `windowsIn` + `fadeIn`, applies animate-in, and registers
  an on-end callback that switches both vars to `windowsMove`
  (`desktop/view/window/Window.cpp:1581-1587`, `:1137-1151`).
- A layout move during the open animation retargets the goal and swaps the
  config to `windowsMove` in place (`desktop/view/window/WindowGeometry.cpp:13-22`).

Kit:
- `open_animation_scale` (`state.rs:6838`) returns a scalar factor
  `zoom + (1-zoom) * eased` with the eased value deliberately unclamped;
  `scaled_center_outer` (`scene.rs:380-400`) shrinks the content rect toward
  the outer-rect centre; `draw_windows` builds that as `visual` and remaps
  every element's dst from content space to visual space
  (`scene.rs:1702-1717`, `draw_element_scaled:1279-1296`,
  `draw_content_element:1371-1386`).

Artifact:
- Stretch: during popin the client buffer is resampled into the shrunken
  dst (`draw_content_element` non-natural branch), so text is soft for the
  whole open animation; at settle it snaps to texel-aligned. Hyprland also
  stretches an undersized buffer to the animated box, but once the buffer is
  at goal size it crops instead (see item 4) — Kit's popin path never enters
  the natural/crop branch because `natural_visual` is only set for
  maximize/move (`scene.rs:1724-1736`).
- Corner-radius mismatch: clip radii are the unscaled logical radii
  (`draw_content_element:1405`, `radius: radii.map(|r| r * scale)`) while the
  clip rect is the shrunken visual rect, so at factor 0.85 corners are
  over-rounded by ~18% relative to the box and visibly "breathe" as the
  factor rises.
- Overshoot clipping: `scaled_center_outer` returns the full rect for
  `factor >= 0.999` (`scene.rs:385`), and the call site only builds a visual
  rect when `scale_factor < 0.999` (`scene.rs:1705`). An overshooting curve
  therefore produces no overshoot: scale rises to 0.999, then pops to 1.0.
  Kit's own `anim_tree::popin_rect` (`anim_tree.rs:566-592`) already encodes
  the Hyprland centre-anchor with overshoot travel, but the draw paths do
  not use it.

Fix: make popin write the geometry vars. In `tick_move_animations`'s
per-client materialization step (see overhaul step 1), on first present set
the client's current rect to `popin_rect(goal, style, 0)` from `anim_tree`
and let the normal goal-chase tick (windowsIn config, switching to
windowsMove on settle, mirroring `Window.cpp:1586-1587`) drive it to the
goal. `open_animation_scale` keeps its signature but is only consulted to
seed the var; `draw_windows`/`draw_windows_local_blur` then need no
popin branch in the `visual` chain (delete `scaled_center_outer` use).
Severity: **High** (every window open).

## 2. Resize/move squish: Kit stretches oversized buffers, Hyprland crops

Hyprland:
- Surface tex box: undersized surface is centred and scaled by
  `(realSize / reportedSize)` (`SurfacePassElement.cpp:40-55`); oversized
  subsurfaces are scaled by `windowSubsurfaceScale` and then clamped to the
  window box (`:62-76`); popups have `squishOversized=false`
  (`Renderer.cpp:850`).
- UV: if the projected box is smaller than the expected buffer size, the UV
  rect is shrunk to sample a sub-rect at natural texel density
  (`ElementRenderer.cpp:119-123`, `RATIO < 1` branch) — skipped only while
  `animatingIn`. If the box is larger, edges are extended
  (`:113-116`).

Kit:
- `draw_windows` transform chain: when there is no maximize/open visual and
  `buffer_geo != content_phys.size`, the committed buffer geometry rect is
  remapped onto the frame content rect (`scene.rs:1864-1881`); the blur path
  has the equivalent `content_transform` (`scene.rs:2541-2562`). This fires
  on every frame where a layout move animation has written an animated
  `frame.content` smaller than the goal-sized buffer the client committed:
  the goal buffer is stretched *down* to the animated rect frame after
  frame, then snaps sharp at settle. `natural_visual` (crop branch,
  `draw_content_element:1362-1370`) is only entered when the buffer size
  exactly equals the move/maximize goal size (`scene.rs:1734-1736`,
  `:2549-2553`), so the common lag case (client one configure behind)
  stretches.

Artifact: text squashes during every layout ripple (open a window in a
tiled layout and all neighbours smear), plus a settle "pop" to full
sharpness on the last frame. This is the exact artifact the project
invariant in `AGENTS.md` ("never crop-resample the source rect") was written
to prevent; the transform branch reintroduces resampling in the common
case.

Fix: invert the default. In `draw_content_element`, treat
`buffer_geo > clip` as crop-by-default: anchor the buffer at natural size
offset by (visual - content) like the existing natural branch, and only
stretch when the buffer is *smaller* than the visual rect (client has not
yet committed anything near goal size). Signature-preserving: this is a
change inside the `transform`/`natural_visual` computation in both draw
paths (`scene.rs:1864-1881` and `:2534-2562` should become one shared
helper). Severity: **High**.

## 3. Clock sampling skew: every helper re-reads `elapsed()` per call

Hyprland: one `frameTick()` materializes all vars (`Renderer.cpp:2304-2305`),
one `NOW` (`:2360`) is threaded to every window, and read-only effects use
the context's frozen `m_frameTime` (`render/Context.cpp:20`, `:41-43`).
`value()` never recomputes from a clock.

Kit (per present, in `drm.rs:1024-1319` order):
- `tick_workspace_transition` freezes workspace progress once
  (`workspace.rs:109-125`, `state.rs:4951`) — the one correct pattern, and
  the comment at `workspace.rs:51-61` documents why.
- Everything else samples live: `tick_move_animations` (`state.rs:5041`,
  dual-track manager tick inside), `open_animation_alpha`
  (`state.rs:6795`, `started.elapsed()` at `:6824`), `open_animation_scale`
  (`:6838`), `maximize_progress` (`:6957`), then the scene paths call
  `transition.time()` directly in filters (`scene.rs:778`, `Chrome::build`;
  `workspace.rs:335`, `draw_fade`) while using frozen `progress()` for
  alpha (`workspace.rs:345`). `draw_closing` samples `ghost.started.elapsed()`
  three times per ghost (`scene.rs:4105`, `:4388`, `:4393`) and additionally
  *resets* `closing_since` mid-frame on capture (`:4382`), so expiry,
  alpha and shrink in one present use two different clocks.
- Within one `draw_windows_local_blur` present, per-entry backdrop capture +
  blur + `wait_sync` (up to 50 ms, `scene.rs:2278-2292`) sits between the
  first and last client's alpha samples. On a slow frame, later windows are
  sampled tens of ms after earlier ones: alpha/scale discontinuities across
  the stack in a single presented frame, and alpha vs scale for the *same*
  window sampled at different instants (`scene.rs:1702-1705`).

Artifact: "alpha discontinuity" on slow frames (debug builds, busy blur
captures): a window can fade faster than its neighbour, popin scale can
lead its own fade, and `draw_closing` can shrink by one frame's worth
while fading by another's.

Fix: introduce a frame clock struct built once per present in `drm.rs` /
`winit_vk.rs` (`now: Instant`), threaded into `tick_*` and into the scene
draw entry points as one extra parameter; helpers take `now` instead of
calling `elapsed()`. Signature-preserving alternative with zero call-site
churn: materialize per-client animation state at tick time into fields on
`ClientEntry` (current rect, open alpha, open scale, maximize rect) and
have scene read fields, exactly like `Transition::frame_progress`. The
materialized-field route is preferred: it also gives damage (item 13) and
scrub (item 8) a single place to read from. Severity: **High** (visible on
any slow frame; also the root cause under items 5 and 8).

## 4. Close shrink+fade: snapshot taken after death, baked blur shrinks

Hyprland:
- Snapshot captured on `preUnmap`, while still mapped
  (`Window.cpp:139` listener, `:1610-1623` `captureCloseSnapshots` — monitor
  FB plus workspace-scene FB), consumed at `unmapWindow` (`:1676-1778`) with
  `windowsOut` geometry and `fadeOut` alpha animated vars created from the
  CURRENT box (`desktop/state/WindowFadeout.cpp:70-71`, `:95-99`).
- Replay: `renderBox()` scales the snapshot about the source position
  (`WindowFadeout.cpp:155-165`); backing blur is *re-rendered* each frame
  into the shrinking box with `alpha = sqrt(alpha)`
  (`WindowFadeout.cpp:180-187`, applied at `Renderer.cpp:3695-3705`);
  fadeouts draw in plane order (tiled/floating/over-fullscreen)
  (`Renderer.cpp:395`, `:410`, `:470`, `:3648-3721`), with per-var damage
  callbacks (`WindowFadeout.cpp:102-104`).

Kit:
- `draw_closing` (`scene.rs:4065`) captures live elements plus a blurred
  backdrop from the *current* target into an outer-sized offscreen texture
  (`:4214-4254`, `:4320-4375`), i.e. after the client is already closing;
  if the surface is gone and the rect is not fully onscreen, the clean-scene
  fallback (`:4161-4187`) also fails and the ghost simply never draws until
  expiry. On capture it resets `closing_since = now` (`:4382`) and forces
  alpha 1.0 for that frame (`:4390-4391`).
- Replay shrinks the whole baked texture — shadow, backdrop blur, titlebar,
  border, content — about the outer centre (`:4411-4421`), drawn last in
  the frame after genie/chrome (`drm.rs:1308-1319`), i.e. above overlay
  layers and above the cursor plane position Hyprland would give it.
- `close_animation()` (`state.rs`, returns `(scale, alpha)`) has no callers;
  `draw_closing` recomputes inline with its own elapsed samples.

Artifact: corner leak / frost smear — the baked blurred backdrop shrinks
with the window, so frost visibly slides inward and darkens at the
corners instead of staying registered to the screen; shadow shrinks with
content instead of detaching; ghost pops above everything; offscreen
(maximized) windows vanish without a close animation. The clock reset also
makes close duration capture-latency dependent.

Fix: capture at close *start* (when `closing_since` is first set in
`state.rs`), from the last presented clean scene region (the
`clean_scene` texture already kept for cursor-only presents,
`drm.rs:1122-1128`), before the window leaves the space. Replay as: live
pre-blur rect (reuse backdrop cache, item 11) at the shrinking box with
`sqrt(alpha)`, then the snapshot texture scaled — split into two draws in
`draw_closing`, keeping its signature (`clean` param already exists;
extend it to always be passed). Move the call before the Top/Overlay layer
bands in `drm.rs`/`winit_vk.rs` for plane order (or parametrize a plane
arg). Delete the dead `close_animation` helper or make it the single
source the replay calls with the frame clock (item 3). Severity: **High**.

## 5. Maximize morph: 1x1 dummy snapshot, crop window, chrome divergence

Hyprland: maximize is a fullscreen mode (`FSMODE_MAXIMIZED`); the goal box
changes and the same geometry vars ease under `windowsMove`
(`Window.cpp:1142`, `WindowPresentation.cpp:561-564`); the surface is drawn
at the CURRENT box with the squish/UV rules of item 2, so coverage is
continuous. No snapshot morph exists.

Kit:
- `consume_pending_maximize` allocates a **1x1** texture as the "snapshot"
  (`state.rs:2340-2345`) and stores it in `MaximizeAnim.snapshot`
  (`view.rs:55-67`); nothing ever reads `.snapshot` or `old_outer` again
  (grep: only the definition and the store). The comment claims a
  mutter-style capture that does not happen.
- The morph is live: `maximize_progress` (`state.rs:6957`) lerps old->new
  content rect; draw paths use it as `visual`
  (`scene.rs:1702-1703`, `:2413-2414`) and set `natural_visual` only when
  the committed buffer already equals the new content size
  (`scene.rs:1724-1733`). Before the client commits the new size, the old
  buffer is stretched (non-natural branch); after commit, it is drawn
  natural-size at the lerped offset and cropped by the clip — during the
  morph middle the window is either stretched or cropped, never both
  correct, and the exposed strip shows whatever the backdrop patch painted.
- Chrome divergence: the Smithay element path (`Chrome::build` /
  `build_shadows`, `scene.rs:789-791`, `:957-959`) *skips* clients with a
  live `maximize_anim` entirely (used in the drm capture path,
  `drm.rs:152-153`), while the manual paths draw transformed
  titlebar/border. Two paths, two different windows mid-maximize.

Artifact: stretch-then-crop double image during maximize/unmaximize;
titlebar/border pop in the capture path; dead snapshot field misleads
anyone extending the code.

Fix: delete the snapshot field (or actually capture — but Hyprland parity
says don't). Drive maximize through the same goal-var mechanism as
windowsMove (item 6): `set_window_maximized` sets the goal; the tick
materializes current rect; draw uses item 2's crop-default rule. Remove
the `maximize_anim.is_some()` skips in `Chrome::build*` or delete those
builders (item 12). `draw_maximize` (`scene.rs:4452`) becomes a no-op
deletion. Severity: **Medium-High**.

## 6. windowsMove / layout retarget: restart-from-pre-frame, dual track

Hyprland: `move()`/`resize()`/`setBox()` retarget the AnimatedVar goal;
the var keeps its current value (and spring velocity) — retarget mid-flight
is continuous (`WindowGeometry.cpp:42-73`). Open-animation moves swap
config to `windowsMove` in place (`:13-22`). Manual drag/resize warps
instead of animating (`:122-129`, gated on `misc:animate_manual_resizes`,
default false: `config/values/ConfigValues.cpp:591`).

Kit:
- `arrange_views` snapshots `pre_frames` before rearranging
  (`state.rs:3758`), then arms `MoveAnim { from: pre.content, to }` with a
  fresh `started = Instant::now()` for every changed client not in the
  suppression list (`state.rs:4041-4066`, including a hardcoded
  `opened_at < 800ms` suppression at `:4024-4026` that has no Hyprland
  analogue — Hyprland retargets `windowsIn` itself).
- `tick_move_animations` (`state.rs:5041`) is currently dual-track: it
  mirrors `MoveAnim` into the `anim` manager (`Leaf::WindowsMove`) and
  ticks the manager var, while `client.frame.content` is still written
  from the compat struct. Retarget works only if `from` happens to equal
  the last ticked rect; two `arrange_views` calls between ticks (IPC
  `resizewin` bursts, rule cascades) re-arm from the same stale `pre` rect
  and restart the clock, so under burst layout changes windows freeze
  stretched and then jump.

Artifact: layout-change bursts (open/close several windows quickly) leave
stale stretched neighbours that snap at settle; the 800 ms open suppression
makes early layout changes teleport instead of retargeting.

Fix: finish the migration the dual track started: `arrange_views` should
only call `anim.set_goal(key, geom(to), now)` (value/velocity preserved,
`anim_tree.rs:1032-1094` semantics) and never construct `MoveAnim`; delete
`MoveAnim` and the mirror branch in `tick_move_animations`, leaving one
materialization write of `frame.content`/`bar` from the manager var.
Suppression list reduces to Hyprland's: warp during manual drag/resize
gates (already `edge_resize_active`/`titlebar_drag` checks), `noanim`,
game mode. Severity: **High** (every tiled ripple).

## 7. Workspace slide: offsets baked into frames; pinned/global windows slide

Hyprland: each workspace owns `m_renderOffset`/`m_alpha` AnimatedVars;
`renderWindow` adds `presentation.workspaceOffset` (zero for pinned) to the
CURRENT pos (`Renderer.cpp:646-648`, `WindowRenderPresentation.cpp:24-26`);
floating windows partially outside get an extra `floatingOffset` proportional
to `renderOffset / monitorSize` (`WindowPresentation.cpp:566-599`); damage
applies the same rule (`Renderer.cpp:3109-3111`).

Kit:
- `arrange_views` bakes `(dx, dy)` into every placed window's frame per set
  (`state.rs:3790-3804`, `:3793-3794`). The sets iterate old-then-new and
  `seen` dedups (`:3789-3792`): a global/overlay/multi-tag client boarded
  on both masks is first placed with the *old* offset and skipped for the
  new set, so it slides out with the outgoing workspace and pops back at
  transition end. `client_visible_on` returns true for global/overlay on
  any mask (`view.rs:289-297`), so the dedup path is reachable by design.
- Floating/maximized clients are placed in later arrange loops with the
  same baked offsets; there is no floatingOffset-style partial rule, so a
  floating window straddling the edge translates rigidly with its tag set.

Artifact: pinned/global windows (scratchpad overlays, global clients)
slide away and pop back; floating windows jump their offset in one frame
if their tag membership is re-evaluated mid-transition.

Fix: offsets belong in the draw, not in `frame`. Keep `frame` at resting
geometry; add per-client materialized `ws_offset`/`ws_alpha` at tick time
(item 3) computed from the transition (zero for global/overlay/pinned,
mirroring `WindowRenderPresentation.cpp:24-29`), and apply in the two draw
paths' rect computation (`outer`/`clip`) instead of in `arrange_views`.
Remove the `(mask, offset)` pairs from the sets loop. Severity: **High**
for global/pinned clients, Medium otherwise.

## 8. Workspace scrub + retarget: wall-clock rewriting instead of value driving

Hyprland swipe: participants' `m_renderOffset` vars are warped to finger
position during the gesture (`UnifiedWorkspaceSwipeGesture.cpp:45-86`,
`setValueAndWarp` at `:55`, `:84`); commit sets only the *goal*
(`*m_renderOffset = Vector2D{±XDISTANCE}` from the current preview value,
`:419-431`, `:457-466`), so the AnimatedVar eases from wherever the finger
left it. Extent is `monitor.size + gaps_workspaces` (`:403-404`), no
percent scaling on the gesture path.

Kit:
- Gesture motion rewrites the transition clock:
  `transition.started = Instant::now() - progress * 1000ms`
  (`state.rs:8729-8730`). This assumes a 1000 ms duration; with a
  configured 350 ms transition, scrub past ~35% already yields
  `time() >= 1.0` and the workspace jumps to its final offset mid-gesture.
- Commit rewrites `started = now - 850ms` (`state.rs:8787`): with duration
  < 850 ms the transition is instantly expired (snap); with duration
  2000 ms it teleports to 42% regardless of finger position.
- Non-gesture retarget: `begin_workspace_switch` discards the in-flight
  transition and starts a fresh one from progress 0 with `old_tags` = the
  already-switched active tags (`state.rs:4862`, extent at `:4810`):
  mid-flight frames are resting positions of the new pair, so a mid-flight
  switch keypress pops both sets.

Artifact: scrub jump/snap depending on configured duration (the common
case); chained workspace keys pop instead of chaining.

Fix: drive the transition by value. Add `scrub(progress_frozen)` to
`Transition` that sets `frame_progress` directly (the field already exists,
`workspace.rs:51-61`) and make `time()` consult it while scrubbing; commit
sets a remaining-duration from current frozen progress
(`duration * (1 - progress)` for commit, `duration * progress` for cancel)
by adjusting `started` *once* at commit from the frozen progress, not from
constants. Retarget: new transition's `frame_progress` seeds from the old
transition's frozen progress when the tag pair overlaps. All inside
`workspace.rs`/`state.rs` gesture handlers; no signature changes outside.
Severity: **High** on the gesture path, Medium for key-chaining.

## 9. Workspace slidefade snapshot: whole-frame replay clipped to rects

Hyprland fadeout replay is a per-window snapshot quad (item 4); workspace
fade is `m_alpha` per workspace multiplied into each window's fade alpha
(`WindowRenderPresentation.cpp:28-29`), windows drawn live.

Kit: `draw_fade` (`workspace.rs:326-455`) replays a whole-frame snapshot
through per-window rects (`outgoing_rects`, `:187-240`, unioning
titlebar-pad/border/shadow extents), partitioned so overlaps blend once
(`:391-418`). Two leaks remain:
- The snapshot contains *everything* behind those rects (wallpaper, other
  windows, layers), so where an outgoing rect overlaps a staying/live
  window, the snapshot copy is alpha-blended over it — a ghost double of
  the outgoing window's surroundings, and the incoming windows underneath
  are tinted by snapshot pixels.
- Rects are unions of measured extents; shadow fringe beyond the union
  (blur radius > decoration extents at large sizes) is hard-clipped,
  producing a visible straight cut in the shadow during fade.

Artifact: ghosting over live windows during slidefade; shadow cut line.

Fix: capture per-window snapshots (reuse the genie/close capture helper,
`capture_window_texture` `scene.rs:4483`) keyed by client, taken in
`begin_workspace_switch` before rearrange (like `outgoing_rects` today),
and replay those with the same partition code (partition then only guards
window/window overlap). Signature-preserving: `state.workspace_fade`
becomes a `Vec<(rect, texture)>`; `draw_fade` consumes it. Severity:
**Medium**.

## 10. Layers and popups: no fade/popin channels at all

Hyprland:
- Layers: `fadeLayersIn` alpha + `layersIn` pos/size AnimatedVars with
  `AVARDAMAGE_ENTIRE` (`desktop/view/LayerSurface.cpp:40-42`); map applies
  the controller context (`:244`, slide/popin per style,
  `LayerSurfaceAnimationController.cpp:95-159`); unmap warps vars, snapshots,
  and replays via `LayerFadeout` in layer planes (`LayerSurface.cpp:271-285`,
  `Renderer.cpp:1258-1367`). `layersOut`/`fadeLayersOut` configs exist in
  the tree (`AnimationTree.cpp:31-32`, `:47-48`).
- Popups: `POPUP_ALPHA_FADE` multiplied by parent fade
  (`Renderer.cpp:866-876`), `fadePopupsIn` var (`desktop/view/Popup.cpp:131`).

Kit: `draw_layers` (`scene.rs:3405`) draws elements at `geo.loc` with no
alpha channel and no map-time state; there is no per-layer
`opened_at`/alpha field anywhere (grep: no layer animation state in
`view.rs`/`state.rs`). Popups are drawn at alpha 1.0 inside the window
batch (`scene.rs:1540`, drawn `:1967-1969`, `:2942-2944`), so a fading-in
parent does not fade its popups.

Artifact: panels/docks/shells pop in and out instantly (no slide, no fade,
no popin) — the most visible daily-driver parity gap after popin itself;
popups flash at full opacity over a fading parent.

Fix: add a small `LayerAnim { started, alpha_from... }` map keyed by
surface id in `Kitwm` (mirroring `ChromeGateClient`'s thread-local
pattern is *not* recommended; put it in state), stamped on first
`draw_layers` sight of a surface with a buffer (same first-presented logic
as windows, `scene.rs:312-323`), alpha/offset sampled from the frame clock
(item 3) via `anim_tree` leaves `FadeLayersIn`/`LayersIn`. Multiply popup
alpha by the parent window's materialized fade in `window_elements`
(`scene.rs:1504`). No signature change to `draw_layers` consumers beyond
reading state. Severity: **Medium** (cosmetic, but constant).

## 11. Fullscreen fade: absent; radius/border/shadow snap

Hyprland: dedicated `WINDOW_ALPHA_FULLSCREEN` channel on the `fadeIn` leaf
(`WindowPresentation.cpp:76`); `setFullscreenAlpha` warps only when
animations are disabled/noanim (`:334-348`); windows blocked by fullscreen
fade through it and remain rendered *over* the fullscreen window while
fading (`WindowPresentation.cpp:325-332`, `Renderer.cpp:405-406`); total
alpha is the product of channels (`WindowRenderPresentation.cpp:21-31`);
fullscreen suppresses rounding/decorations in the render data
(`Renderer.cpp:672-677`).

Kit: `fullscreen` is a boolean; `effective()`/`effective_light()` zero
radius/border/shadow instantly (`decor.rs:255-260`, `:294-296`). There is
no fade channel and no under-fullscreen fade rendering — windows on the
fullscreen workspace that are not the fullscreen one simply leave the
draw list when arrange unmaps them.

Artifact: fullscreen enter/exit pops; border/shadow/radius snap in one
frame; no crossfade between the outgoing tiled arrangement and fullscreen.

Fix: add `fs_alpha: f32` materialized per client (frame-clock tick, item
3): on fullscreen state change set goal 0/1 via the `fadeIn` leaf config;
multiply into `content_alpha` at the existing product sites
(`scene.rs:1696-1701`, `:2405-2412`) and into chrome alpha. Keep the
instant radius/border suppression (Hyprland also suppresses decoration
*rendering* for presented fullscreen) but fade the surface itself.
Severity: **Medium**.

## 12. Titlebar + border + shadow as one window box: junction radii, stretched rasters

Hyprland: one box drives everything. Full window box = geometric CURRENT
box plus decoration extents (`Window.cpp:295-307`); border pass computes
inner/outer rounding from the same radii with a border-width expansion
correction (`CHyprBorderDecoration.cpp:72-77`); shadow rounding is the
border-expanded radius (`CHyprDropShadowDecoration.cpp:178-182`); surface
rounding excludes edges owned by inside-border decorations
(`WindowPresentation.cpp:445-456`). All recomputed per frame from the box;
nothing is a stretched raster.

Kit:
- Titlebar is a separate raster drawn after content (`scene.rs:1960-1962`,
  `:2935-2937`), border after that (`:1963-1965`); both are built by
  stretching a cached raster to the current rect
  (`titlebar_element:1428-1452`, `border_element:1455-1476` — dst size =
  `border.size + content - built_content`). During any resize/move/popin
  the ring thickness and corner arcs scale non-uniformly (rx != ry),
  and the ChromeGate hysteresis freezes rasters for up to ~150 ms
  (border/titlebar) / ~400 ms (shadow) after size changes
  (`scene.rs:196-215`, `decor.rs:587-612`), so the stretched-stale period
  is long and routine, not exceptional.
- Junction: attached bar gives content top radii = `bottom_radius`
  (`scene.rs:1686-1695`, `:2399-2404`) while the bar's own bottom corners
  use `bottom_radius` in its raster (`titlebar.rs:1770-1773`) and the
  border (include-titlebar) uses `titlebar.radius` at the top
  (`decor.rs:792-798`). Three different arc systems meet at the junction
  corners; with `bottom_radius > 0` the content corner cutouts show
  whatever is behind (sharp scene or inset patch, item 13) as notches at
  the bar/content seam, and the border arc crosses the seam at a radius
  that matches neither.
- Order bug (blur path only): shadow is drawn, then the backdrop patch,
  then content (`scene.rs:2749-2877`). The patch is an opaque texture over
  the whole outer rect, covering the shadow's interior fringe that the
  hole-subtraction (`decor.rs:664-729`) deliberately kept outside the
  silhouette — shadow is clipped hard at the outer rect edge in blur mode,
  correctly placed in non-blur mode (`scene.rs:1918-1920` shadow then
  content). The two paths disagree.

Artifact: corner leak at the titlebar junction, breathing border weight
during resizes, shadow clipped at a straight line in blur mode.

Fix (signature-preserving, in order of leverage):
1. Draw patch *before* shadow in `draw_windows_local_blur` (swap the two
   blocks at `scene.rs:2750-2877`) — one-line order fix, matches
   non-blur path and Hyprland BOTTOM-decoration order.
2. Junction: when attached and `bottom_radius == 0` (default), content top
   radii are already 0 via the same code; for `bottom_radius > 0`, fill
   the junction notches by extending the bar raster's bottom corners to
   paint full-width at the seam row (bar pad region) instead of cutting
   content corners — i.e. set content top radii to 0 always when attached,
   and let the *bar* own the rounded bottom corners. This changes
   `scene.rs:1693-1694` / `:2400-2401` to 0 and is a titlebar-raster
   change only.
3. Longer term: border/shadow as shader passes over the current box
   (copland already has SDF/rounded-rect coverage, `decor.rs:322-357`,
   `copland::rounded_rect_coverage` used at `decor.rs:717`) — build them
   per frame at the visual rect instead of stretching cached rasters;
   the hysteresis gates exist because raster rebuild is CPU-expensive, a
   shader quad per window per frame is not. Severity: **Medium**
   (item 2 of the fix is Low; the stretched-raster breathing is Medium).

## 13. CSD shadow doubling at junctions

Hyprland: clients are forced SSD (`WaylandBackend.cpp:360-361` comment +
`XDGShell.cpp` maximized forcing; KDE/XDG decoration protocols always
answer server-side in this tree, `ServerDecorationKDE.cpp:40-59`), so
clients do not draw their own shadows; compositor shadow is suppressed
only for override-redirect/no-border windows
(`CHyprDropShadowDecoration.cpp:58-61`, `CHyprBorderDecoration.cpp:249-257`).

Kit: server-side is forced only for a hardcoded Electron/Chromium app list
(`handlers/decoration.rs:27-77`); honoured-CSD clients (GTK etc.) keep
transparent shadow margins. `visible_margins()` (`scene.rs:330-337`) insets
the content clip and the blur patch to the *visible* rect, but the shadow
hole and border outer rect are computed from `frame.content`/`frame.outer()`
including margins (`decor.rs:666` hole, `:772-776` border outer). In the
margin annulus the client's own drawn shadow is visible while the
compositor shadow mask also paints (its hole is the margin-inclusive
rect, so its fringe sits exactly in the annulus).

Artifact: double shadow ring on CSD clients, worst at the titlebar
junction where the bar shadow (bar raster has its own shadow pad,
`titlebar.rs`) meets the margin shadow.

Fix: compute the shadow hole and border outer from the *visible* rect
(content inset by `visible_margins`), in `decor::shadow_for` /
`border_for` — they already receive the smithay `Window` via the client
entry, so `visible_margins` can move to `decor.rs` and be shared. Also
suppress compositor shadow/border entirely when the client requested CSD
and margins exceed a threshold (Hyprland-equivalent: no client shadow
exists there because SSD is forced; Kit cannot force GTK, so suppression
is the parity fallback). Severity: **Medium**.

## 14. Blur backdrop patches: tight capture, double inset, two-piece seam

Hyprland: live blur copies the current framebuffer *before* the window
into a backdrop scope (`Renderer.cpp:2052-2087`, damage expanded by blur
support at `:2069`) and blurs that; surfaces decide live vs precomputed
per element (`SurfacePassElement.cpp:84-116`,
`ElementRenderer.cpp:471-536`); preblur FB is dirty-flagged on scene
change (`Renderer.cpp:2100`, `:2131`). The blur shape is the rounded box
in one draw.

Kit (`draw_windows_local_blur`, `scene.rs:2302`):
- Capture rect is the margin-inset outer rect with **no blur-support
  margin** (`:2618-2636`): Kawase taps at the patch edge clamp-smear edge
  texels, visible as a dark/bright fringe just inside the patch border on
  translucent windows. Layers already solve this with
  `layer_blur_margin()` (`scene.rs:2968-2997`); windows don't use it.
- The captured (already inset) rect is then inset *again* for the main
  piece (`:2770-2781`, `main_dest` derived from `patch_dest` which is the
  inset `capture_rect`), wasting the margin texels that were captured,
  and the top band is drawn at the inset rect's loc/width
  (`:2815-2823`): for margin windows the band does not span the full outer
  width, so titlebar top corners get no frost — square sharp corners leak
  through the rounded bar corners.
- Two-piece draw: main piece then band, same texture, different radii
  sets (`:2794-2838`), overlapping rows drawn twice with opaque
  overwrite; the seam is the band's bottom edge, whose height is derived
  from `outer_phys - content_h` (`:2810-2814`) with independent rounding —
  a horizontal AA seam under the titlebar whenever the rounding of
  `band_h` disagrees with the bar's bottom edge by a texel.
- Cache correctness: reuse requires exact rect + `backdrop_version`
  (`:2665-2673`), but `backdrop_version` bumps only on client *commits*
  (`state.rs:2102` region). Compositor-only motion (move animations,
  workspace slides, drags) does not bump it, so frost stays registered to
  the old scene while the window slides over the sharp one — frost lag.
  (The 500 ms age-reuse comment at `:2648-2656` describes behaviour the
  code no longer has: the timestamp is discarded as `_captured_at`.)

Artifact: patch edge fringe, corner leak at titlebar top corners for
margin windows, horizontal seam under the bar, stale frost during moves.

Fix:
1. Capture with `layer_blur_margin()` support on all sides (reuse the
   existing function; offset src rects by the margin at draw). Capture
   the *outer* rect (no margin inset); do margin insetting only in the
   draw rects, once.
2. Replace the two-piece draw with one draw over the outer rect using
   outer radii, then let the content draw's clip (already margin-inset,
   `scene.rs:2878-2922`) and the titlebar element cover the junction —
   the patch under the bar is hidden by the bar raster anyway except at
   its rounded corners, which is exactly the outer-radii case. Deletes
   the band code (`:2809-2839`).
3. Bump `backdrop_version` from `tick_move_animations` / workspace tick
   when any client moved (one line at the existing `mark_dirty` sites).
Severity: **Medium** (fringe/seam), Low-Medium (stale frost).

## 15. Genie: per-frame recapture + one-quad inverse warp vs transformed-pass sheet

Hyprland has no genie; the Hyprland-*like* structure is the transformed
window pass: render the window live into a source canvas at natural size
(`ElementRenderer.cpp:737-756`), warp the texture with a deformable mesh
whose vertices are displaced by springs (`helpers/DeformableMesh.cpp:92-107`
advance, `:156-188` vertices, impulse layout `:37-90`;
`render/transformer/WobbleTransformer.cpp:93`, `:174`, `:211`), build a
blur-alpha matte through the same transform (`ElementRenderer.cpp:758-801`)
and composite with live blur (`:833-846`). The window is never recaptured;
it is drawn live into the canvas each frame at its current box.

Kit:
- Parallel work added a clean seam: `frame_transform(now)` /
  `compute_frame_transform` (`genie.rs:228`, `:287`) with a single clock
  sample in `draw` (`genie.rs:851-866`) — the clock-skew part of this item
  is fixed there. (Pre-seam code sampled `elapsed()` twice per draw and
  restarted the clock after first capture; that is gone.)
- What remains: `draw` still calls `capture_window` **every frame**
  (`genie.rs:490`, called from `:893`-ish), which re-renders the surface
  elements + titlebar + border + shadow + a fresh backdrop blur capture
  into a new texture (`:342-676`), then warps that texture with a
  one-quad inverse-mapping shader over the frame∪icon union rect
  (`GENIE_FRAGMENT:46-120`). The live window is skipped by both window
  draw paths while genie runs (`scene.rs:1673-1675`, `:2385-2387`), so
  the capture is the only copy — capture failure pops straight to
  minimized (`genie.rs` draw error path).
- `wait_frame` is a no-op (`genie.rs:846-848`: creates a deadline, never
  waits), so the warp can sample the snapshot before its writes land —
  the exact hazard `wait_sync` guards for blur captures
  (`scene.rs:2270`). One-quad inverse warps also alias at the fold tail
  (the shader's 4-tap minification at `GENIE_FRAGMENT:103-115` is a
  mitigation, not a mesh).

Artifact: per-frame capture+blur cost dominates the flight (full extra
render of the window + backdrop per frame); occasional stale/ghost first
warp frame; fold silhouette differs from a sheet warp (single quad sampled
inversely through a lead/trail curve vs forward mesh displacement).

Fix: consume the seam. In the two window draw paths, when
`state.genie` targets a client, draw that client *live* into an offscreen
canvas at `animation.frame` (the `capture_target_region` offscreen
pattern already used for close snapshots, `scene.rs:4318-4369`) but as
part of the normal in-order draw (not a separate pre-pass), then apply a
mesh warp quad strip in `genie::draw` using `frame_transform.warp_progress`
to displace vertices toward the dock (port of
`DeformableMesh::verticesForBox` grid, ~8x8, displacements computed in
`compute_frame_transform` alongside the rect). Delete `capture_window`'s
per-frame element re-render and the backdrop bake (blur rejoins via the
matte, or simply skip blur during flight — Hyprland transformed windows
fall back to no-blur on matte failure, `ElementRenderer.cpp:796-800`).
Make `wait_frame` call `renderer.wait(sync)` like `wait_sync`.
Severity: **Medium** (perf + tail artifacts; flight math itself is now
single-clocked).

## 16. Damage/redraw: binary dirty flag, full-scene manual passes

Hyprland: per-monitor damage ring; `renderMonitor` returns early when
nothing changed (`Renderer.cpp:2331-2332`, `:2362-2363`); `damageWindow`
adds only the full window box translated by workspace offset
(`:3106-3120`); surface commits add their damage rects (`:3072-3098`);
animated vars carry damage policies (`AnimatedVariable.hpp:11-15`, e.g.
`AVARDAMAGE_ENTIRE` on windowsIn, `Window.cpp:124-125`); fadeout vars use
`AVARDAMAGE_NONE` + explicit monitor damage callbacks
(`WindowFadeout.cpp:95-104`).

Kit:
- `frame_needed()` is a boolean over a global `needs_redraw` plus
  any-animation checks (`state.rs:3713-3724`); when true, `drm.rs` clears
  via an empty-element damage pass then redraws *everything* manually —
  the comment at `drm.rs:1221-1222` says so: "Full redraw each frame: the
  cursor is composited afterwards, so partial damage would leave trails."
- The manual passes ignore damage entirely: `draw_element_scaled`
  discards its `damage` parameter (`scene.rs:1339-1341`) and damages the
  whole dst; `Chrome`'s `damage_since` returns its full geometry
  (`scene.rs:1039-1045`) and its draw passes full-dst damage per bar
  (`:1070-1079`). Cursor-only presents correctly replay the cached clean
  scene (`drm.rs:1122-1128`) — the one damage-aware path.
- Consequence: every animation tick (`tick_move_animations` →
  `mark_dirty`, `state.rs:4971`-region) costs a full scene render plus
  per-window blur cache lookups and chrome gate hashing.

Artifact: not visual per se — frame cost and dropped animation steps on
busy scenes; also the *reason* item 14's cache and item 3's sampling skew
matter (slow frames).

Fix (last, highest risk): accumulate a per-present damage union in state:
`damage_window(client)` from commit damage (already parsed for backdrop
versioning, `state.rs:1904-1940`), from tick-materialized rect changes
(old ∪ new rect), from chrome gates. Pass the union into the manual draw
paths; have `draw_element_scaled` intersect instead of discarding.
Cursor handling already has the clean-scene replay, so partial damage no
longer trails. This is a multi-week change; do it after items 1-3 land
(materialized rects make damage computation trivial). Severity: **Medium**
(cost), Low (visual).

## 17. Alpha clamping / premultiplication asymmetry on overshoot curves

Hyprland: alpha materializes in the AnimatedVar; at draw, rect alpha is
clamped at the shader boundary (`render/OpenGL.cpp:1493`
`std::clamp(data.a, 0.f, 1.f)`) and everything blends premultiplied
(`OpenGL.cpp:1154` `GL_ONE, GL_ONE_MINUS_SRC_ALPHA`; colors premultiplied
at `:1293-1297`). Geometry vars are *not* CPU-clamped, so overshoot travels
past the goal in position/size while alpha saturates smoothly.

Kit (current tree): `open_animation_alpha` clamps the eased value
(`state.rs:6795`, clamp comment at `:6808-6811`); `open_animation_scale`
deliberately does not (`:6838`, via `anim_tree` popin scale); but
`scaled_center_outer`'s `factor >= 0.999` guard (`scene.rs:385`) then
discards any overshoot > 1.0 and pops to identity. Products are clamped
at draw sites (`scene.rs:1742`, `:2412`, `:2579`). Decor rasters
premultiply with clamping (`decor.rs:300-308`), which is correct.

Artifact: with an overshoot `open_curve`, fade saturates at 1.0 mid-flight
(from clamping) while scale is still travelling — then scale pops at the
0.999 crossing. Alpha and geometry disagree about the same curve's peak.

Fix: remove the `0.999` identity guard asymmetry: in
`scaled_center_outer` and at both call sites (`scene.rs:1705`, `:2417`),
treat `factor > 1.0` as a real rect (overshoot past goal), and only
short-circuit when `|factor - 1.0| < epsilon` *and* the curve is monotonic
— simpler: never short-circuit; a 1.0 factor produces the identity rect
arithmetically. Alpha clamping stays (matches Hyprland's draw-time clamp).
Severity: **Low** (only overshoot curves), but it is the visible tip of
item 1 — fixing item 1 (vars, not factors) removes it entirely.

## 18. Three divergent window draw paths + dead code

- `draw_windows` (`scene.rs:1599`, non-blur) and
  `draw_windows_local_blur` (`scene.rs:2302`) are ~700-line near-duplicates
  with already-diverged semantics (items 12, 14: shadow order, patch
  handling, `natural_visual` predicates at `:1724-1736` vs `:2549-2553`).
  Every rendering fix must be made twice; two already weren't (shadow
  order).
- `draw_blurred_windows` (`scene.rs:2081`) is a third, older path
  (hardcoded scale 1.0 element building at `:2141`) with **no callers**.
- `Chrome::build`/`build_shadows` (Smithay element path) are used only by
  the drm capture path (`drm.rs:152-153`) and diverge on maximize
  (item 5) and popin (alpha-only, no scale, `scene.rs:798-799`).
- `close_animation()` (`state.rs`) and `MaximizeAnim.snapshot`/`old_outer`
  (`view.rs:55-67`) are dead but look authoritative.

Artifact: fixes land in one path and not the other (shadow-order bug is
the current instance); auditability loss.

Fix: extract the per-window entry preparation (the `Data`/`Entry` structs
at `scene.rs:1634-1657` / `:2312-2343` are already 90% identical) into one
shared builder returning a prepared batch; blur becomes a flag on the
batch, not a separate function. Delete `draw_blurred_windows` and the
dead helper/fields. `Chrome::build*` either gains the same prepared
entries or is deleted in favour of the manual path for captures.
Severity: **Medium** (structural; blocks items 12/14 fixes from landing
once).

---

## Prioritized architectural-overhaul sequence

For the main agent, in dependency order. Each step is signature-preserving
where noted; steps 1-3 unblock almost everything else.

**Step 1 — Materialize animation state once per present (frame clock).**
Add `now: Instant` plumbing: build it in `drm.rs`/`winit_vk.rs` frame
loops, pass into `tick_workspace_transition` /
`tick_move_animations` / the helpers, and store per-client materialized
fields (`geom_current: Rectangle`, `open_alpha`, `open_scale`,
`max_visual`, `ws_offset`, `ws_alpha`) written only by ticks. Scene reads
fields, never `elapsed()`. Finish the `tick_move_animations` manager
migration here (delete `MoveAnim` mirror). *Unblocks:* items 3, 6, 8
(scrub becomes a field write), 17; makes items 2/5/7 simple field reads.
This is the single highest-leverage change: Hyprland's `frameTick()` +
`value()` model, in Kit's existing structures.

**Step 2 — Current-rect-authoritative content draw (crop by default).**
Invert item 2's transform default inside `draw_content_element` and the
shared entry builder; delete the buffer-stretch branch. Content then
draws at natural texel alignment whenever the buffer is oversized, exactly
like Hyprland's UV crop. *Unblocks:* popin stretch (item 1's soft-text
half), maximize crop window (item 5).

**Step 3 — Unify the two window draw paths into one prepared-entry builder.**
One `prepare_window_batches(state, now)` used by both blur and non-blur
frames; delete `draw_blurred_windows`, dead `close_animation`, and the
`MaximizeAnim.snapshot` field. *Unblocks:* every subsequent scene fix
landing once (items 12-14), removes the shadow-order class of bug.

**Step 4 — Popin/maximize/move on geometry vars.**
Seed current rect from `anim_tree::popin_rect` on first present; maximize
becomes goal-change only. Delete `maximize_anim` skips in `Chrome::build*`
(or delete those builders per item 18). *Unblocks:* items 1, 5, 17 fully.

**Step 5 — Close replay rework.**
Pre-unmap capture from clean scene, plane-ordered replay, live pre-blur
at shrinking box with `sqrt(alpha)`. *Unblocks:* item 4's frost-smear,
corner leak, offscreen-maximized vanish.

**Step 6 — Workspace offsets out of frames.**
`ws_offset`/`ws_alpha` materialized per client (zero for pinned/global);
scrub by value via `frame_progress`; commit sets remaining duration.
Remove offset baking from `arrange_views`. *Unblocks:* items 7, 8.

**Step 7 — Blur patch single-draw with support margin.**
Capture outer rect + `layer_blur_margin`, one draw with outer radii,
version bump on compositor motion. *Unblocks:* item 14 fringe/seam/stale
frost.

**Step 8 — Alpha channels for layers, popups, fullscreen.**
Small state maps fed by `anim_tree` leaves (`fadeLayersIn`, `layersIn`,
`fadePopupsIn`, fullscreen channel on `fadeIn`). Cheap once step 1 exists.
*Unblocks:* items 10, 11.

**Step 9 — Genie mesh warp over live canvas.**
Consume `frame_transform` in the window draws (live offscreen canvas in
stack order), forward mesh displacement, fix `wait_frame`, delete
per-frame `capture_window` re-render. *Unblocks:* item 15 cost/artifacts.

**Step 10 — Damage union.**
Per-window damage accumulation from commits + tick rect deltas; intersect
in `draw_element_scaled`. Do last: highest risk, zero visual change, and
steps 1-2 make its inputs trivial. *Unblocks:* item 16 frame cost.

Suggested order note: steps 5-7 can proceed in parallel with 8-9 once
steps 1-3 land; step 10 should not start before step 2 (crop-default
changes what "damage rect" means for a window).
