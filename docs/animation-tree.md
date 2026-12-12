# Animation tree (`anim_tree.rs`)

Hyprland-behaviour animation system for Kit, phase 1: the tree module
exists, is tested, and is not yet wired into rendering. Line numbers
below are as of Dec 2026 and will drift as other rewrite phases land;
search for the quoted identifiers if a number is off.

Reference (sparse clone, read-only):
`kit/references/hyprland/src/config/shared/animation/AnimationTree.cpp`
(leaf tree + parents), `desktop/view/animationControllers/WindowAnimationController.cpp`
(popin/slide/gnomed), `desktop/view/types/GeometricMovableAnimated.cpp`
(goal/current),
`config/lua/bindings/LuaBindingsConfigRules.cpp` (curve parsing,
spring bounds).

## What is in the module

`crates/kitwm/src/anim_tree.rs`, declared as `mod anim_tree;` in
`main.rs` (the only shared-file change made by this phase).

- `Leaf` — all 35 Hyprland leaves with exact names (`windowsIn`,
  `fadeLayersOut`, `__internal_fadeCTM`, ...) and `parent()` per
  `AnimationTree.cpp`. `LeafConfig { leaf, enabled, speed, curve, style }`;
  `duration_ms = speed * 100` (Hyprland conversion).
- `CurveKind::Bezier([f32; 4]) | Spring(SpringParams)`.
- `bezier_y(curve, x)` — CSS cubic-bezier `y(x)`, Newton iteration
  guarded by a bisection bracket. `y` control points outside `[0, 1]`
  are honoured, so overshoot curves exceed 1 mid-flight and land on
  exactly 1 at `x = 1`; callers that cannot represent overshoot
  (alpha, pixel sizes) clamp. The bracket assumes `x(t)` monotonic,
  i.e. `x1, x2` in `[0, 1]` (CSS-valid); Hyprland's Lua parser admits
  `[ -1, 2 ]` coordinates, in which case the result is best-effort.
- `SpringParams { stiffness, damping, mass }` —
  `m x'' + c x' + k (x - goal) = 0`, closed form for under-, critically,
  and overdamped cases, snapped to exactly `(1, 0)` when both
  displacement and velocity are tiny. Zero/negative time, huge time,
  infinity, and hostile parameters never produce NaN.
- `AnimStyle::parse` — sequential token parser: `popin 85%`,
  `popin 50% fade 50%`, `slidefade 20%`, `slidefadevert`, `slide bottom`,
  `fade`, `gnomed`. Bare `popin` means 0% (Hyprland's extractor finds
  no `%` and returns 0); bare `fade`/`slidefade` mean 100%.
- Style helpers: `popin_scale(style, p)`, `popin_rect(goal_pos,
  goal_size, style, p, closing)` (window version of Hyprland's
  `applyPopin`: end size clamped 5 px..goal, centred),
  `slidefade_offset(style, extent, p, direction)` (same formula as
  `workspace.rs` `new_offset`, scaled by the style fraction),
  `fade_in_alpha` / `fade_out_alpha`.
- `AnimatedVar<T>` (`f32`, `Vec2`, `WindowGeom { pos, size, alpha }`) —
  goal/current variable. `set_goal(goal, now)` materializes the value
  at `now` first and starts the new segment from it (spring velocity
  included), so retargeting is continuous. `tick(now)` evaluates the
  segment closed-form at `now` and returns `true` exactly once, on
  the settling tick (the completion signal; no stored closures, so
  variables stay `Clone`/`Send` like the old `MoveAnim`). Disabled
  leaves and zero-duration bezier leaves warp instantly.
- `AnimationManager` — per-leaf configs with parent-chain resolution
  (`config_for` walks `parent()` until a configured leaf; returned
  config's `leaf` field is the requested leaf), active variables keyed
  by `AnimKey { window, leaf }` (`window` is `u64`, matching
  kit-layout's `ClientId`), `begin`, `begin_windows_in`,
  `begin_windows_out`, `retarget`, `tick_all(now) -> Vec<AnimKey>`
  (settled entries are removed and reported), `cancel`,
  `cancel_window`.

Time is always injected (`now: Instant` parameters); nothing in the
module calls `Instant::now()`. Repeated reads at the same `now` are
idempotent, which is the frozen-per-frame sampling `workspace.rs`
already does by hand.

## Seeded defaults (user's `~/.config/hypr/custom/general.lua`)

Curves (lines 121-125):

| name | value |
| --- | --- |
| `md3_expressive` | bezier `[0.05, 0.9, 0.1, 1.12]` |
| `md3_decel` | bezier `[0.05, 0.7, 0.1, 1.0]` |
| `md3_accel` | bezier `[0.3, 0.0, 0.8, 0.15]` |
| `fast_decel` | bezier `[0.05, 0.7, 0.1, 1.0]` |
| `spring_reflow` | spring mass 1, stiffness 190, dampening 21 |

Leaves (lines 127-149), seeded in `AnimationManager::seeded_defaults`:

| leaf | speed | duration | curve | style |
| --- | --- | --- | --- | --- |
| global | 3.5 | 350 ms | md3_expressive | |
| border | 5.0 | 500 ms | md3_decel | |
| windows | 3.5 | 350 ms | md3_expressive | |
| windowsIn | 2.8 | 280 ms | md3_expressive | `popin 85%` |
| windowsOut | 100 | (spring) | spring_reflow | `popin 50% fade 50%` |
| windowsMove | 2.0 | 200 ms | fast_decel | |
| fade | 2.0 | 200 ms | md3_decel | |
| fadeIn | 2.0 | 200 ms | md3_decel | |
| fadeOut | 1.5 | 150 ms | md3_accel | |
| layers | 3.0 | 300 ms | md3_expressive | |
| layersIn | 2.8 | 280 ms | md3_expressive | `popin 85%` |
| layersOut | 1.8 | 180 ms | md3_accel | `popin 85%` |
| fadeLayersIn | 2.0 | 200 ms | md3_decel | |
| fadeLayersOut | 1.5 | 150 ms | md3_accel | |
| workspaces | 3.8 | 380 ms | md3_expressive | `slidefade 20%` |
| zoomFactor | disabled | | | |
| monitorAdded | disabled (6.9) | | | |

Leaves the user did not set (`fadeSwitch`, `fadeLayers`,
`workspacesIn`, `specialWorkspaceIn`, ...) resolve through parents,
e.g. `fadeSwitch` -> `fade` (200 ms, md3_decel).

### Spring derivation (`spring_reflow`)

`omega0 = sqrt(k/m) = sqrt(190) ~= 13.78 rad/s`;
`zeta = c / (2 sqrt(k m)) = 21 / 27.57 ~= 0.76` — underdamped, decay
envelope `exp(-10.5 t)` (95 ms time constant), overshoot
`exp(-pi zeta / sqrt(1 - zeta^2)) ~= 2.5%`. So `windowsOut` with
`popin 50%` shrinks toward half size, overshoots that target by ~2.5%
of the travel, and settles in roughly half a second. Speed does not
drive a spring (the leaf's nominal 100 -> 10 s is ignored); a 10 s
hard cap (`MAX_SPRING_SECS`) force-settles pathological springs
(zero damping never passes the settle test).

Note on `fade 50%` in `windowsOut`: Hyprland's current
`WindowAnimationController.cpp` implements popin/slide/gnomed only
(its percentage extractor takes the last `%` token, which happens to
also be 50% here). Kit defines the fade fraction as "alpha travels
only this far": fade-out with `fade 50%` ends at alpha 0.5 when the
window is removed anyway. Documented in `AnimStyle::fade_out_alpha`.

## Integration patch instructions (for the main agent)

Already done: `mod anim_tree;` at `crates/kitwm/src/main.rs:5`.

1. **State field.** In `crates/kitwm/src/state.rs`, after
   `workspace_transition` (line 363):
   ```rust
   /// Animation-tree manager (leaves, curves, active variables).
   pub anim: crate::anim_tree::AnimationManager,
   ```
   and in `Kitwm::new`, after `workspace_transition: None,` (line 728):
   ```rust
   anim: crate::anim_tree::AnimationManager::new(),
   ```

2. **Settings -> leaves.** Wherever settings reload applies
   `state.settings` (the python-config apply path), mirror existing
   `Effects` fields into the manager so today's behaviour is preserved
   during transition, e.g.:
   ```rust
   use crate::anim_tree::{AnimKey, AnimationManager, CurveKind, Leaf, LeafConfig};
   let bez = |c: [f64; 4]| CurveKind::Bezier(c.map(|v| v as f32));
   let fx = &self.settings.effects;
   self.anim.set_leaf_config(LeafConfig::with_style(
       Leaf::WindowsIn, fx.open_ms > 0,
       fx.open_ms as f32 / 100.0, bez(fx.open_curve),
       &format!("popin {:.0}%", fx.open_zoom * 100.0),
   ));
   self.anim.set_leaf_config(LeafConfig::with_style(
       Leaf::WindowsOut, fx.close_ms > 0,
       fx.close_ms as f32 / 100.0,
       CurveKind::Spring(crate::anim_tree::SpringParams::SPRING_REFLOW),
       &format!("popin {:.0}% fade {:.0}%", fx.close_zoom * 100.0, 100.0),
   ));
   // WindowsMove from fx.move_ms/move_curve; FadeIn/FadeOut from
   // fx.fade_in_ms/fade_out_ms (falling back to open/close when 0);
   // Workspaces from settings.workspaces (transition string,
   // duration/100 speed, curve, "<transition> <percent>%" style).
   ```
   Long term, parse `hl.animation`-style leaves from the Python config
   and drop the `Effects` mirrors. `named_curve(name)` resolves the
   user's curve names (including `spring:<name>`).

3. **One tick per frame.** Next to the existing
   `tick_workspace_transition()` calls (`winit_vk.rs` frame tick,
   `drm.rs` frame tick), before scene draw:
   ```rust
   let now = std::time::Instant::now();
   for key in self.anim.tick_all(now) {
       if key.leaf == crate::anim_tree::Leaf::WindowsOut {
           self.finish_closing_by_id(key.window);
       }
   }
   ```
   (a `finish_closing` variant taking `ClientId` if `finish_closing`
   currently takes `&Window`; the client lookup by id already exists
   in several places). This replaces the `close_ms` expiry at
   `scene.rs:4102-4105` (see bug B1) — once the manager owns close,
   delete that expiry and the duplicated ghost math at
   `scene.rs:4385-4408`.

4. **Open animation readers.** `state.rs` `open_animation_alpha`
   (line 6379) and `open_animation_scale` (line 6408) become lookups,
   keeping their signatures during transition:
   ```rust
   pub fn open_animation_alpha(client: &crate::view::ClientEntry, ...) -> f32 {
       match state...anim.get(AnimKey::new(client.id, Leaf::WindowsIn)) {
           Some(var) => var.current().alpha,
           None => 1.0,
       }
   }
   ```
   These are free functions without `&Kitwm`; either thread `&AnimationManager`
   in (call sites are all in `scene.rs` with `state` handy) or move the
   readers onto `Kitwm`. Scale = `current.size.x / goal.size.x`
   (guard goal 0). Spawn side: at map time call
   `anim.begin_windows_in(client.id, goal_geom, now)` next to where
   `opened_at` is set (`state.rs:3182`), replacing the
   `open_start` late-first-frame heuristic (lines 6367-6377) — spawn
   on first present instead, matching the existing comment's intent.

5. **Move animation.** Replace the arm block in `arrange_views`
   (`state.rs:3909-3969`) with a manager retarget: when the goal
   content rect changed versus the animation's current goal, call
   `anim.begin(key-windowsmove, current_visual_geom, goal_geom, now)`
   or `anim.retarget(...)`; skip when the goal is unchanged (bug B6).
   `tick_move_animations` (`state.rs:4715-4779`) then only copies
   `var.current()` into `client.frame`/element location. Then delete
   `MoveAnim` (`view.rs:43-52`), `ClientEntry::move_anim`
   (`view.rs:196`), and update the `natural_visual` check at
   `scene.rs:1734` to `anim.is_animating(...)`.

6. **Workspace bezier.** `workspace.rs::bezier` (lines 150-171) is a
   duplicate bisection solver. Replace its body with
   `anim_tree::bezier_y(curve.map(|v| v as f32), x as f32) as f64`
   or migrate `Transition::curve`/`PendingSwitch::curve` to
   `CurveKind` and use `eval_progress(elapsed, duration)` in
   `freeze_progress` (line 123-125). Also switch the live-clock gates
   (`transition.time() < 1.0` at `workspace.rs:350`-equivalent in
   `draw_fade`, `scene.rs:365` in `transition_alpha`) to the frozen
   progress (bug B2).

7. **Genie (optional, phase 2).** The cosine ease at
   `genie.rs:696` and `:729` can become
   `anim_tree::bezier_y(curve, t)` once a genie curve setting exists;
   the clock-restart issue (bug B8) is the more important fix.

Expected fallout before integration: `dead_code` warnings for most of
`anim_tree` (the module is intentionally not yet wired in).

## Bug audit of the existing bespoke animations

Found while reading `state.rs`, `view.rs`, `scene.rs`, `workspace.rs`,
`genie.rs`, `settings.rs`. Nothing below was fixed here (shared files
were off-limits); suggested fixes only.

- **B1 — fadeOut is silently truncated by close_ms.**
  `scene.rs:4102-4105` expires closing ghosts purely on
  `close_ms`, while alpha uses the separate `fade_out_ms` clock
  (`scene.rs:4389-4392`). If `fade_out_ms > close_ms`, the window is
  removed mid-fade at alpha `1 - bezier(ft < 1)` — a visible pop.
  The same truncation exists in `state.rs:6440-6441`, and that whole
  `close_animation` function (line 6430) is dead code — no callers
  anywhere in the crate; `scene.rs:4385-4408` reimplements it with
  slightly different capture-restart semantics. Fix: expiry =
  max(close, fade_out) durations, or manager completion (patch step
  3); delete one of the two implementations.

- **B2 — open/maximize/workspace readers resample the clock per call
  site within one presented frame.** `workspace.rs:51-60` documents
  exactly this hazard and freezes progress for workspace transitions,
  but the expiry/gate checks still sample live time
  (`workspace.rs` `draw_fade` `transition.time() < 1.0` at line 350;
  `scene.rs:365` `transition_alpha` `t.time() < 1.0`; `state.rs:4698`).
  Open/close/maximize have no freeze at all: chrome alpha
  (`scene.rs:798`, `:854`, `:967`), `content_alpha`
  (`scene.rs:1741`), open scale (`scene.rs:1705`), and maximize rect
  (`scene.rs:1702`) each call `started.elapsed()` separately
  (`state.rs:6398`, `:6419`, `:6470`). On a slow frame, alpha and
  scale/rect come from different progress values in the same present.
  Fix: tick once per frame (patch step 3), readers use stored
  current values; workspace gates use the frozen progress.

- **B3 — maximize "snapshot" is a 1x1 stub that is created, never
  captured, and never drawn.** `state.rs:2323-2333` allocates a
  `(1, 1)` buffer despite the comment at `state.rs:2319-2322`
  describing a mutter-style appearance snapshot; `view.rs:66` stores
  it, but scene code only ever tests `maximize_anim.is_some()`
  (e.g. `scene.rs:1743`) — the texture itself is never sampled.
  Fix: either capture the old outer rect before
  `apply_set_maximized` (the genie capture at `genie.rs:322ff` is the
  model) or drop the field and the allocation and document
  live-morph-only.

- **B4 — `maximize_progress` clamps away curve overshoot.**
  `state.rs:6474` clamps eased progress to `[0, 1]`, so an expressive
  curve (`y2 = 1.12`) can never overshoot the maximize target, unlike
  `open_animation_scale` which deliberately passes overshoot through
  (`state.rs:6424` and its comment). Fix: lerp unclamped; clamp only
  the resulting rect size to >= 1 px per component.

- **B5 — disabling animations at runtime strands stale state.**
  `tick_move_animations` returns early when `move_ms == 0`
  (`state.rs:4717-4719`) without clearing `client.move_anim`; if
  `move_ms` is later re-enabled, the `t >= 1` path
  (`state.rs:4759-4763`) writes the *stale* `anim.to` rect over the
  current layout frame and relocates the element. Worse:
  `draw_maximize` early-returns when `maximize_ms == 0`
  (`scene.rs:4455-4457`) before its clearing loop
  (`scene.rs:4458-4466`), so `maximize_anim` stays `Some` forever —
  and the chrome/content draws skip clients with `maximize_anim`
  set (`scene.rs:789`, `:957`), leaving the window permanently
  missing its titlebar/content draws until `maximize_ms > 0` again
  and a tick clears it. Fix: in both early-return paths, clear the
  anim fields (and don't mark dirty).

- **B6 — MoveAnim re-arms (clock restart) on every arrange, even when
  the goal is unchanged.** The arm block (`state.rs:3943-3964`)
  compares the new goal frame against `pre` — the last *ticked*
  visual frame — not against an existing `move_anim.to`. Mid-flight,
  goal != pre on every arrange, so each arrange (client commits call
  `arrange_views` directly, far more often than frames tick) creates
  a fresh `MoveAnim` with `started = now` (line 3959) and the full
  `move_ms` duration. Under a commit storm the animation clock keeps
  resetting and the window crawls or never settles. Fix: skip
  re-arming when an existing anim's `to` equals the new goal;
  retarget only on goal change, from the current visual value
  (the manager's `retarget` does exactly this).

- **B7 — hardcoded 800 ms open-suppression window for moves.**
  `state.rs:3926-3928` suppresses windowsMove for 800 ms after
  `opened_at`, unrelated to configured `open_ms`: with
  `open_ms > 800`, a move anim arms while the pop-in scale is still
  running and `tick_move_animations` fights the scale rect
  (`scene.rs:1704-1717` prefers maximize, else scale, while move tick
  rewrites `frame.content` at `state.rs:4762-4768`). Fix: derive the
  suppression from the windowsIn leaf completion (manager), or at
  minimum from `settings.effects.open_ms`.

- **B8 — genie restarts its clock inside draw; `is_active` can lie.**
  `genie.rs:705-709` resets `started` after the first capture and
  `genie.rs:751` resets it every frame while the shader program is
  not ready — if the program never becomes ready, the fold never
  completes, the window is excluded from live draws
  (`state.rs:786`) yet never marked minimized: a stuck invisible
  window with no timeout. Meanwhile `is_active()` (`genie.rs:143-145`,
  measured from the last restart) gates keep-rendering decisions at
  `drm.rs:1086`, `state.rs:3604`, `winit_vk.rs:258`; during a first
  capture slower than the fold duration it reports false while
  `draw` still owns the animation. `draw` also computes progress
  twice (`genie.rs:694-697` and `:727-730`) around the capture, and
  hardcodes a cosine ease (`:696`, `:729`) with no curve setting,
  unlike every other animation. Fix: bound the not-ready retry with a
  deadline that falls back to plain minimize/restore; base
  `is_active` on a start deadline set once at `minimize`/`restore`.

- **B9 — workspace bezier bisection assumes monotonic `x(t)`.**
  `workspace.rs:152-171` bisects 24 times, valid only when the
  x-curve is monotonic. Hyprland's Lua curve parser admits
  coordinates in `[-1, 2]` (`LuaBindingsConfigRules.cpp:302`), so a
  config with `x1`/`x2` outside `[0, 1]` makes this solver converge
  to the wrong branch; the user's current curves are all inside
  `[0, 1]`, so this is latent. Non-finite curve input silently falls
  back to linear (`workspace.rs:154-156`), masking config typos.
  Fix: delegate to `anim_tree::bezier_y` (patch step 6); log on the
  non-finite fallback.

- **B10 — `Effects` defaults drift from Hypr modelled values.**
  `settings.rs:496-509`: `open_ms = 0`, `close_ms = 0`, `move_ms = 0`
  (no window animations out of the box, unlike Hyprland's defaults);
  `open_curve`/`close_curve` are both `[0.05, 0.9, 0.1, 1.0]` —
  `y2 = 1.0`, not the user's `md3_expressive` 1.12, and windowsOut is
  a bezier rather than the user's spring. If the Python config sets
  these, the drift is invisible; if it does not, first-run behaviour
  differs from the reference the rewrite targets. Fix (with patch
  step 2): seed from `AnimationManager::seeded_defaults()` or align
  the `Effects::default` constants and document which is canonical.

## Verification

- `cargo test -p kitwm anim_tree` — 30 tests in this module
  (bezier endpoints/inverse/overshoot/monotonicity, spring settle/
  overshoot/critical/overdamped/NaN-safety, retarget continuity for
  bezier and spring incl. velocity, popin 85% scale, popin rect
  centring, slidefade 20% sign/scale, multi-token style parsing,
  speed*100 conversion, seeded-leaf values vs `general.lua`,
  parent-chain resolution, full windowsIn/windowsOut lifecycles,
  disabled-leaf instantness, cancel/retarget).
- The module is std-only and also passes standalone:
  `rustc --edition 2024 --test crates/kitwm/src/anim_tree.rs`.
