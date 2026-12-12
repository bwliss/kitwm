# Titlebar frame geometry (R3)

`crates/kitwm/src/titlebar_frame.rs` plans a window's frame once, as pure
geometry: one outer box in, every rect/radius a draw site needs out. It
replaces bar geometry recomputed at each use site (frame builders in
`state.rs`, pseudo-bars and transforms in `scene.rs`, silhouette/radius
selection in `decor.rs`, radii/traffic/title math inside
`titlebar.rs::Bar::update`).

Line numbers below are as read at integration time (Dec 2026); re-grep
the quoted symbol if they drift.

## Model

- Corner radii are `[tl, tr, br, bl]`, fitted to their rect (half the
  smaller dimension; non-finite/negative → 0), matching
  `titlebar::rounded_sdf` clamping.
- `outer` is the full window box for attached and hidden bars. For a
  detached bar it is the **content box**; the bar expands upward from
  it. The caller keeps the work-area clamp for floating windows
  (`state.rs` floating arrange, `bar_y` clamped to the area top).
- `bar_height` is the reserved strip (`titlebar::Style::reserved`,
  height + gap), as `state.rs` builds frames today. The bar texture
  still rasters at `Style::height`; draw sites stretch it over
  `bar_rect` (existing behavior, gap included).
- `bar_visible` is effective visibility after fullscreen auto-hide,
  not the raw enabled flag.
- `outer_radii[0..2]` carries the top radii (titlebar radius while a
  bar is attached, per `decor::border_for`); `[2..4]` the content's.
- `scale` is carried for parity; the plan is logical and
  scale-invariant (tested).

## API

| Item | Meaning |
|---|---|
| `IRect {x,y,w,h}` | Logical-pixel rect. `from_smithay`/`to_smithay` convert to `view::WindowFrame`'s `Rectangle<i32, Logical>` (= `window_frame::LogicalRect`); `union`, `right`, `bottom`. Own type because `rules::layout_semantics::IRect` is tiling-internal; when integrating against `window_frame.rs`, fold it in or swap the two converters for the alias. |
| `TitlebarFrameInput` | `outer`, `attached`, `bar_visible`, `bar_height`, `outer_radii`, `bar_bottom_radius`, `border_width`, `scale` |
| `plan_titlebar_frame(&input) -> TitlebarFrame` | The one plan. See rects below. |
| `TitlebarFrame.bar_rect` | Attached: top strip inside outer. Detached: outer expanded upward by `bar_height`. Hidden/zero-height: `None`. |
| `content_rect` | Below the bar (attached, ≥1px always), else the full outer box. Hiding never reflows content. |
| `border_rect` | Always the outer box. |
| `shadow_rect` / `silhouette_rect(frame)` | Bar ∪ content: outer box for attached/hidden, upward-expanded box for detached. |
| `bar_overlay_rect` + `bar_overlay_radii` | When hidden: top strip inside outer where the fullscreen reveal bar draws over content; radii = outer top, square bottoms. |
| `content_radii` | Attached: top = `bar_bottom_radius` (junction), bottom = outer bottom. Else outer radii. |
| `bar_radii` | Attached: top = outer top, bottom = `bar_bottom_radius`. Detached: top radius on all corners (what `Bar::update` rasters). |
| `border_radii_inset` | Per corner `max(0, outer − border_width)`, fitted to the ring hole — `decor::build_border_pixels` semantics. The rasterizer still clamps the width itself (`decor.rs` min-dim rule); pass it the same clamped width. |
| `bar_slide_offset(progress, bar_height, attached)` | 0 hidden … `bar_height` shown, linear in eased progress. Detached → 0. |
| `bar_slide_dy(progress, bar_height, attached)` | Same in scene's sign convention (0 shown, `-bar_height` hidden); detached → 0. |
| `traffic_cluster_width(count, glyph_size, spacing)` | `count*size + (count−1)*spacing`. |
| `traffic_left(bar, slot, count, padding, spacing, glyph_size)` | Absolute cluster left edge for `Slot::{Left,Center,Right}`. |
| `traffic_light_layout(bar, slot, count, padding, spacing, glyph_size) -> Vec<IRect>` | Glyph boxes, vertically centered on the bar. Coordinates are output coords; raster adds the shadow pad as today. |
| `traffic_hit_rects(glyphs, spacing)` | `Bar::update` hit boxes: half-gap each side, tiling exactly. |
| `title_limits(bar, padding_x, gap, left_occupied_right, right_occupied_left)` | Title x-range yielding to side slots, never inverted. |
| `title_rect(bar, slot, left, right)` / `centered_title_rect(bar, left, right)` | Title area (`rect.w` is the ellipsize/clip width); center keeps the symmetric-reserve rule from `titlebar.rs`. |

No RTL: titlebar slots are `titlebar::Align::{Left,Center,Right}` plus
`traffic_order`; there is no mirroring anywhere in `titlebar.rs`, so
`Slot` mirrors `Align` 1:1 and nothing else.

## Two deliberate divergences from current behavior

1. **Detached fullscreen bars stop sliding.** Today
   `scene::fullscreen_bar_slide` (scene.rs:31) ignores `attached` and
   slides the overlay bar for detached windows too.
   `bar_slide_offset` returns 0 when detached, per R3. If detached
   fullscreen should keep sliding, drop the `attached` gate in
   `bar_slide_offset` only — one line.
2. **Detached shadow includes the bar.** Today `decor::shadow_for`
   uses the content rect alone for detached bars (decor.rs:575) and
   the bar texture's own shadow is suppressed scene-side
   (scene.rs:580). The plan's `shadow_rect` is the full silhouette;
   with it, the suppression and the dual-shadow bookkeeping go away.
   `border_rect` stays the outer (content) box for detached, matching
   `border_include_titlebar = false`; callers with it true should use
   `silhouette_rect(frame)` — the helper exists for exactly that.

## Audit: geometry recomputed outside one plan

| Site | What it recomputes | Replacement |
|---|---|---|
| `state.rs:3800` tiled frame build | `reserved().min(h-1)` split into bar/content | `plan_titlebar_frame` with outer = placement rect → `bar_rect`/`content_rect` |
| `state.rs:3850` maximized frame build | Same split, second copy | Same call |
| `state.rs:3915` floating frame build | Bar stacked above home content, `bar_y` area clamp `:3920` | Plan detached (outer = content box); keep area clamp on the input |
| `state.rs:3875` fullscreen frame | `bar: None`, content = area | Plan hidden (`bar_visible=false`) → overlay rect |
| `state.rs:4196` `set_window_geometry` | Patches `bar.loc/size` from content (`content.y − bar.h`) — assumes detached stacking even for attached/tiled | Re-plan from new outer; assign both rects |
| `state.rs:4392` `move_window_frame` | Delta-shifts bar (`:4406`) | Translate outer, re-plan (or translate plan rects) |
| `state.rs:2390` unmaximize restore | Patches bar from restore content | Re-plan |
| `state.rs:4047` + `:4956` move anim | Captures `bar_dy`, reapplies bar from animated content rect | Plan per frame from the animated outer rect (content + planned bar offset) |
| `state.rs:4119` `titlebar_at` | Inside-outer/inside-bar tests from `frame` | Test against planned `bar_rect` (hit consumes `content` too) |
| `state.rs:4284` `resize_zone_at` | Bar exclusion test from `frame.bar` | Planned `bar_rect` |
| `view.rs:23` `WindowFrame::outer` | Min/max union of bar+content | `silhouette_rect` (keep `outer()` only as the detached content-box accessor during migration) |
| `scene.rs:31` `fullscreen_bar_slide` | Strip/bar hit ranges from content+`bar_h` (`:63`), slide sign (`:101`) | `bar_overlay_rect` for the strip; `bar_slide_dy` for the offset. Timing/state stays. |
| `scene.rs:470` pseudo-bar | Builds overlay rect from content top + `style.height` (`:475`); chase patch `:490` rewrites bar x/w from content | Planned `bar_overlay_rect` (hidden case) / `bar_rect` |
| `scene.rs:522` gate sigs + `:550` `CHROME_GATE` | `TitleSig`/`BorderSig` gather bar_w/outer/content separately; shadow suppression `:580` clones style to kill bar shadow | Key gates on the planned frame (bar size + radii + overlay); delete suppression once decor uses `shadow_rect` |
| `scene.rs:683` `refresh_shadows_gated` | Re-derives pseudo bar width for fullscreen (`:690`) | Planned rects |
| `scene.rs:800` `Chrome::build` | `texture_location(bar.loc)`, dst = bar + 2·pad (`:802`) | Planned `bar_rect` expanded by `Bar::pad` (texture rect = `bar_rect` grown by pad; `titlebar.rs:2292` does the loc half) |
| `scene.rs:1569` `transform_rect` + uses `:1807`, `:2461`, `:2504`; `state.rs:2299` | Maps bar/outer rects content→visual per draw site | Plan once on the visual outer, transform `shadow_rect` once; bar/border follow |
| `scene.rs:1686`, `:2129`, `:2399` | Attached content-radius squaring, three copies | `content_radii` / outer top radii from the plan |
| `scene.rs:1752` + `:2450` titlebar tuples | Per-draw-path bar loc/size; fullscreen branch `:1768`/`:2472` with `fs_bar_slide` gate | Planned rects; overlay branch uses `bar_overlay_rect` shifted by `bar_slide_dy` |
| `scene.rs:2426` shadow element | Anchored `content.loc + shadow.offset`, size delta vs `built_content` | Anchor to `shadow_rect` origin |
| `scene.rs:4283` close snapshot | Bar loc recomputed relative to frame outer (`:4291`) | Planned rects minus `shadow_rect` origin |
| `decor.rs:568` `shadow_for` | `attached_bar` test, silhouette pick `sil` (`:575`), top radius pick (`:576`), hole duplicate (`:664`), key bits (`:581`) | `shadow_rect` + `bar_radii[0]` from the plan |
| `decor.rs:771` `border_for` | `titlebar_visible`/`outer` pick (`:772`), radius construction (`:792`), key bits (`:780`) | `border_rect` (or `silhouette_rect` when `border_include_titlebar`), radii from plan; inset via `border_radii_inset` |
| `titlebar.rs:1770` `Bar::update` radii | `attached ? bottom_radius : radius` pick + radii array (`:1793`) | `bar_radii` from the plan (pass the plan, or its radii, into update) |
| `titlebar.rs:1960` bottom outline | Inset re-picks attached/bottom radius (`:1962`) | `bar_radii[2]` |
| `titlebar.rs:2001` traffic layout | Box width, `traffic_left` by slot, float `cy`, hit rects (`:2110`) | `traffic_light_layout` + `traffic_hit_rects`, offset by shadow pad |
| `titlebar.rs:2180` title limits/area | Left/right limits, `centered_title_area` | `title_limits` + `title_rect` |
| `titlebar.rs:1697` raster gate + `:1719` hysteresis | `style_key` (width,height,radius,bottom_radius,shadow) and frozen-width logic; `scene.rs:442` passes `frozen=false` | Gate key = planned bar size + `bar_radii` (+ style revision). Hysteresis can key on planned width changes uniformly. |
| `workspace.rs:215` snapshot rect | Outer + pad expansion recomputed | `silhouette_rect` grown by pad |
| `genie.rs:351`/`386` synthesized frame | Content/bar re-derived from outer + `reserved()` when frame is `None` | Planned attached split |

## Integration sketch (per file)

`state.rs` frame builders (three sites above): build the outer rect
the layout already computes, then

```rust
let plan = crate::titlebar_frame::plan_titlebar_frame(&crate::titlebar_frame::TitlebarFrameInput {
    outer: IRect::from_smithay(outer_rect),
    attached: self.titlebar_style.attached,
    bar_visible: client.titlebar_visible && !client.game_mode_active(),
    bar_height: self.titlebar_style.reserved(),
    outer_radii: [tb_radius, tb_radius, eff_radius, eff_radius],
    bar_bottom_radius: self.titlebar_style.bottom_radius as f32,
    border_width: effective.border_width,
    scale: 1.0,
});
frame = WindowFrame { bar: plan.bar_rect.map(IRect::to_smithay), content: plan.content_rect.to_smithay() }
```

(floating: outer = content box, attached from style; fullscreen:
`bar_visible = false`, outer = area.)

`decor.rs`: `shadow_for` silhouette ← `plan.shadow_rect`, hole radii
← `plan.bar_radii`/`content_radii`; `border_for` outer/radii ←
`border_rect` + `outer_radii` (pass `border_radii_inset` into
`build_border_pixels` instead of recomputing the inset there).

`scene.rs`: draw paths take bar loc/size from the plan (plus pad),
fullscreen overlay from `bar_overlay_rect` + `bar_slide_dy`; gate
signatures hash the plan; delete the bar-shadow suppression
(`:580`) once the window shadow covers the silhouette.

`titlebar.rs::Bar::update`: take `bar_radii`, traffic glyph/hit
rects, and title rect from the plan helpers (add pad offsets at the
existing texture-coordinate sites); raster gate key includes planned
bar size + radii.
