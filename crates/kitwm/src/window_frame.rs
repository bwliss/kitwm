//! Per-window draw plan: the single source of truth for one.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Physical, Point, Rectangle, Size};

use crate::anim_tree::{AnimStyle, Vec2};

pub type LogicalRect = Rectangle<i32, Logical>;

pub type PhysicalRect = Rectangle<i32, Physical>;

pub type Insets = (i32, i32, i32, i32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopinSpec {

    pub style: AnimStyle,

    pub eased: f32,

    pub closing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentMode {

    NaturalCrop,

    Stretch,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FrameInput {

    pub goal_outer: LogicalRect,

    pub goal_content: LogicalRect,

    pub current_outer: Option<LogicalRect>,

    pub current_content: Option<LogicalRect>,

    pub popin: Option<PopinSpec>,

    pub buffer_size: Size<i32, Physical>,

    pub content_insets: Insets,

    pub outer_margins: Insets,

    pub scale: f64,

    pub outer_radii: [f32; 4],

    pub titlebar_radius: f32,

    pub titlebar_bottom_radius: f32,

    pub alpha: f32,

    pub stretch_allowed: bool,

    pub natural_visual: bool,

    pub titlebar_present: bool,

    pub titlebar_attached: bool,

    pub titlebar_position: glint::titlebar::TitlebarPosition,

    pub border_present: bool,

    pub border_includes_titlebar: bool,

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

#[derive(Clone, Debug, PartialEq)]
pub struct WindowFramePlan {

    pub mode: ContentMode,

    pub scale: f64,

    pub alpha: f32,

    pub goal_outer_logical: LogicalRect,

    pub goal_content_logical: LogicalRect,

    pub current_outer_logical: LogicalRect,

    pub current_content_logical: LogicalRect,

    pub goal_outer_rect: PhysicalRect,

    pub goal_content_rect: PhysicalRect,

    pub outer_rect: PhysicalRect,

    pub content_rect: PhysicalRect,

    pub draw_content_rect: PhysicalRect,

    pub clip_rect: PhysicalRect,

    pub content_transform: Option<(PhysicalRect, PhysicalRect)>,

    pub clip_margin_ratio: (f64, f64),

    pub content_radii: [f32; 4],

    pub outer_radii: [f32; 4],

    pub backdrop_capture_rect: PhysicalRect,

    pub silhouette_rect: PhysicalRect,

    pub shadow_rect: Option<PhysicalRect>,

    pub border_rect: Option<PhysicalRect>,
}

#[allow(dead_code)]
impl WindowFramePlan {

    #[must_use]
    pub const fn is_stretch(&self) -> bool {
        matches!(self.mode, ContentMode::Stretch)
    }

    #[must_use]
    pub const fn is_natural(&self) -> bool {
        matches!(self.mode, ContentMode::NaturalCrop)
    }

    #[must_use]
    pub fn content_radii_physical(&self) -> [f32; 4] {
        self.content_radii.map(|r| r * self.scale as f32)
    }

    #[must_use]
    pub fn outer_radii_physical(&self) -> [f32; 4] {
        self.outer_radii.map(|r| r * self.scale as f32)
    }
}

#[must_use]
pub fn sanitize_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

#[must_use]
pub(crate) fn settled_oversize_tolerance(scale: f64) -> i32 {
    (sanitize_scale(scale).ceil() as i32).max(1)
}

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

/// Buffer pixels per drawn pixel on each axis, when a window is drawn stretched
/// because its buffer isn't the size of its frame.
fn stretch_ratio(
    content: LogicalRect,
    geometry: LogicalRect,
    resizing: bool,
    scale: f64,
) -> Option<(f64, f64)> {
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
    Some((
        f64::from(geometry.size.w) / f64::from(content.size.w),
        f64::from(geometry.size.h) / f64::from(content.size.h),
    ))
}

#[must_use]
pub fn stretched_pointer_position(
    content: LogicalRect,
    geometry: LogicalRect,
    resizing: bool,
    scale: f64,
    pointer: Point<f64, Logical>,
) -> Option<Point<f64, Logical>> {
    let (rx, ry) = stretch_ratio(content, geometry, resizing, scale)?;
    Some(Point::from((
        (pointer.x - f64::from(content.loc.x)) * rx,
        (pointer.y - f64::from(content.loc.y)) * ry,
    )))
}

/// Where a point on the client's surface is on screen. The reverse of
/// [`stretched_pointer_position`], also for windows that aren't stretched.
#[must_use]
pub fn surface_point_on_screen(
    content: LogicalRect,
    geometry: LogicalRect,
    resizing: bool,
    scale: f64,
    point: Point<f64, Logical>,
) -> Point<f64, Logical> {
    match stretch_ratio(content, geometry, resizing, scale) {
        Some((rx, ry)) => Point::from((
            f64::from(content.loc.x) + point.x / rx,
            f64::from(content.loc.y) + point.y / ry,
        )),
        None => (content.loc - geometry.loc).to_f64() + point,
    }
}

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

#[must_use]
#[allow(dead_code)]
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

#[must_use]
pub fn plan_window_frame(input: &FrameInput) -> WindowFramePlan {
    let scale = sanitize_scale(input.scale);
    let goal_outer = sanitize_logical(input.goal_outer);
    let goal_content = sanitize_logical(input.goal_content);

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct FrameClock {
    now: Instant,
}

#[allow(dead_code)]
impl FrameClock {

    #[must_use]
    pub fn sample() -> Self {
        Self {
            now: Instant::now(),
        }
    }

    #[must_use]
    pub const fn at(now: Instant) -> Self {
        Self { now }
    }

    #[must_use]
    pub const fn instant(&self) -> Instant {
        self.now
    }

    #[must_use]
    pub fn elapsed_since(&self, start: Instant) -> Duration {
        self.now.saturating_duration_since(start)
    }

    #[must_use]
    pub fn fraction(&self, start: Instant, duration: Duration) -> f32 {
        if duration.is_zero() {
            return 1.0;
        }
        let elapsed = self.elapsed_since(start).as_secs_f64();
        (elapsed / duration.as_secs_f64()).clamp(0.0, 1.0) as f32
    }

    #[must_use]
    pub fn deadline(&self, budget: Duration) -> Instant {
        self.now + budget
    }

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

        assert_eq!(plan.draw_content_rect, phys(60, 50, 400, 300));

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

        let mut input = base();
        input.goal_outer = rect(164, 198, 1546, 699);
        input.goal_content = input.goal_outer;
        input.buffer_size = Size::from((1547, 700));
        input.stretch_allowed = true;
        let plan = plan_window_frame(&input);
        assert_eq!(plan.mode, ContentMode::NaturalCrop);
        assert_eq!(plan.content_transform, None);

        assert_eq!(plan.draw_content_rect, phys(164, 198, 1547, 700));
        assert_eq!(plan.clip_rect, phys(164, 198, 1546, 699));

        input.buffer_size = Size::from((1500, 680));
        let plan = plan_window_frame(&input);
        assert_eq!(plan.mode, ContentMode::Stretch);
        assert_eq!(
            plan.content_transform,
            Some((phys(164, 198, 1500, 680), phys(164, 198, 1546, 699)))
        );

        input.buffer_size = Size::from((1548, 700));
        assert_eq!(plan_window_frame(&input).mode, ContentMode::Stretch);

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
    fn surface_points_round_trip_through_the_screen() {
        let content = Rectangle::new((5, 73).into(), (2550, 1362).into());
        let point = Point::from((1275.0, 678.0));

        // A buffer 6px short of its frame: the middle has to stay the middle.
        let short = Rectangle::new((0, 0).into(), (2550, 1356).into());
        let on_screen = surface_point_on_screen(content, short, false, 1.0, point);
        assert!((on_screen.x - 1280.0).abs() < 1e-6 && (on_screen.y - 754.0).abs() < 1e-6);
        let back = stretched_pointer_position(content, short, false, 1.0, on_screen).unwrap();
        assert!((back.x - point.x).abs() < 1e-6 && (back.y - point.y).abs() < 1e-6);

        // Same size: only moved. With a client shadow the surface starts outside the frame.
        let exact = Rectangle::new((0, 0).into(), content.size);
        assert_eq!(
            surface_point_on_screen(content, exact, false, 1.0, point),
            Point::from((1280.0, 751.0))
        );
        let shadowed = Rectangle::new((22, 20).into(), content.size);
        assert_eq!(
            surface_point_on_screen(content, shadowed, false, 1.0, point),
            Point::from((1258.0, 731.0))
        );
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

        let biased = rect(0, 0, 321, 569);
        assert_eq!(
            stretched_pointer_position(content, biased, false, 1.0, Point::from((640.0, 400.0))),
            None
        );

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

        assert_eq!(
            2 * outer.loc.x + outer.size.w,
            2 * goal_outer.loc.x + goal_outer.size.w
        );
        assert_eq!(
            2 * outer.loc.y + outer.size.h,
            2 * goal_outer.loc.y + goal_outer.size.h
        );

        let bare = AnimStyle::parse("popin");
        let (tiny, _) = popin_current_rects(goal_outer, goal_content, &bare, 0.0, false);
        assert_eq!(tiny.size, Size::from((5, 5)));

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

        assert_eq!(plan.backdrop_capture_rect, phys(95, 54, 432, 374));
        assert_eq!(plan.shadow_rect, Some(plan.backdrop_capture_rect));
        assert_eq!(plan.silhouette_rect, phys(100, 60, 420, 360));
        assert_eq!(plan.border_rect, Some(plan.silhouette_rect));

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

        assert_eq!(clock.instant(), clock.instant());
        assert_eq!(clock.elapsed_since(base), clock.elapsed_since(base));

        clock.advance(Duration::from_millis(75));
        assert_eq!(clock.fraction(base, Duration::from_millis(150)), 1.0);

        assert_eq!(clock.fraction(base, Duration::from_millis(10)), 1.0);
        assert_eq!(
            clock.elapsed_since(base + Duration::from_secs(10)),
            Duration::ZERO
        );
        assert_eq!(clock.fraction(base, Duration::ZERO), 1.0);
    }
}
