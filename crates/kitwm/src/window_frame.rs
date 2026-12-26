//! Per-window draw plan: the single source of truth for one window's
//! frame geometry at present time.
//!
//! `scene.rs` historically recomputed the same window box in several
//! places (`draw_windows`, `draw_windows_local_blur`,
//! `draw_content_element`): the goal frame, the animated visual rect,
//! the committed buffer geometry, the client-margin clip rect, the
//! stretch-vs-crop transform pair, the titlebar-junction radii and the
//! alpha clamp. This module folds that scattered math into one pure
//! function, [`plan_window_frame`], following the invariants in
//! `AGENTS.md` and Hyprland's reference behaviour:
//!
//! - Render order per window stays shadow -> backdrop blur -> client
//!   surface -> border/titlebar; the plan only supplies the rects.
//! - Content is sampled at natural texel alignment via the shader clip
//!   rect ([`WindowFramePlan::clip_rect`], fed to `TextureClip` in
//!   `scene.rs`); the source rect is never fractionally cropped.
//! - Pre-commit resize: the stale buffer is stretched (squished) onto
//!   the current visible rect so exactly one coherent image covers the
//!   window. Committed natural-size buffer: drawn at natural size
//!   anchored at the current visible top-left and cropped by the clip;
//!   the exposed edge is left for the live backdrop blur patch.
//! - Hyprland squish reference:
//!   `references/hyprland/src/render/pass/SurfacePassElement.cpp`
//!   (`getTexBox`: interactive resize keeps the natural surface size,
//!   otherwise a small/stale surface is scaled onto the reported box;
//!   oversized boxes are clamped to the window box).
//! - Pop-in anchors on the OUTER box centre (Hyprland `applyPopin` in
//!   `WindowAnimationController.cpp`; [`crate::anim_tree::popin_rect`]).
//! - Moving windows use the supplied current rect directly; the goal
//!   is never re-derived over it.
//!
//! All sizes are clamped to at least 1px and alpha to `0..=1` at plan
//! level, so overshooting eased curves cannot produce invalid draws.
//! Radii are kept in logical units (the convention
//! `draw_content_element` already expects: it multiplies by scale);
//! [`WindowFramePlan::content_radii_physical`] gives clip-space values.
//! Radii order is `[top_left, top_right, bottom_right, bottom_left]`,
//! matching `coradii[0..2]` = top corners in `scene.rs`.
//!
//! Integration patches for `scene.rs` call sites are documented in
//! `docs/window-frame.md`.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Physical, Point, Rectangle, Size};

use crate::anim_tree::{AnimStyle, Vec2};

/// Logical rectangle (goal/current frames, `WindowFrame` space).
pub type LogicalRect = Rectangle<i32, Logical>;
/// Physical rectangle (draw/clip/capture space, after output scale).
pub type PhysicalRect = Rectangle<i32, Physical>;

/// Margin tuple in `(left, top, right, bottom)` order, matching the
/// `(i32, i32, i32, i32)` convention `scene.rs` already uses for
/// `visible_margins` and decoration offsets.
pub type Insets = (i32, i32, i32, i32);

/// A pop-in animation for the current rect, applied through
/// [`crate::anim_tree::popin_rect`] on the OUTER goal box when no
/// explicit current rect is supplied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopinSpec {
    /// Animation style carrying the popin fraction (`popin 85%`).
    pub style: AnimStyle,
    /// Eased progress (may overshoot past 1 on springy curves).
    pub eased: f32,
    /// Closing (goal -> end size) instead of opening (end -> goal).
    pub closing: bool,
}

/// How the committed buffer maps onto the current visible rect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentMode {
    /// Buffer drawn at natural texel size, anchored at the current
    /// visible top-left; the clip rect crops it and the exposed edge
    /// shows the live backdrop blur (interactive resize crop).
    NaturalCrop,
    /// Buffer stretched onto the current visible rect (squish):
    /// pre-commit resize where the buffer still has the previous size,
    /// or an animated visual (pop-in / maximize) scaling the window.
    /// Draw rect and clip rect coincide.
    Stretch,
}

/// Inputs for [`plan_window_frame`]. Mirrors what `scene.rs` has at its
/// draw sites: the goal frame (`view::WindowFrame`), the animated
/// current/visual rect, the committed buffer geometry, client and
/// outer margins, scale, radii, eased alpha and the mode flags.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameInput {
    /// Goal outer rect (titlebar + content union), logical.
    pub goal_outer: LogicalRect,
    /// Goal content rect (client surface incl. its margins), logical.
    pub goal_content: LogicalRect,
    /// Animated current outer rect, logical. Used directly when set
    /// (moving windows); derived from `current_content` when unset.
    pub current_outer: Option<LogicalRect>,
    /// Animated current content rect, logical. Used directly when set.
    pub current_content: Option<LogicalRect>,
    /// Pop-in descriptor, used only to fill in missing current rects.
    pub popin: Option<PopinSpec>,
    /// Committed surface geometry size, physical pixels
    /// (`window.geometry()` size converted by scale, as `buffer_geo`
    /// in `scene.rs`). This is the *visible* surface size, i.e. the
    /// content size minus `content_insets`, plus any settled geometry
    /// bias (see [`buffer_matches_target`]).
    pub buffer_size: Size<i32, Physical>,
    /// Client margins `(left, top, right, bottom)`, logical pixels:
    /// transparent margin around the visible surface inside the
    /// content rect (`visible_margins` in `scene.rs`).
    pub content_insets: Insets,
    /// Extra extent `(left, top, right, bottom)`, logical pixels,
    /// around the outer rect used for the backdrop capture / shadow
    /// rect. Zero reproduces today's `outer_phys` capture exactly.
    pub outer_margins: Insets,
    /// Output scale factor.
    pub scale: f64,
    /// Base outer corner radii `[TL, TR, BR, BL]`, logical units
    /// (the effective window radius before titlebar junction rules).
    pub outer_radii: [f32; 4],
    /// Titlebar top corner radius, logical units. Applied to the
    /// outer top corners while a titlebar is present.
    pub titlebar_radius: f32,
    /// Titlebar bottom (junction) radius, logical units. Applied to
    /// the content top corners while an attached titlebar is present.
    pub titlebar_bottom_radius: f32,
    /// Eased alpha multiplier (already curve-evaluated; clamped here).
    pub alpha: f32,
    /// Pre-commit stretch is allowed: the buffer is not yet at goal
    /// size and may be squished onto the goal/current rect.
    pub stretch_allowed: bool,
    /// Interactive-resize crop mode: buffer committed at natural size,
    /// drawn unscaled and cropped by the clip rect.
    pub natural_visual: bool,
    /// A titlebar is drawn for this window.
    pub titlebar_present: bool,
    /// The titlebar is attached (touches the content).
    pub titlebar_attached: bool,
    /// Which edge carries the titlebar (`Top` or `Bottom`).
    pub titlebar_position: glint::titlebar::TitlebarPosition,
    /// A border decoration is drawn.
    pub border_present: bool,
    /// Whether the border wraps the titlebar (outer box) or only the
    /// content box.
    pub border_includes_titlebar: bool,
    /// A shadow decoration is drawn.
    pub shadow_present: bool,
}

impl Default for FrameInput {
    fn default() -> Self {
        Self {
            goal_outer: Rectangle::from_size((1, 1).into()),
            goal_content: Rectangle::from_size((1, 1).into()),
            current_outer: None,
            current_content: None,
            popin: None,
            buffer_size: Size::from((1, 1)),
            content_insets: (0, 0, 0, 0),
            outer_margins: (0, 0, 0, 0),
            scale: 1.0,
            outer_radii: [0.0; 4],
            titlebar_radius: 0.0,
            titlebar_bottom_radius: 0.0,
            alpha: 1.0,
            stretch_allowed: false,
            natural_visual: false,
            titlebar_present: false,
            titlebar_attached: false,
            titlebar_position: glint::titlebar::TitlebarPosition::Top,
            border_present: false,
            border_includes_titlebar: false,
            shadow_present: false,
        }
    }
}

/// One window's complete draw plan for a present. See the module docs
/// for the geometry rules. Rects are physical unless named
/// `*_logical`; radii are logical unless named `*_physical`.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowFramePlan {
    /// Stretch-vs-crop decision for the content draw.
    pub mode: ContentMode,
    /// Sanitised output scale actually used for physical rects.
    pub scale: f64,
    /// Alpha clamped to `0..=1` (overshoot curves included).
    pub alpha: f32,
    /// Goal outer rect actually used, logical.
    pub goal_outer_logical: LogicalRect,
    /// Goal content rect actually used, logical.
    pub goal_content_logical: LogicalRect,
    /// Animated current outer rect used for this frame, logical.
    pub current_outer_logical: LogicalRect,
    /// Animated current content rect used for this frame, logical.
    pub current_content_logical: LogicalRect,
    /// Goal outer rect, physical.
    pub goal_outer_rect: PhysicalRect,
    /// Goal content rect (margin-inclusive), physical.
    pub goal_content_rect: PhysicalRect,
    /// Current outer rect, physical (titlebar + content, no pad).
    pub outer_rect: PhysicalRect,
    /// Current content rect (margin-inclusive), physical.
    pub content_rect: PhysicalRect,
    /// Destination rect of the visible content surface, physical.
    /// Stretch mode: the current visible rect (covers the goal).
    /// NaturalCrop: natural buffer size anchored at the current
    /// visible top-left.
    pub draw_content_rect: PhysicalRect,
    /// Shader clip rect (`TextureClip`), physical: the current
    /// visible rect (content inset by client margins). Content is
    /// sampled at natural texel alignment and cropped by this rect;
    /// never fractional-crop the source rect instead.
    pub clip_rect: PhysicalRect,
    /// Content->current remap for `draw_content_element` /
    /// `draw_element_scaled`, as `(source, destination)` physical
    /// rects. `None` is the identity draw. This is the pair
    /// `scene.rs` builds today at its transform call sites.
    pub content_transform: Option<(PhysicalRect, PhysicalRect)>,
    /// Per-axis ratio used to scale client margins into the clip
    /// rect: current/goal content ratio in Stretch mode, `(1, 1)`
    /// in NaturalCrop (margins stay at natural scale).
    pub clip_margin_ratio: (f64, f64),
    /// Content corner radii in clip space, logical units
    /// `[TL, TR, BR, BL]`. Top corners are the titlebar junction
    /// radius while an attached titlebar is present.
    pub content_radii: [f32; 4],
    /// Outer corner radii, logical units `[TL, TR, BR, BL]`. Top
    /// corners are the titlebar radius while a titlebar is present.
    pub outer_radii: [f32; 4],
    /// Full outer rect including `outer_margins`, physical: the
    /// backdrop-blur capture rect (caller clamps it to the target,
    /// as `draw_windows_local_blur` does today).
    pub backdrop_capture_rect: PhysicalRect,
    /// Window silhouette rect, physical: the current outer rect.
    pub silhouette_rect: PhysicalRect,
    /// Shadow destination rect, physical: the silhouette expanded by
    /// `outer_margins`. `None` when no shadow is present.
    pub shadow_rect: Option<PhysicalRect>,
    /// Border destination rect, physical: the outer rect when the
    /// border includes the titlebar, else the content rect.
    /// `None` when no border is present.
    pub border_rect: Option<PhysicalRect>,
}

#[allow(dead_code)] // Helpers are retained for the planned shared draw path.
impl WindowFramePlan {
    /// Whether the content draws stretched (squished) onto the clip.
    #[must_use]
    pub const fn is_stretch(&self) -> bool {
        matches!(self.mode, ContentMode::Stretch)
    }

    /// Whether the content draws at natural size, cropped by the clip.
    #[must_use]
    pub const fn is_natural(&self) -> bool {
        matches!(self.mode, ContentMode::NaturalCrop)
    }

    /// Content radii scaled into physical clip space.
    #[must_use]
    pub fn content_radii_physical(&self) -> [f32; 4] {
        self.content_radii.map(|r| r * self.scale as f32)
    }

    /// Outer radii scaled into physical clip space.
    #[must_use]
    pub fn outer_radii_physical(&self) -> [f32; 4] {
        self.outer_radii.map(|r| r * self.scale as f32)
    }
}

/// Sanitises a scale factor: non-finite or non-positive becomes 1.0.
#[must_use]
pub fn sanitize_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Physical-pixel oversize treated as a settled geometry bias rather than
/// resize lag: one logical pixel (Chromium reports xdg window geometry one
/// logical pixel larger per axis than the configured content), rounded up
/// for fractional output scales.
#[must_use]
pub(crate) fn settled_oversize_tolerance(scale: f64) -> i32 {
    (sanitize_scale(scale).ceil() as i32).max(1)
}

/// Whether the committed buffer matches the target visible size, allowing
/// only the small settled oversize caused by client geometry bias.
///
/// Such a buffer must be drawn 1:1 anchored at the visible top-left and
/// clipped, never resampled: a one-pixel downsample subtly blurs text, and
/// toggling that transform made Chromium text look clearer yet shift by a
/// fraction of a pixel whenever another window resized.
#[must_use]
pub(crate) fn buffer_matches_target(
    buffer: Size<i32, Physical>,
    target: Size<i32, Physical>,
    scale: f64,
) -> bool {
    if buffer == target {
        return true;
    }
    if target.w <= 0 || target.h <= 0 || buffer.w <= 0 || buffer.h <= 0 {
        return false;
    }
    let tolerance = settled_oversize_tolerance(scale);
    buffer.w >= target.w
        && buffer.h >= target.h
        && buffer.w - target.w <= tolerance
        && buffer.h - target.h <= tolerance
}

/// Maps an output-logical pointer position into the committed surface's
/// coordinate space when a smaller, origin-anchored buffer is stretched
/// onto the frame content rect. Mirrors `scene.rs`'s
/// `lagging_content_transform`; `None` means the renderer draws 1:1
/// (matched/oversized settled buffer, legacy offset geometry, or an
/// interactive resize crop), so the existing mapping stays.
#[must_use]
pub fn stretched_pointer_position(
    content: LogicalRect,
    geometry: LogicalRect,
    resizing: bool,
    scale: f64,
    pointer: Point<f64, Logical>,
) -> Option<Point<f64, Logical>> {
    if resizing
        || content.size.w <= 0
        || content.size.h <= 0
        || geometry.size.w <= 0
        || geometry.size.h <= 0
        || geometry.loc.x != 0
        || geometry.loc.y != 0
    {
        return None;
    }
    let content_phys = phys_rect(content, scale);
    let a: Point<i32, Physical> = geometry.loc.to_physical_precise_round(scale);
    let b: Point<i32, Physical> = (geometry.loc + geometry.size).to_physical_precise_round(scale);
    let buffer_geo = Size::from(((b.x - a.x).max(1), (b.y - a.y).max(1)));
    if buffer_matches_target(buffer_geo, content_phys.size, scale) {
        return None;
    }
    let rx = f64::from(geometry.size.w) / f64::from(content.size.w);
    let ry = f64::from(geometry.size.h) / f64::from(content.size.h);
    Some(Point::from((
        (pointer.x - f64::from(content.loc.x)) * rx,
        (pointer.y - f64::from(content.loc.y)) * ry,
    )))
}

/// Clamps an eased alpha into `0..=1`. NaN becomes 0; infinities clamp
/// to the nearer bound. Overshooting curves (progress 1.12) therefore
/// never produce alpha above 1 at draw time.
#[must_use]
pub fn clamp_alpha(alpha: f32) -> f32 {
    if alpha.is_nan() {
        0.0
    } else {
        alpha.clamp(0.0, 1.0)
    }
}

fn sanitize_radius(radius: f32) -> f32 {
    if radius.is_finite() {
        radius.max(0.0)
    } else {
        0.0
    }
}

fn sanitize_logical(rect: LogicalRect) -> LogicalRect {
    Rectangle::new(rect.loc, (rect.size.w.max(1), rect.size.h.max(1)).into())
}

/// Converts a logical rect to physical pixels exactly like
/// `scene.rs::phys_rect`: both corners round-trip through
/// `to_physical_precise_round`, size clamped to at least 1px.
#[must_use]
pub fn phys_rect(rect: LogicalRect, scale: f64) -> PhysicalRect {
    let scale = sanitize_scale(scale);
    let rect = sanitize_logical(rect);
    let loc: Point<i32, Physical> = rect.loc.to_physical_precise_round(scale);
    let end_src = Point::<i32, Logical>::from((
        rect.loc.x.saturating_add(rect.size.w),
        rect.loc.y.saturating_add(rect.size.h),
    ));
    let end: Point<i32, Physical> = end_src.to_physical_precise_round(scale);
    Rectangle::new(loc, ((end.x - loc.x).max(1), (end.y - loc.y).max(1)).into())
}

/// Maps a logical rect from `from` space into `to` space proportionally
/// per axis (the `transform_rect` math in `scene.rs`). Degenerate
/// source/target sizes return the rect unchanged.
#[must_use]
pub fn transform_rect_logical(
    rect: LogicalRect,
    from: LogicalRect,
    to: LogicalRect,
) -> LogicalRect {
    if from.size.w <= 0 || from.size.h <= 0 || to.size.w <= 0 || to.size.h <= 0 {
        return rect;
    }
    let rx = f64::from(to.size.w) / f64::from(from.size.w);
    let ry = f64::from(to.size.h) / f64::from(from.size.h);
    Rectangle::new(
        (
            to.loc.x + ((rect.loc.x - from.loc.x) as f64 * rx).round() as i32,
            to.loc.y + ((rect.loc.y - from.loc.y) as f64 * ry).round() as i32,
        )
            .into(),
        (
            ((rect.size.w as f64 * rx).round() as i32).max(1),
            ((rect.size.h as f64 * ry).round() as i32).max(1),
        )
            .into(),
    )
}

/// Shrinks the content rect toward the OUTER rect centre (the
/// `scaled_center_outer` math `scene.rs` uses for open-zoom visuals).
/// The outer centre is preserved, so the scaled content stays centred
/// on the full window box including the titlebar.
#[must_use]
#[allow(dead_code)] // Used by the deferred outer-frame resize transition path.
pub fn scaled_center_outer(content: LogicalRect, outer: LogicalRect, factor: f64) -> LogicalRect {
    let content = sanitize_logical(content);
    let outer = sanitize_logical(outer);
    if !factor.is_finite() || factor >= 0.999 {
        return content;
    }
    let w = ((f64::from(content.size.w) * factor).round() as i32).max(1);
    let h = ((f64::from(content.size.h) * factor).round() as i32).max(1);
    let ox = (f64::from(outer.loc.x) + f64::from(outer.size.w) * (1.0 - factor) / 2.0)
        .round() as i32;
    let oy = (f64::from(outer.loc.y) + f64::from(outer.size.h) * (1.0 - factor) / 2.0)
        .round() as i32;
    let dx = (f64::from(content.loc.x - outer.loc.x) * factor).round() as i32;
    let dy = (f64::from(content.loc.y - outer.loc.y) * factor).round() as i32;
    Rectangle::new((ox + dx, oy + dy).into(), (w, h).into())
}

/// Pop-in current rects `(outer, content)` at eased progress, reusing
/// [`crate::anim_tree::popin_rect`] on the OUTER goal box: the end
/// size is the goal size scaled by the popin fraction, clamped
/// between 5px and the goal size, centred on the goal. Opening
/// travels end -> goal, closing goal -> end. The content rect is
/// remapped proportionally so bar/content proportions are preserved.
#[must_use]
pub fn popin_current_rects(
    goal_outer: LogicalRect,
    goal_content: LogicalRect,
    style: &AnimStyle,
    eased: f32,
    closing: bool,
) -> (LogicalRect, LogicalRect) {
    let goal_outer = sanitize_logical(goal_outer);
    let goal_content = sanitize_logical(goal_content);
    let (pos, size) = crate::anim_tree::popin_rect(
        Vec2::new(goal_outer.loc.x as f32, goal_outer.loc.y as f32),
        Vec2::new(goal_outer.size.w as f32, goal_outer.size.h as f32),
        style,
        eased,
        closing,
    );
    let outer = Rectangle::new(
        (pos.x.round() as i32, pos.y.round() as i32).into(),
        (
            (size.x.round() as i32).max(1),
            (size.y.round() as i32).max(1),
        )
            .into(),
    );
    let content = transform_rect_logical(goal_content, goal_outer, outer);
    (outer, content)
}

/// Insets a physical rect by non-negative margins, clamped so the
/// result always lies inside the rect with size at least 1px.
fn inset_physical(rect: PhysicalRect, insets: Insets) -> PhysicalRect {
    let w = rect.size.w.max(1);
    let h = rect.size.h.max(1);
    let left = insets.0.clamp(0, w - 1);
    let top = insets.1.clamp(0, h - 1);
    let right = insets.2.clamp(0, w - 1 - left);
    let bottom = insets.3.clamp(0, h - 1 - top);
    Rectangle::new(
        (
            rect.loc.x.saturating_add(left),
            rect.loc.y.saturating_add(top),
        )
            .into(),
        ((w - left - right).max(1), (h - top - bottom).max(1)).into(),
    )
}

/// Expands a physical rect by margins (negative margins shrink).
fn expand_physical(rect: PhysicalRect, margins: Insets) -> PhysicalRect {
    Rectangle::new(
        (
            rect.loc.x.saturating_sub(margins.0),
            rect.loc.y.saturating_sub(margins.1),
        )
            .into(),
        (
            (rect
                .size
                .w
                .saturating_add(margins.0)
                .saturating_add(margins.2))
            .max(1),
            (rect
                .size
                .h
                .saturating_add(margins.1)
                .saturating_add(margins.3))
            .max(1),
        )
            .into(),
    )
}

fn margin_physical(value: i32, scale: f64, ratio: f64) -> i32 {
    let ratio = if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        1.0
    };
    (f64::from(value.max(0)) * scale * ratio).round() as i32
}

/// Computes the per-window draw plan. Pure: same input, same plan, no
/// renderer or state access. See the module docs for the rules.
#[must_use]
pub fn plan_window_frame(input: &FrameInput) -> WindowFramePlan {
    let scale = sanitize_scale(input.scale);
    let goal_outer = sanitize_logical(input.goal_outer);
    let goal_content = sanitize_logical(input.goal_content);

    // Current rects: explicit animated rects win (moving windows use
    // them directly). A popin descriptor only fills in what is missing.
    // A lone current rect derives its counterpart by proportional remap
    // between the goal outer and content boxes (scene.rs does the same
    // when it transforms the outer rect for a visual content rect).
    let (mut current_outer, mut current_content) = (input.current_outer, input.current_content);
    if current_outer.is_none() && current_content.is_none() {
        if let Some(popin) = input.popin {
            let (outer, content) = popin_current_rects(
                goal_outer,
                goal_content,
                &popin.style,
                popin.eased,
                popin.closing,
            );
            current_outer = Some(outer);
            current_content = Some(content);
        }
    }
    if current_outer.is_some() && current_content.is_none() {
        let outer = sanitize_logical(current_outer.unwrap());
        current_content = Some(transform_rect_logical(goal_content, goal_outer, outer));
    }
    if current_content.is_some() && current_outer.is_none() {
        let content = sanitize_logical(current_content.unwrap());
        current_outer = Some(transform_rect_logical(goal_outer, goal_content, content));
    }
    let current_outer = sanitize_logical(current_outer.unwrap_or(goal_outer));
    let current_content = sanitize_logical(current_content.unwrap_or(goal_content));

    let goal_outer_rect = phys_rect(goal_outer, scale);
    let goal_content_rect = phys_rect(goal_content, scale);
    let outer_rect = phys_rect(current_outer, scale);
    let content_rect = phys_rect(current_content, scale);

    let buffer_size = Size::from((input.buffer_size.w.max(1), input.buffer_size.h.max(1)));

    // Visible (margin-free) goal size, physical. The committed buffer
    // geometry is this size once the client has caught up.
    let (ml, mt, mr, mb) = input.content_insets;
    let goal_visible_rect = inset_physical(
        goal_content_rect,
        (
            margin_physical(ml, scale, 1.0),
            margin_physical(mt, scale, 1.0),
            margin_physical(mr, scale, 1.0),
            margin_physical(mb, scale, 1.0),
        ),
    );
    let buffer_matches_goal = buffer_matches_target(buffer_size, goal_visible_rect.size, scale);
    let current_differs = content_rect != goal_content_rect;

    // Mode decision, in priority order:
    // 1. natural_visual: committed buffer, crop (interactive resize,
    //    natural maximize/move visuals).
    // 2. Buffer lagging the goal: stretch when allowed (squish onto
    //    the current visible rect); otherwise crop at natural size
    //    (edge-resize without a stretch permit). A buffer matching the
    //    goal within the settled geometry-bias tolerance counts as
    //    matching: crop 1:1 instead of resampling.
    // 3. Buffer at goal but the current rect animating away from it:
    //    stretch onto the current rect (pop-in / visual scaling).
    // 4. Settled: natural identity draw.
    let mode = if input.natural_visual {
        ContentMode::NaturalCrop
    } else if !buffer_matches_goal {
        if input.stretch_allowed {
            ContentMode::Stretch
        } else {
            ContentMode::NaturalCrop
        }
    } else if current_differs {
        ContentMode::Stretch
    } else {
        ContentMode::NaturalCrop
    };

    // Clip rect: current visible rect. Margins scale with the visual
    // in Stretch mode and stay natural in NaturalCrop (scene.rs).
    let clip_margin_ratio = if mode == ContentMode::NaturalCrop {
        (1.0, 1.0)
    } else {
        (
            f64::from(content_rect.size.w) / f64::from(goal_content_rect.size.w.max(1)),
            f64::from(content_rect.size.h) / f64::from(goal_content_rect.size.h.max(1)),
        )
    };
    let clip_rect = inset_physical(
        content_rect,
        (
            margin_physical(ml, scale, clip_margin_ratio.0),
            margin_physical(mt, scale, clip_margin_ratio.1),
            margin_physical(mr, scale, clip_margin_ratio.0),
            margin_physical(mb, scale, clip_margin_ratio.1),
        ),
    );

    let draw_content_rect = match mode {
        ContentMode::Stretch => clip_rect,
        ContentMode::NaturalCrop => Rectangle::new(clip_rect.loc, buffer_size),
    };

    // Transform pair for the existing draw helpers, replicating the
    // precedence scene.rs uses today: a differing current rect defines
    // the pair; otherwise a lagging buffer defines the stretch pair;
    // otherwise the identity draw needs no pair.
    let content_transform = if current_differs {
        Some((goal_content_rect, content_rect))
    } else if mode == ContentMode::Stretch && !buffer_matches_goal {
        Some((
            Rectangle::new(goal_content_rect.loc, buffer_size),
            goal_content_rect,
        ))
    } else {
        None
    };

    // Radii. Outer bar-edge corners take the titlebar radius while a bar is
    // present; content junction corners take the titlebar junction radius
    // only for an attached bar, else the base outer radius.
    let base_radii = input.outer_radii.map(sanitize_radius);
    let mut outer_radii = base_radii;
    if input.titlebar_present {
        let r = sanitize_radius(input.titlebar_radius);
        if input.titlebar_position.is_bottom() {
            outer_radii[2] = r;
            outer_radii[3] = r;
        } else {
            outer_radii[0] = r;
            outer_radii[1] = r;
        }
    }
    let mut content_radii = base_radii;
    if input.titlebar_present && input.titlebar_attached {
        let r = sanitize_radius(input.titlebar_bottom_radius);
        if input.titlebar_position.is_bottom() {
            content_radii[2] = r;
            content_radii[3] = r;
        } else {
            content_radii[0] = r;
            content_radii[1] = r;
        }
    }

    let outer_margins_physical: Insets = (
        (f64::from(input.outer_margins.0) * scale).round() as i32,
        (f64::from(input.outer_margins.1) * scale).round() as i32,
        (f64::from(input.outer_margins.2) * scale).round() as i32,
        (f64::from(input.outer_margins.3) * scale).round() as i32,
    );
    let backdrop_capture_rect = expand_physical(outer_rect, outer_margins_physical);

    WindowFramePlan {
        mode,
        scale,
        alpha: clamp_alpha(input.alpha),
        goal_outer_logical: goal_outer,
        goal_content_logical: goal_content,
        current_outer_logical: current_outer,
        current_content_logical: current_content,
        goal_outer_rect,
        goal_content_rect,
        outer_rect,
        content_rect,
        draw_content_rect,
        clip_rect,
        content_transform,
        clip_margin_ratio,
        content_radii,
        outer_radii,
        backdrop_capture_rect,
        silhouette_rect: outer_rect,
        shadow_rect: input.shadow_present.then_some(backdrop_capture_rect),
        border_rect: input.border_present.then(|| {
            if input.border_includes_titlebar && input.titlebar_present {
                outer_rect
            } else {
                content_rect
            }
        }),
    }
}

/// One sampled frame time, taken once per present.
///
/// Draw paths re-sample `Instant::now()` at many call sites today
/// (per-window element timers, backdrop stamps, render deadlines);
/// with slow frames those samples straddle the frame boundary and
/// disagree with each other. `FrameClock` samples once at present
/// start and every reader derives durations from that single sample:
///
/// ```ignore
/// let clock = FrameClock::sample();
/// let deadline = clock.deadline(Duration::from_millis(500));
/// let slow = clock.elapsed_since(started) > Duration::from_millis(50);
/// ```
///
/// Time is injectable via [`FrameClock::at`] for tests;
/// [`FrameClock::advance`] moves the sample forward monotonically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // Frame-scoped clock API retained for future shared draw paths.
pub struct FrameClock {
    now: Instant,
}

#[allow(dead_code)]
impl FrameClock {
    /// Samples the current time (once per present).
    #[must_use]
    pub fn sample() -> Self {
        Self {
            now: Instant::now(),
        }
    }

    /// Builds a clock from an injected instant (tests, frozen frames).
    #[must_use]
    pub const fn at(now: Instant) -> Self {
        Self { now }
    }

    /// The sampled instant.
    #[must_use]
    pub const fn instant(&self) -> Instant {
        self.now
    }

    /// Duration from `start` to the sampled instant. Saturates at zero
    /// when `start` is after the sample instead of panicking.
    #[must_use]
    pub fn elapsed_since(&self, start: Instant) -> Duration {
        self.now.saturating_duration_since(start)
    }

    /// Eased-animation progress fraction `0..=1` at the sampled
    /// instant; a zero duration is already complete.
    #[must_use]
    pub fn fraction(&self, start: Instant, duration: Duration) -> f32 {
        if duration.is_zero() {
            return 1.0;
        }
        let elapsed = self.elapsed_since(start).as_secs_f64();
        (elapsed / duration.as_secs_f64()).clamp(0.0, 1.0) as f32
    }

    /// Absolute deadline `budget` after the sampled instant, for
    /// render-acquisition loops that today sample their own start.
    #[must_use]
    pub fn deadline(&self, budget: Duration) -> Instant {
        self.now + budget
    }

    /// Moves the sample forward (monotonic; tests and catch-up ticks).
    pub fn advance(&mut self, by: Duration) {
        self.now += by;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> LogicalRect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn phys(x: i32, y: i32, w: i32, h: i32) -> PhysicalRect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// Settled 400x300 window at (10, 20), no bar, no margins, scale 1.
    fn base() -> FrameInput {
        FrameInput {
            goal_outer: rect(10, 20, 400, 300),
            goal_content: rect(10, 20, 400, 300),
            buffer_size: Size::from((400, 300)),
            outer_radii: [12.0; 4],
            ..FrameInput::default()
        }
    }

    #[test]
    fn identity_goal_current_buffer_clip_equals_draw() {
        let plan = plan_window_frame(&base());
        assert_eq!(plan.mode, ContentMode::NaturalCrop);
        assert_eq!(plan.outer_rect, phys(10, 20, 400, 300));
        assert_eq!(plan.draw_content_rect, phys(10, 20, 400, 300));
        assert_eq!(plan.clip_rect, plan.draw_content_rect);
        assert_eq!(plan.content_transform, None);
        assert_eq!(plan.content_radii, [12.0; 4]);
        assert_eq!(plan.outer_radii, [12.0; 4]);
        assert_eq!(plan.alpha, 1.0);
        assert_eq!(plan.backdrop_capture_rect, plan.outer_rect);
        assert_eq!(plan.silhouette_rect, plan.outer_rect);
        assert_eq!(plan.shadow_rect, None);
        assert_eq!(plan.border_rect, None);
    }

    #[test]
    fn stretch_buffer_smaller_covers_goal() {
        let mut input = base();
        input.buffer_size = Size::from((200, 150));
        input.stretch_allowed = true;
        let plan = plan_window_frame(&input);
        assert_eq!(plan.mode, ContentMode::Stretch);
        assert!(plan.is_stretch());
        assert_eq!(plan.draw_content_rect, phys(10, 20, 400, 300));
        assert_eq!(plan.clip_rect, plan.draw_content_rect);
        assert_eq!(
            plan.content_transform,
            Some((phys(10, 20, 200, 150), phys(10, 20, 400, 300)))
        );
    }

    #[test]
    fn crop_buffer_at_goal_current_smaller_keeps_natural_size() {
        let mut input = base();
        input.current_content = Some(rect(60, 50, 200, 150));
        input.current_outer = Some(rect(60, 50, 200, 150));
        input.natural_visual = true;
        let plan = plan_window_frame(&input);
        assert_eq!(plan.mode, ContentMode::NaturalCrop);
        assert!(plan.is_natural());
        // Natural size kept, anchored at the current top-left.
        assert_eq!(plan.draw_content_rect, phys(60, 50, 400, 300));
        // Clip crops to the current rect; radii unchanged in clip space.
        assert_eq!(plan.clip_rect, phys(60, 50, 200, 150));
        assert_eq!(plan.content_radii, [12.0; 4]);
        assert_eq!(plan.content_radii_physical(), [12.0; 4]);
        assert_eq!(
            plan.content_transform,
            Some((phys(10, 20, 400, 300), phys(60, 50, 200, 150)))
        );
    }

    #[test]
    fn crop_without_stretch_permit_when_buffer_lags() {
        // Edge-resize shape: buffer behind the goal, no stretch permit
        // -> natural draw cropped by the goal clip.
        let mut input = base();
        input.buffer_size = Size::from((200, 150));
        let plan = plan_window_frame(&input);
        assert_eq!(plan.mode, ContentMode::NaturalCrop);
        assert_eq!(plan.draw_content_rect, phys(10, 20, 200, 150));
        assert_eq!(plan.clip_rect, phys(10, 20, 400, 300));
        assert_eq!(plan.content_transform, None);
    }

    #[test]
    fn settled_oversize_bias_crops_instead_of_stretching() {
        // Chromium commit: configured content 1546x699, reported/committed
        // buffer geometry 1547x700. This is settled, not resize lag.
        let mut input = base();
        input.goal_outer = rect(164, 198, 1546, 699);
        input.goal_content = input.goal_outer;
        input.buffer_size = Size::from((1547, 700));
        input.stretch_allowed = true;
        let plan = plan_window_frame(&input);
        assert_eq!(plan.mode, ContentMode::NaturalCrop);
        assert_eq!(plan.content_transform, None);
        // Natural size anchored at the visible top-left, clipped by the
        // frame content rect: no 1px resample, no fractional shift.
        assert_eq!(plan.draw_content_rect, phys(164, 198, 1547, 700));
        assert_eq!(plan.clip_rect, phys(164, 198, 1546, 699));

        // Still stretching a real resize lag to cover the goal.
        input.buffer_size = Size::from((1500, 680));
        let plan = plan_window_frame(&input);
        assert_eq!(plan.mode, ContentMode::Stretch);
        assert_eq!(
            plan.content_transform,
            Some((phys(164, 198, 1500, 680), phys(164, 198, 1546, 699)))
        );

        // A larger oversize is not a settled bias and still stretches.
        input.buffer_size = Size::from((1548, 700));
        assert_eq!(plan_window_frame(&input).mode, ContentMode::Stretch);

        // Fractional scale: one logical pixel rounds up to ceil(scale)
        // physical pixels, and the settled plan stays a natural crop.
        let mut scaled = base();
        scaled.goal_outer = rect(10, 20, 100, 100);
        scaled.goal_content = scaled.goal_outer;
        scaled.buffer_size = Size::from((152, 151));
        scaled.scale = 1.5;
        scaled.stretch_allowed = true;
        let plan = plan_window_frame(&scaled);
        assert_eq!(plan.mode, ContentMode::NaturalCrop);
        assert_eq!(plan.content_transform, None);
        assert_eq!(plan.draw_content_rect, phys(15, 30, 152, 151));
        assert_eq!(plan.clip_rect, phys(15, 30, 150, 150));
    }

    #[test]
    fn buffer_matches_target_tolerates_only_settled_oversize() {
        let target = Size::from((1546, 699));
        assert!(buffer_matches_target(Size::from((1546, 699)), target, 1.0));
        assert!(buffer_matches_target(Size::from((1547, 700)), target, 1.0));
        assert!(buffer_matches_target(Size::from((1547, 699)), target, 1.0));
        assert!(!buffer_matches_target(Size::from((1548, 700)), target, 1.0));
        assert!(!buffer_matches_target(Size::from((1545, 699)), target, 1.0));
        assert!(!buffer_matches_target(Size::from((1546, 698)), target, 1.0));
        assert!(buffer_matches_target(Size::from((1546, 699)), target, 0.0));
        assert!(buffer_matches_target(Size::from((152, 151)), Size::from((150, 150)), 1.5));
        assert!(!buffer_matches_target(Size::from((153, 150)), Size::from((150, 150)), 1.5));
    }

    #[test]
    fn stretched_pointer_maps_frame_content_to_buffer_space() {
        let content = rect(480, 116, 320, 568);
        let geometry = rect(0, 0, 265, 471);
        let topleft = stretched_pointer_position(
            content,
            geometry,
            false,
            1.0,
            Point::from((480.0, 116.0)),
        );
        assert_eq!(topleft, Some(Point::from((0.0, 0.0))));
        let center = stretched_pointer_position(
            content,
            geometry,
            false,
            1.0,
            Point::from((640.0, 400.0)),
        );
        let center = center.unwrap();
        assert!((center.x - 132.5).abs() < 1e-6);
        assert!((center.y - 235.5).abs() < 1e-6);
        // Settled 1px Chromium bias keeps the natural 1:1 mapping.
        let biased = rect(0, 0, 321, 569);
        assert_eq!(
            stretched_pointer_position(content, biased, false, 1.0, Point::from((640.0, 400.0))),
            None
        );
        // Interactive resize crop and legacy offset geometry are unchanged.
        assert_eq!(
            stretched_pointer_position(content, geometry, true, 1.0, Point::from((640.0, 400.0))),
            None
        );
        let offset = rect(16, 10, 100, 80);
        assert_eq!(
            stretched_pointer_position(content, offset, false, 1.0, Point::from((640.0, 400.0))),
            None
        );
    }

    #[test]
    fn moving_current_rect_used_directly() {
        let mut input = base();
        input.current_content = Some(rect(300, 200, 250, 180));
        input.current_outer = Some(rect(300, 200, 250, 180));
        input.natural_visual = true;
        let plan = plan_window_frame(&input);
        assert_eq!(plan.current_content_logical, rect(300, 200, 250, 180));
        assert_eq!(plan.current_outer_logical, rect(300, 200, 250, 180));
        assert_eq!(plan.clip_rect, phys(300, 200, 250, 180));
        assert_eq!(plan.draw_content_rect, phys(300, 200, 400, 300));
    }

    #[test]
    fn popin_helper_centres_on_outer_and_clamps_to_5px() {
        let goal_outer = rect(0, 0, 400, 300);
        let goal_content = rect(0, 40, 400, 260);
        let style = AnimStyle::parse("popin 50%");
        let (outer, content) = popin_current_rects(goal_outer, goal_content, &style, 0.0, false);
        assert_eq!(outer, rect(100, 75, 200, 150));
        assert_eq!(content, rect(100, 95, 200, 130));
        // Doubled-centre equality: (2*loc + size) matches the goal centre.
        assert_eq!(
            2 * outer.loc.x + outer.size.w,
            2 * goal_outer.loc.x + goal_outer.size.w
        );
        assert_eq!(
            2 * outer.loc.y + outer.size.h,
            2 * goal_outer.loc.y + goal_outer.size.h
        );

        // Bare `popin` is 0%: end size clamps to the 5px minimum.
        let bare = AnimStyle::parse("popin");
        let (tiny, _) = popin_current_rects(goal_outer, goal_content, &bare, 0.0, false);
        assert_eq!(tiny.size, Size::from((5, 5)));
        // Centre within rounding of the goal centre.
        assert!((2 * tiny.loc.x + tiny.size.w - 400).abs() <= 1);
        assert!((2 * tiny.loc.y + tiny.size.h - 300).abs() <= 1);
    }

    #[test]
    fn popin_plan_input_scales_around_outer_centre() {
        let style = AnimStyle::parse("popin 50%");
        let mut input = base();
        input.goal_outer = rect(0, 0, 400, 300);
        input.goal_content = rect(0, 0, 400, 300);
        input.buffer_size = Size::from((400, 300));
        input.popin = Some(PopinSpec {
            style,
            eased: 0.0,
            closing: false,
        });
        let plan = plan_window_frame(&input);
        assert_eq!(plan.current_outer_logical, rect(100, 75, 200, 150));
        assert_eq!(plan.mode, ContentMode::Stretch);
        assert_eq!(plan.draw_content_rect, phys(100, 75, 200, 150));
        assert_eq!(plan.clip_rect, plan.draw_content_rect);
    }

    #[test]
    fn scaled_center_outer_preserves_outer_centre() {
        let content = rect(10, 50, 400, 260);
        let outer = rect(10, 10, 400, 300);
        let scaled = scaled_center_outer(content, outer, 0.5);
        // The whole outer box scales around its centre; the content
        // keeps its offset inside it, so the settled frame is exactly
        // the goal (no bar-height hop at the end of the animation).
        assert_eq!(scaled, rect(110, 105, 200, 130));
        let scaled_outer = rect(110, 85, 200, 150);
        assert_eq!(
            2 * scaled_outer.loc.x + scaled_outer.size.w,
            2 * outer.loc.x + outer.size.w
        );
        assert_eq!(
            2 * scaled_outer.loc.y + scaled_outer.size.h,
            2 * outer.loc.y + outer.size.h
        );
        // Settled factor is the identity.
        assert_eq!(scaled_center_outer(content, outer, 1.0), content);
    }

    #[test]
    fn attached_titlebar_junction_radii() {
        let mut input = base();
        input.goal_outer = rect(10, 0, 400, 340);
        input.goal_content = rect(10, 40, 400, 300);
        input.titlebar_present = true;
        input.titlebar_attached = true;
        input.titlebar_radius = 13.0;
        input.titlebar_bottom_radius = 4.0;
        let plan = plan_window_frame(&input);
        assert_eq!(plan.content_radii, [4.0, 4.0, 12.0, 12.0]);
        assert_eq!(plan.outer_radii, [13.0, 13.0, 12.0, 12.0]);

        // Unattached bar: content top keeps the base outer radius.
        input.titlebar_attached = false;
        let plan = plan_window_frame(&input);
        assert_eq!(plan.content_radii, [12.0; 4]);
        assert_eq!(plan.outer_radii, [13.0, 13.0, 12.0, 12.0]);
    }

    #[test]
    fn margins_and_insets_shift_visible_rect_exactly() {
        let mut input = base();
        input.goal_outer = rect(100, 60, 420, 360);
        input.goal_content = rect(100, 100, 420, 320);
        input.content_insets = (10, 20, 30, 40);
        input.outer_margins = (5, 6, 7, 8);
        input.buffer_size = Size::from((380, 260));
        input.shadow_present = true;
        input.border_present = true;
        input.border_includes_titlebar = true;
        input.titlebar_present = true;
        let plan = plan_window_frame(&input);
        assert_eq!(plan.draw_content_rect, phys(110, 120, 380, 260));
        assert_eq!(plan.clip_rect, phys(110, 120, 380, 260));
        // Backdrop/shadow capture expands the full outer by outer margins.
        assert_eq!(plan.backdrop_capture_rect, phys(95, 54, 432, 374));
        assert_eq!(plan.shadow_rect, Some(plan.backdrop_capture_rect));
        assert_eq!(plan.silhouette_rect, phys(100, 60, 420, 360));
        assert_eq!(plan.border_rect, Some(plan.silhouette_rect));

        // At scale 2 the same logical margins double exactly.
        let mut scaled = input.clone();
        scaled.scale = 2.0;
        scaled.buffer_size = Size::from((760, 520));
        let plan = plan_window_frame(&scaled);
        assert_eq!(plan.draw_content_rect, phys(220, 240, 760, 520));
        assert_eq!(plan.clip_rect, phys(220, 240, 760, 520));
        assert_eq!(plan.content_radii_physical(), [24.0; 4]);
    }

    #[test]
    fn alpha_clamped_at_plan_level() {
        assert_eq!(clamp_alpha(1.12), 1.0);
        assert_eq!(clamp_alpha(-0.25), 0.0);
        assert_eq!(clamp_alpha(0.5), 0.5);
        let mut input = base();
        input.alpha = 1.12;
        assert_eq!(plan_window_frame(&input).alpha, 1.0);
        input.alpha = -0.25;
        assert_eq!(plan_window_frame(&input).alpha, 0.0);
    }

    #[test]
    fn degenerate_sizes_clamped_no_panic() {
        let input = FrameInput {
            goal_outer: rect(0, 0, 0, 0),
            goal_content: rect(5, 5, 0, 0),
            buffer_size: Size::from((0, 0)),
            content_insets: (10, 10, 10, 10),
            scale: 0.0,
            alpha: f32::NAN,
            outer_radii: [-4.0, f32::NAN, f32::INFINITY, 12.0],
            ..FrameInput::default()
        };
        let plan = plan_window_frame(&input);
        for rect in [
            plan.goal_outer_rect,
            plan.goal_content_rect,
            plan.outer_rect,
            plan.content_rect,
            plan.draw_content_rect,
            plan.clip_rect,
            plan.backdrop_capture_rect,
            plan.silhouette_rect,
        ] {
            assert!(rect.size.w >= 1 && rect.size.h >= 1, "{rect:?}");
        }
        assert_eq!(plan.alpha, 0.0);
        assert_eq!(plan.scale, 1.0);
        assert_eq!(plan.content_radii, [0.0, 0.0, 0.0, 12.0]);
    }

    #[test]
    fn phys_rect_matches_scene_rounding() {
        // Odd logical coords at fractional scale: corners round
        // independently, size is the corner delta (scene.rs method).
        assert_eq!(phys_rect(rect(1, 1, 3, 3), 1.5), phys(2, 2, 4, 4));
        assert_eq!(
            phys_rect(rect(10, 20, 400, 300), 2.0),
            phys(20, 40, 800, 600)
        );
        assert_eq!(phys_rect(rect(10, 20, 0, 0), 0.0), phys(10, 20, 1, 1));
    }

    #[test]
    fn frame_clock_injected_advance_is_consistent() {
        let base = Instant::now();
        let mut clock = FrameClock::at(base);
        assert_eq!(clock.instant(), base);
        assert_eq!(clock.elapsed_since(base), Duration::ZERO);
        assert_eq!(clock.fraction(base, Duration::from_millis(150)), 0.0);

        clock.advance(Duration::from_millis(75));
        assert_eq!(clock.instant(), base + Duration::from_millis(75));
        assert_eq!(clock.elapsed_since(base), Duration::from_millis(75));
        assert_eq!(clock.fraction(base, Duration::from_millis(150)), 0.5);
        assert_eq!(
            clock.deadline(Duration::from_millis(50)),
            base + Duration::from_millis(125)
        );
        // Repeated accessors at the same sample agree (monotonic reads).
        assert_eq!(clock.instant(), clock.instant());
        assert_eq!(clock.elapsed_since(base), clock.elapsed_since(base));

        clock.advance(Duration::from_millis(75));
        assert_eq!(clock.fraction(base, Duration::from_millis(150)), 1.0);
        // Overshoot clamps; a start after the sample saturates to zero.
        assert_eq!(clock.fraction(base, Duration::from_millis(10)), 1.0);
        assert_eq!(
            clock.elapsed_since(base + Duration::from_secs(10)),
            Duration::ZERO
        );
        assert_eq!(clock.fraction(base, Duration::ZERO), 1.0);
    }
}
