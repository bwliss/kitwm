# Render artifacts: blur / shadow / border raster layer (Phase R5)

Scope: `crates/kitwm/src/decor.rs` (owned here), with read-only evidence
from `scene.rs`, `titlebar.rs`, `crates/copland`, the vendored
`smithay-renderer-vulkan`, and the Hyprland reference
(`references/hyprland/`, read-only). Line numbers are post-fix unless
marked "was".

Verify: `cargo test -p kitwm` — 246 passed, 5 ignored (decor: 12 passed,
1 ignored bench). `cargo build -p kitwm` ok.

## Already-correct pieces (verified, not changed)

- **Opacity applied once in the shadow LUT.** `ShadowStyle.color[3]`
  stays `1.0` (`decor.rs` in `shadow_for`, comment at the style build)
  and the LUT applies `shadow_opacity` exactly once
  (`decor.rs:824`). No squaring.
- **Titlebar shadow suppression is deliberate, not a bug — for
  attached bars.** `scene.rs:580-586` (`refresh_window_chrome`) turns
  off the bar's own shadow when the window shadow is enabled because
  the compositor silhouette covers the outer rect incl. the bar;
  both together double-darken the top edge. See artifact 1 for how
  the hole bug compounded this, and the scene sketch below for the
  detached-bar case where the suppression is wrong.

## Artifact catalog

### 1. Shadow silhouette vs attached-titlebar junction — REPRODUCED, FIXED

Two defects, both in the old interior-hole subtraction:

- **Wrong hole frame (root cause).** Canvas pixels are relative to
  the silhouette rect (`mx + mask_off_x`), but the old code computed
  hole coordinates relative to the *content* rect:
  `sx = (mx + mask_off_x) - hole_x` with
  `hole_x = hole.loc.x - content.loc.x` (was `decor.rs:674-675,704-705`).
  For an attached bar `hole.loc.y - content.loc.y = -bar_height`, so
  the hole was shifted **up by the bar height**: shadow was erased
  in a bar-height band above the window's top edge and leaked
  unsubtracted through the bottom bar-height strip and the bottom
  corner arcs. The top-edge loss was masked by the titlebar's own
  shadow — except `scene.rs:580-586` suppresses that shadow exactly
  when the window shadow is on, so attached windows with shadows on
  had no top shadow from either source.
- **Single-rect hole vs footprint junction.** The hole was one rect
  (outer/content) with radii `[titlebar.radius, titlebar.radius,
  eff.radius, eff.radius]` — it did not match the drawn footprint
  where the bar's bottom radius (`settings.titlebar.bottom_radius`)
  or client margins step the silhouette at the junction (see 2).

Fix (`decor.rs:567-660`, hole build at `decor.rs:840`): holes are now
`ShadowHole` rects relative to the **silhouette** top-left, built by
`shadow_hole_rects` (`decor.rs:610`) as the union of the attached bar
rect (radii `[titlebar.radius ×2, bottom_radius ×2]`, matching the
bar texture) and the visible content rect (radii `[bottom_radius ×2,
eff.radius ×2]` when attached, uniform otherwise — exactly the
scene content-clip radii). `shadow_hole_keep` (`decor.rs:646`) is
`1 - max(coverage)` with per-rect deep-inside/far-outside fast paths.
Margins + bottom radius are folded into the shadow cache keys
(`hole_mix` in `shadow_for`) so a footprint change rebuilds.

Tests: `shadow_holes_match_visible_footprint_and_sil_frame`,
`shadow_holes_half_scale_and_detached`.

### 2. CSD margins: hole must match clipped footprint — REPRODUCED, FIXED (decor side)

Scene clips content to the *visible* rect (`visible_margins`,
`scene.rs:330`, clip at `scene.rs:2878-2922` in
`draw_windows_local_blur`), but the old shadow hole was the full
content/outer rect **including transparent margins**. Across the
margin ring the client's own shadow fades to zero at the texture
edge while the compositor shadow jumped from subtracted (inside
hole) to full blurred strength (outside hole) over the 1px AA ramp
— a bright/dark rim one margin-width away from the visible surface,
plus double-darkening where margin shadow overlapped the leaked
interior at the bottom (artifact 1).

Fix: hole = union of attached bar + visible content
(`visible_content_rect`, `decor.rs:681`, margins via
`visible_margins`, `decor.rs:665`, mirroring `scene.rs:330`). The
compositor shadow now continues under the transparent margins and
ends at the same edge the client shadow fades at. Note the
trade-off honestly: in the margin ring the compositor shadow is
present under the client's own shadow pixels, so margin-adjacent
darkening is the sum of both — continuous, but stronger than a
no-shadow client. Shrinking the *silhouette* itself to the visible
rect would avoid the sum; that changes the mask rect/radii fitting
and is left to the main agent if wanted (see sketches).

Scene-side follow-up (one-liners, main agent):

- `ShadowSig` (`scene.rs:159-165`) and `settings_fingerprint`
  (`scene.rs:253-259`, hashes only `titlebar.radius`) don't include
  margins or `bottom_radius`; a margin/bottom-radius-only change
  waits for the 2s revalidation. Add both to the fingerprint/sig.
- Bar-shadow suppression (`scene.rs:584-586`) should also require
  `settings.titlebar.attached`: for a detached bar the compositor
  silhouette is content-only, so suppressing the bar shadow leaves
  the bar shadowless entirely.

### 3. Backdrop two-piece seam — NOT reproduced as drawn; 1px rounding risk is scene-side

In `draw_windows_local_blur` (`scene.rs:2760-2839`): one capture +
one blur of the full clamped outer rect, so band and main piece
share blur radius/passes and texel registration. The main piece
starts at the patch top when a titlebar is present
(`top_inset = 0`, `scene.rs:2768`), and the band is drawn over the
main piece's top `band_h` rows with identical source texels — the
overlap writes the same colors twice, so no seam line even at the
band's bottom edge. Band/main corner AA differs only at the outer
corners, which is the point of the split.

Residual risks (scene sketches for the main agent, none observed in
decor):

- **Additive rounding at fractional scale.** `inset_phys(v) =
  (v * scale).round()` applied to `patch_dest.loc` (`scene.rs:2769`)
  can differ by 1px from per-corner rounding of the visible rect
  (`phys_rect` uses `to_physical_precise_round` per corner,
  `scene.rs:1556-1566`), because `round(a)+round(b) != round(a+b)`
  when the fractional parts cross .5. Sketch: compute the visible
  rect in physical space once via per-corner rounding and derive
  `main_dest`/`main_src` from it instead of additive insets.
- **Clamped band height.** `band_h` is computed from the unclamped
  `outer_phys` height minus content height (`scene.rs:2813-2814`)
  but anchored at the (possibly clamped) `patch_dest.loc`, so a
  window partially offscreen top gets a band that is too tall
  (clamped to patch height) with the arc drawn at the screen edge.
  Sketch: derive `band_h` from the clamped outer intersection.
- **Dead inset capture rect.** The inset `rect` built at
  `scene.rs:2619-2635` is never used — capture/cache key on the
  full `capture_rect`. Remove it or wire it as intended.

### 4. Blur noise seed / flicker — NOT reproduced; grain is window-locked (optional vendored patch)

The grain seed is **constant**, not per-frame: vendored
`NativeBlur::render` passes `noise = [intensity, mono, 0.0, 0.0]`
(`third_party/smithay-renderer-vulkan/src/blur.rs:258-263`), and
`blur.frag` hashes `floor(gl_FragCoord.xy) + pc.noise.z`
(`shaders/blur.frag:26-27`). No time input anywhere — no flicker
from the seed. Hyprland reference: `blurFinish.glsl` hashes
`v_texcoord` (screen-space), also static.

One real difference: Kit's `gl_FragCoord` is **capture-local**
(the blur output texture is capture-sized), so grain is locked to
the capture/window and swims with it while dragging; Hyprland's is
screen-locked. If screen-locked grain is wanted, the main agent
must thread a seed/offset through the vendored API (no decor or
scene-only fix exists — `BlurOptions` has no seed field):

- `third_party/smithay-renderer-vulkan/src/render_helpers/blur.rs:4-14`
  — add `seed: f32` to `BlurOptions` (update the three constructors
  at `:16-38` and the `pass_regions` test struct literals in
  `blur.rs:499-503,567-571`).
- `third_party/smithay-renderer-vulkan/src/blur.rs:258-263` — pass
  `options.seed` as `noise[2]`; scene would set it to
  `capture_rect.loc` (physical px) per window.
- `third_party/smithay-renderer-vulkan/src/shaders/blur.frag:26` —
  add the capture origin in texels to `cell` (or accept the seed
  already being in texel units). Requires recompiling `blur.frag.spv`.
- Intermediate passes pass `noise: [0.0; 4]`
  (`src/native.rs:3295`) — only the final `draw_blur` adds grain,
  so no other site needs the seed.

Not applied here: grain swimming with the window reads as frosted
glass texture and the change is purely cosmetic.

### 5. Border raster — no decor bug reproduced; two config-level notes

- **Thin/thick sides at fractional scale: not a raster bug.**
  `build_border_pixels` (`decor.rs:427`) centre-samples one SDF —
  left/right/top/bottom profiles are bit-identical (new test
  `border_ring_is_symmetric_and_gradient_monotonic`). The texture
  is built at logical resolution and stretched by the draw site
  (`border_element`, `scene.rs:1455-1476`), so at fractional
  output scales the 1px logical ring lands on varying physical
  phases — Hyprland avoids this by stroking in the shader at
  physical resolution. A decor-side supersample would need the
  output scale in `border_for` (signature is fixed) and a
  draw-site src-rect change in scene; sketched here, not done.
- **Gradient corner seams: none.** `border_sample` (`decor.rs:398`)
  evaluates one linear field over the whole ring; corners are
  continuous by construction (test asserts monotonicity along the
  top edge and no step at the arc).
- **`maximized.border_radius` is dead config.** `Maximized` has
  both `border_radius` (`settings.rs:235`, clamped at
  `settings.rs:978`) and `radius` (`settings.rs:260`); only
  `radius` is ever read (`decor.rs:174-175`, `effective_light` at
  `decor.rs:285`). Wiring `border_radius` into
  `effective.radius` alone would desync border corners from the
  content clip (which uses `effective_light`'s radius), so it
  needs a scene-side decision: either drop the field or give
  `Effective` a separate border radius and use it in both
  `border_for` and the clip. While there: the maximized border
  override block (`decor.rs:177-188`) gates
  `border_include_titlebar` behind `maximized.border_enabled`,
  so `Maximized.border_include_titlebar = true` (the default) is
  inert until the whole maximized-border override is enabled.
  With `radius_enabled` on, maximized radius 0 + attached titlebar
  still rounds the border's top corners by `titlebar.radius`
  (`decor.rs:792-798`) — consistent with scene `outer_radii` and
  the bar texture, not a mismatch.
- **Bonus divergence found and fixed:** `effective_light` let a
  style layer's `game_mode = Some(false)` clear the runtime game
  toggle, while `effective` ORs the toggle over the merged style
  (`decor.rs:247` was `client.game_mode || resolved...`). Clip
  radius and border/shadow stripping could disagree for the same
  window. Fixed via `resolve_game_mode` (`decor.rs:271`), used by
  `effective_light` (`decor.rs:295`); test
  `game_mode_runtime_toggle_or_s_stays_on`.

### 6. Shadow blur radius vs rect expansion — NOT reproduced; odd-size truncation FIXED

Expansion is safe by construction: copland's
`ShadowMask::rounded_rect` pads each side by
`blur_support(sigma) + 2 + offset` (`crates/copland/src/mask.rs:270-276`;
support is `3 * box_radius`, `style.rs:189-209`), and decor builds
at half res with `sigma/2` — support stays ≥ kernel reach
(ceilings favour the half-res side). New test
`shadow_expansion_covers_blur_support_at_half_res` asserts zero
alpha on every canvas edge at the exact half-res parameters decor
uses, including odd sizes.

The adjacent bug that did reproduce: half-res canvas dims used
truncating division (`sil.size.w / scale`, was `decor.rs:634-635`),
so odd silhouette sizes made the blurred rect 1 logical px short
on the right/bottom only. Fixed with ceil division
(`shadow_canvas_dims`, `decor.rs:698`, used at `decor.rs:801`;
test `shadow_canvas_dims_ceil_odd_sizes`).

## Vendored-renderer patches for the main agent

Only the optional screen-locked-grain patch in artifact 4. Nothing
else in the vendored renderer reproduces an artifact from this hunt:
seed is constant (`blur.rs:261`), intermediate passes are
grain-free (`native.rs:3295`), and `BlurOptions` is the only knob
(`render_helpers/blur.rs:4-14`).

## Scene.rs one-line sketches for the main agent

1. `scene.rs:584`: suppression condition →
   `shadow_enabled && settings.titlebar.attached`.
2. `scene.rs:253-259` fingerprint + `ShadowSig` (`scene.rs:159`):
   add `titlebar.bottom_radius` and per-client margins.
3. `scene.rs:2769`: derive `main_dest` from per-corner-rounded
   visible rect (`phys_rect` of the visible logical rect), not
   `patch_dest.loc + round(margin * scale)`.
4. `scene.rs:2813`: compute `band_h` from the clamped outer rect
   intersection, not unclamped `outer_phys`.
5. `scene.rs:2619-2635`: delete the dead inset `rect` block.
6. Optional, artifact 2: shrink the shadow *silhouette* to the
   visible footprint in decor (mask rect = bbox of bar ∪ visible
   content) if the margins double-darkening trade-off is unwanted;
   decor would need the visible rect passed in or computed as now.

## Hyprland comparison (reference)

- Blur: Hyprland blurs the whole framebuffer once per damage region
  (`blurMainFramebuffer`, `OpenGL.cpp:1247`) with `patternBox` from
  the window box + render modification (`OpenGL.cpp:1233`), then
  samples it screen-space (`resolveBlurUV`, `OpenGL.cpp:1258`) —
  no per-window capture, no two-piece seam, grain screen-locked.
  Kit's per-window sequential capture is the documented invariant
  (band-unified capture erases same-band surfaces), hence the
  two-piece draw; artifacts there are the rounding/clamp items in 3.
- Shadow: Hyprland has no default window shadow; Kit's is native,
  so the silhouette-follows-window-box rule (incl. attached
  titlebar) is Kit's own — now implemented via the footprint union
  in artifact 1/2.
- Border: Hyprland strokes vector borders in-shader at physical
  resolution; Kit rasterizes logical-res textures (artifact 5).

## Changes made (decor.rs only)

- `resolve_game_mode` + `effective_light` game-mode fix (`decor.rs:271,295`).
- `ShadowHole`/`shadow_hole_rects`/`shadow_hole_keep` footprint hole
  relative to the silhouette (`decor.rs:567-660`), built in
  `shadow_for` (`decor.rs:840`); margins/bottom-radius folded into
  shadow cache keys.
- `visible_margins`/`visible_content_rect` helpers (`decor.rs:665,681`).
- `shadow_canvas_dims` ceil division (`decor.rs:698`).
- Tests: game-mode resolver, hole footprint/frame, half-scale holes,
  canvas dims, half-res expansion edges, border symmetry + gradient
  continuity (`decor.rs` tests module).
