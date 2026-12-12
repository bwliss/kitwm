# Window frame plan (`window_frame.rs`)

One pure function computes a window's complete draw plan for a
present: `plan_window_frame(&FrameInput) -> WindowFramePlan`
(`crates/kitwm/src/window_frame.rs`). It consolidates the geometry
math that `scene.rs` previously recomputed at each draw site
(`draw_windows`, `draw_windows_local_blur`, `draw_content_element`):
goal frame, animated visual rect, committed buffer geometry, client
margin clip, stretch-vs-crop transform, titlebar-junction radii and
alpha clamping. No renderer or compositor state is touched; the same
input always yields the same plan.

## Inputs (`FrameInput`)

Logical rects mirror `view::WindowFrame` (`frame.content`,
`frame.outer()`); physical sizes mirror `scene.rs` conversions.

| Field | Meaning |
|---|---|
| `goal_outer`, `goal_content` | Layout goal rects, logical. |
| `current_outer`, `current_content` | Animated current rects, logical. Used directly when set (moving windows are never re-derived from the goal); a lone rect derives its counterpart by proportional remap between the goal outer/content boxes. |
| `popin` | Optional `PopinSpec { style, eased, closing }`; fills missing current rects via `anim_tree::popin_rect` on the **outer** box (5px..goal clamp, centred). |
| `buffer_size` | Committed surface geometry size, physical (`window.geometry()` size at scale — the visible size, content minus margins). |
| `content_insets` | Client margins `(L, T, R, B)`, logical (`visible_margins`). |
| `outer_margins` | Extra extent `(L, T, R, B)`, logical, around the outer rect for backdrop capture/shadow. Zero = today's behaviour. |
| `scale` | Output scale (sanitised: non-finite/<=0 becomes 1). |
| `outer_radii` | Base radii `[TL, TR, BR, BL]`, logical. |
| `titlebar_radius`, `titlebar_bottom_radius` | Outer top radius (bar present) and content junction radius (attached bar), logical. |
| `alpha` | Already-eased alpha; clamped to `0..=1` in the plan. |
| `stretch_allowed` | Pre-commit squish permit (buffer not yet at goal size). |
| `natural_visual` | Interactive-resize crop mode (committed natural buffer). |
| `titlebar_present`, `titlebar_attached`, `border_present`, `border_includes_titlebar`, `shadow_present` | Decoration presence flags. |

## Outputs (`WindowFramePlan`)

Physical rects unless named `_logical`; radii logical unless
`_physical()` (`content_radii_physical()` scales by the plan scale —
`draw_content_element` expects logical radii and scales internally).

- `mode`: `ContentMode::Stretch | NaturalCrop` (helpers `is_stretch()`, `is_natural()`).
- `draw_content_rect`: visible-surface destination. Stretch: the
  current visible rect. NaturalCrop: natural buffer size anchored at
  the current visible top-left.
- `clip_rect`: shader clip (`TextureClip`) rect — current content
  inset by client margins. Content is sampled at natural texel
  alignment and cropped by this rect; never fractional-crop the
  source rect (that softens text).
- `content_transform`: `(source, destination)` physical pair for
  `draw_content_element`/`draw_element_scaled`, replicating
  `scene.rs` precedence (differing current rect first, then the
  buffer-lag stretch pair, else identity `None`).
- `content_rect`, `outer_rect` (+ `goal_*_rect`): current/goal boxes.
- `current_outer_logical`, `current_content_logical`,
  `goal_content_logical`: for decoration element builders that take
  logical rects (titlebar/border/shadow).
- `content_radii`, `outer_radii`: junction rules applied — content
  top = titlebar bottom radius iff attached bar present, else base
  outer radius; outer top = titlebar radius iff bar present.
- `backdrop_capture_rect`: full outer including `outer_margins`,
  physical, pre-clamp (caller intersects with the target as today).
- `silhouette_rect` (= current outer), `shadow_rect`
  (silhouette + outer margins, `None` if absent), `border_rect`
  (outer if border includes titlebar, else content; `None` if absent).
- `alpha`: clamped `0..=1`. `clip_margin_ratio`: margin scaling used
  for the clip (visual ratio in Stretch, `(1, 1)` in NaturalCrop).

All sizes clamp to >= 1px; radii clamp to finite >= 0 and pass
through otherwise (no fitting — matching current draw sites).

## Mode decision table

Checked in this order (`goal_visible` = goal content inset by client
margins at scale; `buffer == goal_visible` is the committed test):

1. `natural_visual` -> **NaturalCrop**: natural size at the current
   visible top-left, clip crops to the current visible rect, exposed
   edge shows live blur.
2. Buffer lagging goal + `stretch_allowed` -> **Stretch** (squish):
   draw covers the current visible rect, `clip == draw`.
3. Buffer lagging goal, no permit -> **NaturalCrop**.
4. Buffer at goal, current animating away from goal -> **Stretch**
   onto the current rect (pop-in / visual scaling; `natural_visual`
   selects crop instead for maximize/move visuals, as today).
5. Settled -> NaturalCrop identity (`clip == draw == buffer`).

Hyprland references: `SurfacePassElement.cpp::getTexBox` (interactive
resize keeps natural size; stale/small surfaces scale onto the
reported box; oversized boxes clamp to the window box — the
"small surface" branch) and
`WindowAnimationController.cpp::applyPopin` (end size =
`goal * fraction` clamped to `[5px, goal]`, centred; Kit's
`anim_tree::popin_rect` mirrors it). Render order remains
shadow -> backdrop blur -> surface -> border/titlebar per window,
as in `Renderer.cpp::renderWindow` and Kit's `AGENTS.md` invariants.

Helpers: `popin_current_rects` (outer-centred pop-in incl. content
remap), `scaled_center_outer` (today's open-zoom math),
`transform_rect_logical`, `phys_rect` (scene's corner-rounding),
`clamp_alpha`, `sanitize_scale`.

## FrameClock

`FrameClock` samples `Instant` once per present
(`FrameClock::sample()`; injectable via `FrameClock::at`).
`elapsed_since(start)` saturates at zero, `fraction(start, duration)`
clamps to `0..=1` (zero duration = complete),
`deadline(budget) = sample + budget`, `advance(by)` moves the sample
monotonically. Scene-local timers in `draw_windows_local_blur`
(element build 2420, backdrop capture 2682/2714, entry draw
2737/2948) and render-acquisition deadlines (1906, 1973, 2163, 2739,
2947) should derive from one clock sampled at the top of each draw
function. Threading the same instant through
`state.rs::open_animation_alpha` (6637), `open_animation_scale`
(6658), `close_animation` (6678), `maximize_progress` (6709) and
`workspace.rs::Transition::time` (109) is the follow-up that makes
open/maximize/transition progress single-sampled too; those helpers
still sample internally until then.

## Integration patches for `scene.rs` (main agent)

Line anchors are as of this doc; locate by symbol if they drift.
`use crate::window_frame::{plan_window_frame, FrameInput};` at the
top of `scene.rs`. Build the input identically in both draw paths:

```rust
let buffer_geo = { /* scene.rs:1718-1723 today */ };
let natural_visual = /* scene.rs:1724-1736 today */;
let goal_content = client.frame.as_ref()
    .map_or(Rectangle::from_size((1, 1).into()), |f| f.content);
let goal_outer = client.frame.as_ref().map_or(goal_content, |f| f.outer());
let plan = plan_window_frame(&FrameInput {
    goal_outer,
    goal_content,
    current_content: visual, // maximize/pop-in rect computed today
    current_outer: None,     // outer derived by remap, as today
    popin: None,             // or a PopinSpec to use popin_current_rects
    buffer_size: buffer_geo,
    content_insets: visible_margins(window, goal_content.size),
    outer_margins: (0, 0, 0, 0), // zero preserves today's capture rect
    scale,
    outer_radii: [eff_radius.max(0) as f32; 4],
    titlebar_radius: settings.titlebar.radius.max(0) as f32,
    titlebar_bottom_radius: settings.titlebar.bottom_radius.max(0) as f32,
    alpha: content_alpha * crate::state::open_animation_alpha(client, settings),
    stretch_allowed: !state.edge_resize_active,
    natural_visual,
    titlebar_present: client.titlebar_visible
        && client.frame.as_ref().is_some_and(|f| f.bar.is_some()),
    titlebar_attached: settings.titlebar.attached,
    border_present: client.border.is_some(),
    border_includes_titlebar:
        crate::decor::effective(settings, client, is_focused).border_include_titlebar,
    shadow_present: client.shadow.is_some(),
});
```

### `draw_windows`

1. Delete the radii junction block (1682-1695), the second alpha
   clamp (1741-1742), and the `buffer_geo`/`natural_visual`
   computations as separate locals (they move into the input above).
   `Data` (1634): drop `radii`, `content_alpha`, `buffer_geo`,
   `natural_visual`, `visual`, `content`; add
   `plan: crate::window_frame::WindowFramePlan`. Keep the titlebar
   tuple computation (1752-1788) unchanged.
2. Second loop: titlebar visual remap (1805-1815) becomes
   `transform_rect_logical(rect, entry.plan.goal_content_logical,
   entry.plan.current_content_logical)` unconditionally (identity
   when settled). Border (1826): pass
   `entry.plan.current_content_logical`. Shadow size delta
   (1846-1847): `entry.plan.goal_content_logical.size`.
3. Delete `content_phys` + transform match (1853-1881).
   `WindowDraw` (1229): drop `radii`, `content_alpha`,
   `content_phys`, `margins`, `natural_visual`, `transform`; store
   the `plan` instead.
4. Draw loop (1916-1971): `frame.set_content_alpha(draw.plan.alpha)`;
   shadow via `draw.plan.content_transform`; delete the clip block
   (1921-1947) for `let clip_rect = draw.plan.clip_rect;`;
   `draw_content_element(..., clip_rect, draw.plan.content_radii,
   draw.plan.content_transform, draw.plan.is_natural())`.

### `draw_windows_local_blur`

1. `Entry` (2312): drop `outer`, `outer_phys`, `content_phys`,
   `visual_phys`, `natural_visual`, `content_transform`,
   `content_radii`, `outer_radii`, `alpha`; add `plan`. Keep
   `margins` (still used by the two-piece patch inset at 2767-2781).
2. Gathering: delete radii (2397-2404), alpha clamp (2412), and the
   `content_transform`/`natural_visual` block (2531-2562; hoist its
   `buffer_geo` computation into the input). Titlebar visual match
   (2452-2462) and border (2500) switch to the plan logical rects as
   above; shadow delta (2443-2444) uses
   `plan.goal_content_logical.size`; `outer`/`outer_phys`
   (2502-2506) deleted; opaque test (2510) reads `plan.alpha`.
3. Capture: `let clamped = entry.plan.backdrop_capture_rect
   .intersection(...)` (2602) — identical today with zero outer
   margins; the cached-patch key already compares `capture_rect`
   (2669), so it stays correct if margins become nonzero. The xray
   wallpaper tuple (2613) keeps `entry.plan.outer_rect` (xray maps
   the whole output, it does not use the capture rect). The dead
   inset `rect` computation (2619-2636) can go with `entry.margins`
   retained for the draw-side two-piece math.
4. Entry draw: alpha (2749) and shadow transform (2757) from the
   plan; two-piece patch radii from `plan.outer_radii` /
   `plan.outer_radii_physical()` (2794-2799, 2824-2829), band height
   from `plan.outer_rect.size.h - plan.content_rect.size.h`
   (2810-2814); delete the clip match (2878-2922) for
   `let clip_rect = entry.plan.clip_rect;` and pass
   `plan.content_radii`, `plan.content_transform`,
   `plan.is_natural()` to `draw_content_element` (2924-2932).

### Follow-ups (same shapes, not required for R2 wiring)

- `draw_blurred_windows` (2127-2149) repeats the radii/alpha math at
  legacy scale 1; a plan with `scale: 1.0` fits it unchanged.
- `scene.rs::transition_alpha` (361-376) takes
  `Transition::progress()` (already frozen per frame in
  `workspace.rs`); the remaining live samplers listed under
  FrameClock above can adopt `clock.fraction(start, duration)`.
- Known deliberate deviation: in the buffer-lag + margins corner,
  the plan clip insets margins at the visual ratio (the
  `draw_windows_local_blur` precedent), where `draw_windows` used
  the transform (lag) ratio at 1925-1929. Zero-margin windows are
  unaffected; margin windows shift the clip by
  `(lag_ratio - 1) * margin`, and the plan behaviour is the
  consistent one.

## Tests

In-module (`#[cfg(test)]`, run `cargo test -p kitwm window_frame`):
identity (clip == draw, radii passthrough), stretch covers goal,
natural crop (size kept, clip == current, radii unchanged),
pop-in centre anchor + 5px clamp (helper and plan input),
`scaled_center_outer` centre preservation, attached-titlebar
junction radii (attached and unattached), margin/inset exact shift
at scale 1 and 2 incl. backdrop/shadow/border rects, alpha clamp
(1.12 -> 1, negative -> 0), degenerate zero/negative sizes clamped
>= 1 without panic, `phys_rect` rounding, moving-rect passthrough,
and `FrameClock` inject/advance monotonicity.
