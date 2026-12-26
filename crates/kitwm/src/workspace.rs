//! Workspace slide transitions, modelled on Hyprland's animation.

use std::time::{Duration, Instant};

use anyhow::Context as _;
use glint::vulkan::{NativeRenderer, VulkanTexture};
use smithay::backend::renderer::{Bind, Frame as _, Renderer as _};
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Size, Transform};

#[derive(Clone, Debug)]
pub struct Transition {

    pub old_tags: u32,

    pub new_tags: u32,

    pub started: Instant,

    pub duration: Duration,

    pub curve: crate::anim_tree::CurveKind,

    pub vertical: bool,

    pub extent: f32,

    pub direction: f32,

    pub fade: bool,

    pub fade_snapshot: bool,

    pub old_rects: Vec<Rectangle<i32, Logical>>,

    pub frame_progress: f32,
}

#[derive(Clone, Debug)]
pub struct PendingSwitch {

    pub old_tags: u32,

    pub new_tags: u32,

    pub duration: u64,

    pub curve: crate::anim_tree::CurveKind,

    pub vertical: bool,

    pub extent: f32,

    pub direction: f32,

    pub fade: bool,
}

impl PendingSwitch {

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
            fade_snapshot: false,
            old_rects: Vec::new(),
            frame_progress: 0.0,
        }
    }
}

impl Transition {

    #[must_use]
    pub fn time(&self) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (self.started.elapsed().as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
    }

    #[must_use]
    pub fn progress(&self) -> f32 {
        self.frame_progress
    }

    pub fn freeze_progress(&mut self) {
        self.frame_progress = self
            .curve
            .eval_progress(self.started.elapsed(), self.duration);
    }

    #[must_use]
    pub fn settled(&self) -> bool {
        self.curve
            .is_settled_at(self.started.elapsed(), self.duration)
    }

    #[must_use]
    pub fn old_offset(&self) -> (i32, i32) {
        let distance = self.extent * self.progress() * self.direction;
        if self.vertical {
            (0, distance.round() as i32)
        } else {
            (distance.round() as i32, 0)
        }
    }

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

#[must_use]
pub fn bezier(curve: [f64; 4], x: f64) -> f64 {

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

fn clip_pair(
    source: PhysRect,
    destination: PhysRect,
    source_bounds: PhysRect,
    destination_bounds: PhysRect,
) -> Option<(PhysRect, PhysRect)> {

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

        assert_eq!(animation.progress(), 0.0);
        animation.freeze_progress();
        let frozen = animation.progress();
        assert!(frozen > 0.4 && frozen < 0.9, "frozen={frozen}");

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
