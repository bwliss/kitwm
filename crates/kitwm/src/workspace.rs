//! Workspace slide transitions, modelled on Hyprland's animation tree.
//!
//! When a workspace changes, the outgoing set keeps rendering and moves out
//! while the incoming set moves in from the opposite edge. Layer surfaces stay
//! put because only window locations are offset — for fade styles the
//! outgoing set is replayed from a snapshot, but only within the outgoing
//! windows' own rects, never full-frame. The extent is the output size
//! plus `gaps_workspaces`, scaled by the configured percentage.

use std::time::{Duration, Instant};

use anyhow::Context as _;
use glint::vulkan::{NativeRenderer, VulkanTexture};
use smithay::backend::renderer::{Bind, Frame as _, Renderer as _};
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Size, Transform};

/// One in-flight workspace switch.
#[derive(Clone, Debug)]
pub struct Transition {
    /// Tags of the outgoing workspace.
    pub old_tags: u32,
    /// Tags of the incoming workspace.
    pub new_tags: u32,
    /// Animation start.
    pub started: Instant,
    /// Animation duration.
    pub duration: Duration,
    /// Easing curve (bezier or spring).
    pub curve: crate::anim_tree::CurveKind,
    /// Horizontal or vertical slide.
    pub vertical: bool,
    /// Total travel distance in pixels.
    pub extent: f32,
    /// Negative moves the outgoing workspace left/up.
    pub direction: f32,
    /// Cross-fade opacity (not yet applied to buffers).
    pub fade: bool,
    /// A snapshot of the outgoing scene backs the fade-out.
    ///
    /// When set, only the incoming workspace is arranged live; outgoing
    /// windows exist solely as per-window rects of the snapshot (see
    /// `old_rects` / `draw_fade`), so layer surfaces (wallpaper, bars)
    /// are never slid or faded. Distinct from `fade`, which additionally
    /// drives the incoming windows' alpha in `scene.rs`; a snapshot
    /// capture failure downgrades both to a plain live slide.
    pub fade_snapshot: bool,
    /// Resting logical rects (window outer box union titlebar pad,
    /// border and shadow extents) of the outgoing-only windows, taken
    /// before the switch rearranged them. Empty for live transitions.
    pub old_rects: Vec<Rectangle<i32, Logical>>,
    /// Eased progress frozen at the last `tick_workspace_transition`.
    ///
    /// One presented frame must use ONE progress value: `arrange_views`
    /// samples offsets at frame start while `scene.rs` alpha and
    /// `draw_fade` sample later in the same frame. With slow frames
    /// (debug builds, busy blur captures) the live value at draw time
    /// could already have overshot to 1.0, making the outgoing fade
    /// alpha 0 in the very frame whose incoming alpha was still
    /// mid-fade — a hard cut. Freezing at tick keeps offsets and both
    /// alphas consistent per presented frame.
    pub frame_progress: f32,
}

/// A workspace switch waiting for the old scene to be captured.
#[derive(Clone, Debug)]
pub struct PendingSwitch {
    /// Outgoing tags.
    pub old_tags: u32,
    /// Incoming tags.
    pub new_tags: u32,
    /// Duration in milliseconds.
    pub duration: u64,
    /// Easing curve (bezier or spring).
    pub curve: crate::anim_tree::CurveKind,
    /// Vertical slide.
    pub vertical: bool,
    /// Total travel distance.
    pub extent: f32,
    /// Slide direction.
    pub direction: f32,
    /// Cross-fade the captured scene.
    pub fade: bool,
}

impl PendingSwitch {
    /// Materializes the transition once the old scene has been captured.
    #[must_use]
    pub fn into_transition(self) -> Transition {
        Transition {
            old_tags: self.old_tags,
            new_tags: self.new_tags,
            started: Instant::now(),
            duration: Duration::from_millis(self.duration),
            curve: self.curve,
            vertical: self.vertical,
            extent: self.extent,
            direction: self.direction,
            fade: self.fade,
            fade_snapshot: false, // live: outgoing renders live, never a snapshot
            old_rects: Vec::new(),
            frame_progress: 0.0,
        }
    }
}

impl Transition {
    /// Raw elapsed fraction.
    #[must_use]
    pub fn time(&self) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (self.started.elapsed().as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
    }

    /// Eased progress from zero to one, frozen at the last tick.
    #[must_use]
    pub fn progress(&self) -> f32 {
        self.frame_progress
    }

    /// Snapshots the live eased progress for the coming frame.
    pub fn freeze_progress(&mut self) {
        self.frame_progress = self
            .curve
            .eval_progress(self.started.elapsed(), self.duration);
    }

    /// Whether the transition's easing has finished (springs settle
    /// on their own physics, possibly before/after the nominal
    /// duration the raw `time()` fraction assumes).
    #[must_use]
    pub fn settled(&self) -> bool {
        self.curve
            .is_settled_at(self.started.elapsed(), self.duration)
    }

    /// Pixel offset for the outgoing workspace.
    #[must_use]
    pub fn old_offset(&self) -> (i32, i32) {
        let distance = self.extent * self.progress() * self.direction;
        if self.vertical {
            (0, distance.round() as i32)
        } else {
            (distance.round() as i32, 0)
        }
    }

    /// Pixel offset for the incoming workspace.
    #[must_use]
    pub fn new_offset(&self) -> (i32, i32) {
        let distance = -self.extent * (1.0 - self.progress()) * self.direction;
        if self.vertical {
            (0, distance.round() as i32)
        } else {
            (distance.round() as i32, 0)
        }
    }
}

/// Evaluates a CSS cubic-bezier with fixed endpoints `(0,0)` and `(1,1)`.
#[must_use]
pub fn bezier(curve: [f64; 4], x: f64) -> f64 {
    // Delegate to the animation tree's Newton/bisection solver:
    // the old bisection assumed monotonic x(t), which breaks for
    // curves with control points outside [0, 1] (Hyprland admits
    // coords in [-1, 2]).
    crate::anim_tree::bezier_y(
        [curve[0] as f32, curve[1] as f32, curve[2] as f32, curve[3] as f32],
        x as f32,
    ) as f64
}

fn union_rect(
    a: Rectangle<i32, Logical>,
    b: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let min_x = a.loc.x.min(b.loc.x);
    let min_y = a.loc.y.min(b.loc.y);
    let max_x = (a.loc.x + a.size.w).max(b.loc.x + b.size.w);
    let max_y = (a.loc.y + a.size.h).max(b.loc.y + b.size.h);
    Rectangle::new(
        (min_x, min_y).into(),
        ((max_x - min_x).max(1), (max_y - min_y).max(1)).into(),
    )
}

/// Resting rects of the windows that exist only on the outgoing
/// workspace, for compositing the fade snapshot per window.
///
/// Called from `begin_workspace_switch` BEFORE the switch rearranges
/// frames, so `frame` still holds resting geometry. Each rect is the
/// window's outer box unioned with its titlebar-pad, border and
/// shadow extents (everything the snapshot capture painted for that
/// window beyond its content). The returned flag is false when a
/// visible outgoing-only window had no frame to measure — the caller
/// then downgrades to a live slide instead of losing that window.
pub fn outgoing_rects(
    state: &crate::Kitwm,
    old_tags: u32,
    new_tags: u32,
) -> (Vec<Rectangle<i32, Logical>>, bool) {
    let Some(view) = state.views.first() else {
        return (Vec::new(), true);
    };
    let mut rects = Vec::new();
    let mut complete = true;
    for client in &view.clients {
        // Only windows leaving the screen: global/overlay/special and
        // multi-tag windows visible on the incoming workspace stay
        // live and must not be replayed from the snapshot.
        if client.global
            || client.overlay
            || client.special.is_some()
            || client.minimized
            || client.closing_since.is_some()
            || client.tags & old_tags == 0
            || client.tags & new_tags != 0
        {
            continue;
        }
        let Some(frame) = client.frame.as_ref() else {
            complete = false;
            continue;
        };
        let mut rect = frame.outer();
        if client.titlebar_visible && frame.bar.is_some() && client.titlebar.pad > 0 {
            let pad = client.titlebar.pad;
            rect = union_rect(
                rect,
                Rectangle::new(
                    (rect.loc.x - pad, rect.loc.y - pad).into(),
                    (rect.size.w + pad * 2, rect.size.h + pad * 2).into(),
                ),
            );
        }
        for decoration in [&client.border, &client.shadow]
            .into_iter()
            .flatten()
        {
            let loc = frame.content.loc + decoration.offset;
            let size = Size::<i32, Logical>::from((
                (decoration.size.w + frame.content.size.w - decoration.built_content.w).max(1),
                (decoration.size.h + frame.content.size.h - decoration.built_content.h).max(1),
            ));
            rect = union_rect(rect, Rectangle::new(loc, size));
        }
        rects.push(rect);
    }
    (rects, complete)
}

type PhysRect = Rectangle<i32, Physical>;

fn phys_point(point: Point<i32, Logical>, scale: f64) -> Point<i32, Physical> {
    point.to_physical_precise_round(scale)
}

/// Intersects a (source, destination) pair sharing one translation
/// with both textures' bounds, shifting the other rect equally.
fn clip_pair(
    source: PhysRect,
    destination: PhysRect,
    source_bounds: PhysRect,
    destination_bounds: PhysRect,
) -> Option<(PhysRect, PhysRect)> {
    // Clip one rect to its bounds and shift/shrink the other by the
    // same amount (the pair shares one translation); both passes.
    fn clip_one(
        rect: PhysRect,
        bounds: PhysRect,
        other: PhysRect,
    ) -> Option<(PhysRect, PhysRect)> {
        let clipped = intersect_rect(rect, bounds)?;
        let shift = (clipped.loc.x - rect.loc.x, clipped.loc.y - rect.loc.y);
        let size = Size::<i32, Physical>::from((
            (other.size.w - shift.0.abs()).max(0),
            (other.size.h - shift.1.abs()).max(0),
        ));
        if size.w <= 0 || size.h <= 0 {
            return None;
        }
        let other = Rectangle::new(
            (other.loc.x + shift.0, other.loc.y + shift.1).into(),
            size,
        );
        Some((clipped, other))
    }
    let (source, destination) = clip_one(source, source_bounds, destination)?;
    let (destination, source) = clip_one(destination, destination_bounds, source)?;
    Some((source, destination))
}

fn intersect_rect(a: PhysRect, b: PhysRect) -> Option<PhysRect> {
    let min_x = a.loc.x.max(b.loc.x);
    let min_y = a.loc.y.max(b.loc.y);
    let max_x = (a.loc.x + a.size.w).min(b.loc.x + b.size.w);
    let max_y = (a.loc.y + a.size.h).min(b.loc.y + b.size.h);
    if max_x <= min_x || max_y <= min_y {
        return None;
    }
    Some(Rectangle::new((min_x, min_y).into(), (max_x - min_x, max_y - min_y).into()))
}

/// `rect` minus `cut`, as up to four disjoint pieces.
fn subtract_rect(rect: PhysRect, cut: PhysRect) -> Vec<PhysRect> {
    let Some(hit) = intersect_rect(rect, cut) else {
        return vec![rect];
    };
    let right = rect.loc.x + rect.size.w;
    let bottom = rect.loc.y + rect.size.h;
    let hit_right = hit.loc.x + hit.size.w;
    let hit_bottom = hit.loc.y + hit.size.h;
    let mut pieces = Vec::new();
    let mut push = |x: i32, y: i32, w: i32, h: i32| {
        if w > 0 && h > 0 {
            pieces.push(Rectangle::new((x, y).into(), (w, h).into()));
        }
    };
    push(rect.loc.x, rect.loc.y, hit.loc.x - rect.loc.x, rect.size.h);
    push(hit_right, rect.loc.y, right - hit_right, rect.size.h);
    push(hit.loc.x, rect.loc.y, hit.size.w, hit.loc.y - rect.loc.y);
    push(hit.loc.x, hit_bottom, hit.size.w, bottom - hit_bottom);
    pieces
}

/// Composites the captured outgoing windows for fade / slide-fade
/// transitions, one snapshot rect per outgoing window.
///
/// The snapshot is a whole-frame capture (nested: the last presented
/// target; DRM: a re-rendered scene), so it must never be drawn
/// full-frame: that slides/fades the wallpaper and every layer
/// surface with the windows. Drawing only the outgoing windows'
/// rects (partitioned so overlaps blend once) keeps every layer
/// surface perfectly static while the windows slide/fade over it.
/// Incoming windows are drawn live by `scene.rs` with progress alpha.
pub fn draw_fade(
    renderer: &mut NativeRenderer,
    target: &mut VulkanTexture,
    state: &crate::Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    let Some(transition) = state
        .workspace_transition
        .as_ref()
        .filter(|transition| transition.fade_snapshot)
    else {
        return Ok(());
    };
    let Some(snapshot) = state.workspace_fade.as_ref() else {
        return Ok(());
    };
    if transition.old_rects.is_empty() {
        return Ok(());
    }
    let alpha = (1.0 - transition.progress()).clamp(0.0, 1.0);
    if alpha <= 0.001 {
        return Ok(());
    }
    let size: Size<i32, Physical> = (target.width as i32, target.height as i32).into();
    let snapshot_bounds = Rectangle::<i32, Physical>::from_size(Size::<i32, Physical>::from((
        snapshot.width as i32,
        snapshot.height as i32,
    )));
    let target_bounds = Rectangle::<i32, Physical>::from_size(size);
    // Snapshot rects were taken at resting positions; destinations
    // ride the outgoing slide offset. All rects share the translation.
    let (dx, dy) = transition.old_offset();
    let mut pairs = Vec::with_capacity(transition.old_rects.len());
    for rect in &transition.old_rects {
        let rest_min = phys_point(rect.loc, scale);
        let rest_max = phys_point(
            (rect.loc.x + rect.size.w, rect.loc.y + rect.size.h).into(),
            scale,
        );
        let dest_min = phys_point((rect.loc.x + dx, rect.loc.y + dy).into(), scale);
        let dest_max = phys_point(
            (rect.loc.x + rect.size.w + dx, rect.loc.y + rect.size.h + dy).into(),
            scale,
        );
        let source = Rectangle::<i32, Physical>::new(
            rest_min,
            Size::<i32, Physical>::from((
                (rest_max.x - rest_min.x).max(1),
                (rest_max.y - rest_min.y).max(1),
            )),
        );
        let destination = Rectangle::<i32, Physical>::new(
            dest_min,
            Size::<i32, Physical>::from((
                (dest_max.x - dest_min.x).max(1),
                (dest_max.y - dest_min.y).max(1),
            )),
        );
        if let Some(pair) = clip_pair(source, destination, snapshot_bounds, target_bounds) {
            pairs.push(pair);
        }
    }
    if pairs.is_empty() {
        return Ok(());
    }
    // Partition overlapping destinations, applying each subtraction
    // to the matching source rect so sampling stays aligned.
    let mut placed: Vec<PhysRect> = Vec::new();
    let mut pieces: Vec<(PhysRect, PhysRect)> = Vec::with_capacity(pairs.len());
    for (source, destination) in pairs {
        let mut current = vec![(source, destination)];
        for cut in &placed {
            let mut next = Vec::new();
            for (src, dst) in current {
                for piece in subtract_rect(dst, *cut) {
                    next.push((
                        Rectangle::new(
                            (src.loc.x + piece.loc.x - dst.loc.x, src.loc.y + piece.loc.y - dst.loc.y)
                                .into(),
                            piece.size,
                        ),
                        piece,
                    ));
                }
            }
            current = next;
            if current.is_empty() {
                break;
            }
        }
        placed.extend(current.iter().map(|(_, dst)| *dst));
        pieces.extend(current);
    }
    if pieces.is_empty() {
        return Ok(());
    }
    if crate::Kitwm::zdebug() {
        tracing::debug!(alpha, pieces = pieces.len(), rects = transition.old_rects.len(), "workspace fade snapshot");
    }
    let mut framebuffer = renderer.bind(target).context("binding the fade target")?;
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(err) => return Err(err).context("starting the fade frame"),
        }
    };
    for (source, destination) in &pieces {
        let source = Rectangle::<f64, Buffer>::new(
            (f64::from(source.loc.x), f64::from(source.loc.y)).into(),
            (f64::from(source.size.w), f64::from(source.size.h)).into(),
        );
        frame
            .render_texture_from_to(
                snapshot,
                source,
                *destination,
                &[*destination],
                &[],
                Transform::Normal,
                alpha,
            )
            .context("drawing the fade snapshot")?;
    }
    let _sync = frame.finish().context("submitting the fade frame")?;
    Ok(())
}

/// Computes slide direction and style for a workspace change.
///
/// Returns `(left, vertical, fade)` where `left` means the outgoing workspace
/// moves toward negative coordinates (Hyprland's `left` flag).
#[must_use]
pub fn style(
    name: &str,
    old_index: u32,
    new_index: u32,
    count: u32,
    wraparound: bool,
) -> (bool, bool, bool) {
    let mut left = new_index > old_index;
    let mut vertical = false;
    let mut fade = false;
    match name {
        "slidevert" => vertical = true,
        "slidefade" => fade = true,
        "slidefadevert" => {
            vertical = true;
            fade = true;
        }
        "fade" => fade = true,
        _ => {}
    }
    if wraparound && count > 1 {
        if old_index == count && new_index == 1 {
            left = false;
        } else if old_index == 1 && new_index == count {
            left = true;
        }
    }
    (left, vertical, fade)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_hits_both_endpoints_and_stays_monotonic() {
        let curve = [0.2, 0.8, 0.2, 1.0];
        assert!(bezier(curve, 0.0).abs() < 1e-6);
        assert!((bezier(curve, 1.0) - 1.0).abs() < 1e-6);
        let mut previous = -1.0;
        for step in 0..=100 {
            let value = bezier(curve, f64::from(step) / 100.0);
            assert!(value >= previous - 1e-6, "curve went backwards");
            assert!((-1e-6..=1.0 + 1e-6).contains(&value));
            previous = value;
        }
    }

    #[test]
    fn hostile_curve_and_extent_do_not_panic() {
        let animation = Transition {
            old_tags: 1,
            new_tags: 2,
            started: Instant::now(),
            duration: Duration::from_millis(1),
            curve: crate::anim_tree::CurveKind::Bezier([
                f64::NAN as f32,
                f64::INFINITY as f32,
                -1e30,
                1e30,
            ]),
            vertical: false,
            extent: f32::MAX,
            direction: 1.0,
            fade: false,
            fade_snapshot: false,
            old_rects: Vec::new(),
            frame_progress: 0.0,
        };
        let _ = animation.old_offset();
        let _ = animation.new_offset();
        let _ = animation.progress();
    }

    #[test]
    fn progress_stays_frozen_until_tick() {
        let mut animation = Transition {
            old_tags: 1,
            new_tags: 2,
            started: Instant::now() - Duration::from_millis(50),
            duration: Duration::from_millis(100),
            curve: crate::anim_tree::CurveKind::Bezier([0.0, 0.0, 1.0, 1.0]),
            vertical: false,
            extent: 100.0,
            direction: 1.0,
            fade: true,
            fade_snapshot: true,
            old_rects: Vec::new(),
            frame_progress: 0.0,
        };
        // Before the first tick the frame progress is the initial 0,
        // however much wall time has passed.
        assert_eq!(animation.progress(), 0.0);
        animation.freeze_progress();
        let frozen = animation.progress();
        assert!(frozen > 0.4 && frozen < 0.9, "frozen={frozen}");
        // And it does not drift until the next tick.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(animation.progress(), frozen);
    }

    #[test]
    fn subtract_rect_partitions_without_overlap() {
        let rect = Rectangle::new((0, 0).into(), (100, 100).into());
        let cut = Rectangle::new((50, 50).into(), (100, 100).into());
        let pieces = subtract_rect(rect, cut);
        let area: i32 = pieces.iter().map(|p| p.size.w * p.size.h).sum();
        assert_eq!(area, 100 * 100 - 50 * 50);
        for (i, a) in pieces.iter().enumerate() {
            for b in pieces[i + 1..].iter() {
                assert!(intersect_rect(*a, *b).is_none());
            }
        }
        // Disjoint cut leaves the rect whole; full cover leaves none.
        assert_eq!(subtract_rect(rect, Rectangle::new((200, 200).into(), (10, 10).into())).len(), 1);
        assert!(subtract_rect(rect, rect).is_empty());
    }

    #[test]
    fn clip_pair_shifts_both_rects_together() {
        let source = Rectangle::new((-20, 10).into(), (100, 50).into());
        let destination = Rectangle::new((30, 10).into(), (100, 50).into());
        let bounds = Rectangle::new((0, 0).into(), (200, 200).into());
        let (source, destination) = clip_pair(source, destination, bounds, bounds).unwrap();
        assert_eq!(source.loc.x, 0);
        assert_eq!(source.size.w, 80);
        assert_eq!(destination.loc.x, 50);
        assert_eq!(destination.size.w, 80);
    }

    #[test]
    fn direction_matches_workspace_order_and_wraparound() {
        assert!(style("slide", 1, 2, 10, false).0);
        assert!(!style("slide", 2, 1, 10, false).0);
        assert!(!style("slide", 10, 1, 10, true).0);
        assert!(style("slide", 1, 10, 10, true).0);
        assert!(style("slidevert", 1, 2, 10, false).1);
        assert!(style("slidefade", 1, 2, 10, false).2);
    }
}
