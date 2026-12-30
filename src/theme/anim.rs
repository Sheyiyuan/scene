//! Restrained `140ms` cubic ease-out slide+fade and scalar animation primitives for floating
//! panels, popovers, sliding pills, and in-menu transitions, with zero idle CPU cost and zero
//! offscreen allocation once settled.

use std::time::{Duration, Instant};

use tiny_skia::{BlendMode, FilterQuality, Pixmap, PixmapPaint, Transform};

use super::safe_scale;

/// Standard open/close animation duration for floating palettes and popovers.
pub const MENU_ANIM_DURATION: Duration = Duration::from_millis(140);

/// Subtle directional vertical slide distance (logical px) during expand/collapse transitions.
pub const MENU_SLIDE_PX: f32 = 6.0;

/// Logical margin reserved around an animated panel's bounding rect to preserve soft drop shadows.
pub const ANIM_SHADOW_MARGIN: f32 = 22.0;

/// Stateful cubic ease-out slide+fade animation controller for a single floating panel or popover.
#[derive(Debug, Clone, Copy)]
pub struct SlideFadeAnim {
    open: bool,
    from: f32,
    to: f32,
    started_at: Instant,
    duration: Duration,
}

impl SlideFadeAnim {
    /// Create a settled animation already at `1.0` (if `initially_open`) or `0.0` (if closed),
    /// ensuring zero jitter when a surface is first mapped.
    pub fn new(initially_open: bool, now: Instant) -> Self {
        let v = if initially_open { 1.0 } else { 0.0 };
        Self {
            open: initially_open,
            from: v,
            to: v,
            started_at: now,
            duration: MENU_ANIM_DURATION,
        }
    }

    /// Whether the panel's logical target state is currently open (use for hit-testing so clicks
    /// immediately pass through while a panel is collapsing).
    #[inline]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Transition toward `open` starting from the current eased value at `now`.
    ///
    /// Mid-flight reversals preserve exact visual continuity with zero jump.
    pub fn set_open(&mut self, open: bool, now: Instant) {
        if open == self.open {
            return;
        }
        let cur = self.value(now);
        self.open = open;
        self.from = cur;
        self.to = if open { 1.0 } else { 0.0 };
        self.started_at = now;
    }

    /// Immediately settle to `1.0` (`open`) or `0.0` (`!open`) without animating.
    pub fn snap(&mut self, open: bool) {
        let v = if open { 1.0 } else { 0.0 };
        self.open = open;
        self.from = v;
        self.to = v;
    }

    /// Evaluate the current cubic ease-out visibility factor in `0.0..=1.0`.
    pub fn value(&self, now: Instant) -> f32 {
        if (self.from - self.to).abs() <= 1e-4 || self.duration.is_zero() {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(self.started_at);
        if elapsed >= self.duration {
            return self.to;
        }
        let t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        (self.from + (self.to - self.from) * eased).clamp(0.0, 1.0)
    }

    /// Return `true` strictly while a transition is actively in flight (`0%` idle redraws once settled).
    pub fn is_animating(&self, now: Instant) -> bool {
        (self.from - self.to).abs() > 1e-4
            && !self.duration.is_zero()
            && now.saturating_duration_since(self.started_at) < self.duration
    }

    /// Return `true` when the panel should still be rendered (either open or still fading out).
    pub fn is_visible(&self, now: Instant) -> bool {
        self.open || self.value(now) > 0.01
    }

    /// Compute the subtle vertical glide offset (logical px) during expand/collapse.
    ///
    /// - `from_above == true`: panel sits below its trigger and emerges downward from above
    ///   (starts shifted `-slide_px` toward the trigger, gliding to `0.0`).
    /// - `from_above == false`: panel sits above its trigger and emerges upward from below
    ///   (starts shifted `+slide_px` toward the trigger, gliding to `0.0`).
    pub fn slide_offset_y(&self, now: Instant, slide_px: f32, from_above: bool) -> f32 {
        let delta = (1.0 - self.value(now)) * slide_px;
        if from_above { -delta } else { delta }
    }
}

/// Render a floating panel into `target` with opacity `alpha` and logical vertical shift `offset_y`.
///
/// - When `alpha <= 0.01`, skips drawing completely.
/// - When `alpha >= 0.995 && offset_y.abs() <= 0.05` (settled open), invokes `draw_shifted`
///   directly on `target` with `(0.0, 0.0)` translation and zero offscreen allocation.
/// - While actively transitioning, draws into a tight offscreen [`Pixmap`] sized to `bounds` plus
///   [`ANIM_SHADOW_MARGIN`], then composites onto `target` with `alpha` opacity shifted by
///   `offset_y * scale`.
pub fn draw_slide_fade_layer<R>(
    target: &mut Pixmap,
    bounds: (f32, f32, f32, f32),
    alpha: f32,
    offset_y: f32,
    scale: f32,
    draw_shifted: impl FnOnce(&mut Pixmap, f32, f32) -> R,
) -> Option<R> {
    if alpha <= 0.01 || bounds.2 <= 0.0 || bounds.3 <= 0.0 {
        return None;
    }
    if alpha >= 0.995 && offset_y.abs() <= 0.05 {
        return Some(draw_shifted(target, 0.0, 0.0));
    }

    let s = safe_scale(scale);
    let origin_x = (bounds.0 - ANIM_SHADOW_MARGIN).floor();
    let origin_y = (bounds.1 - ANIM_SHADOW_MARGIN).floor();
    let buf_w = ((bounds.2 + ANIM_SHADOW_MARGIN * 2.0).ceil() * s)
        .ceil()
        .max(1.0) as u32;
    let buf_h = ((bounds.3 + ANIM_SHADOW_MARGIN * 2.0).ceil() * s)
        .ceil()
        .max(1.0) as u32;
    let mut offscreen = Pixmap::new(buf_w, buf_h)?;
    let result = draw_shifted(&mut offscreen, -origin_x, -origin_y);

    let dst_x = (origin_x * s).round() as i32;
    let dst_y = ((origin_y + offset_y) * s).round() as i32;
    let paint = PixmapPaint {
        opacity: alpha.clamp(0.0, 1.0),
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Nearest,
    };
    target.draw_pixmap(
        dst_x,
        dst_y,
        offscreen.as_ref(),
        &paint,
        Transform::identity(),
        None,
    );
    Some(result)
}

/// Reusable cubic ease-out scalar interpolator (`140ms` default) with continuous mid-flight
/// retargeting and `0%` idle CPU cost once settled.
#[derive(Debug, Clone, Copy)]
pub struct ScalarAnim {
    from: f32,
    to: f32,
    started_at: Instant,
    duration: Duration,
}

impl ScalarAnim {
    /// Create a settled scalar already at `initial` (zero animation on first map).
    pub fn new(initial: f32, now: Instant) -> Self {
        Self {
            from: initial,
            to: initial,
            started_at: now,
            duration: MENU_ANIM_DURATION,
        }
    }

    /// Return the current logical target value.
    #[inline]
    pub const fn target(&self) -> f32 {
        self.to
    }

    /// Smoothly retarget toward `next` starting from the current eased value at `now`.
    ///
    /// Mid-flight retargets preserve exact visual continuity with zero jump.
    pub fn set_target(&mut self, next: f32, now: Instant) {
        if (next - self.to).abs() <= 1e-4 {
            return;
        }
        let cur = self.value(now);
        self.from = cur;
        self.to = next;
        self.started_at = now;
    }

    /// Immediately settle at `val` without animating.
    pub fn snap(&mut self, val: f32) {
        self.from = val;
        self.to = val;
    }

    /// Evaluate the current cubic ease-out scalar value at `now`.
    pub fn value(&self, now: Instant) -> f32 {
        if (self.from - self.to).abs() <= 1e-4 || self.duration.is_zero() {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(self.started_at);
        if elapsed >= self.duration {
            return self.to;
        }
        let t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * eased
    }

    /// Return `true` strictly while a transition is actively in flight (`0%` idle redraws once settled).
    pub fn is_animating(&self, now: Instant) -> bool {
        (self.from - self.to).abs() > 1e-4
            && !self.duration.is_zero()
            && now.saturating_duration_since(self.started_at) < self.duration
    }
}

/// Composite a clipped sub-region (zero shadow margin) onto `target` with opacity `alpha` and
/// logical translation `(offset_x, offset_y)`.
///
/// - When `alpha <= 0.01` or `bounds` is empty, skips drawing completely.
/// - When `alpha >= 0.995` and offsets are near zero, draws directly on `target` with zero
///   offscreen allocation.
/// - While actively transitioning, draws into a tight offscreen [`Pixmap`] sized to `bounds`,
///   naturally clipping overflow to `bounds`, then composites onto `target`.
pub fn draw_clipped_fade_region<R>(
    target: &mut Pixmap,
    bounds: (f32, f32, f32, f32),
    alpha: f32,
    offset_x: f32,
    offset_y: f32,
    scale: f32,
    draw_shifted: impl FnOnce(&mut Pixmap, f32, f32) -> R,
) -> Option<R> {
    if alpha <= 0.01 || bounds.2 <= 0.5 || bounds.3 <= 0.5 {
        return None;
    }
    if alpha >= 0.995 && offset_x.abs() <= 0.05 && offset_y.abs() <= 0.05 {
        return Some(draw_shifted(target, 0.0, 0.0));
    }

    let s = safe_scale(scale);
    let origin_x = bounds.0;
    let origin_y = bounds.1;
    let buf_w = (bounds.2 * s).ceil().max(1.0) as u32;
    let buf_h = (bounds.3 * s).ceil().max(1.0) as u32;
    let mut offscreen = Pixmap::new(buf_w, buf_h)?;
    let result = draw_shifted(&mut offscreen, -origin_x, -origin_y);

    let dst_x = ((origin_x + offset_x) * s).round() as i32;
    let dst_y = ((origin_y + offset_y) * s).round() as i32;
    let paint = PixmapPaint {
        opacity: alpha.clamp(0.0, 1.0),
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Nearest,
    };
    target.draw_pixmap(
        dst_x,
        dst_y,
        offscreen.as_ref(),
        &paint,
        Transform::identity(),
        None,
    );
    Some(result)
}

#[cfg(test)]
mod tests {
    use tiny_skia::{Color, Paint, Rect};

    use super::*;

    #[test]
    fn settled_init_does_not_animate_and_snap_settles_immediately() {
        let t0 = Instant::now();
        let closed = SlideFadeAnim::new(false, t0);
        assert!(!closed.is_open());
        assert!(!closed.is_animating(t0));
        assert!(!closed.is_visible(t0));
        assert_eq!(closed.value(t0), 0.0);

        let mut open = SlideFadeAnim::new(true, t0);
        assert!(open.is_open());
        assert!(!open.is_animating(t0));
        assert!(open.is_visible(t0));
        assert_eq!(open.value(t0), 1.0);
        assert_eq!(open.slide_offset_y(t0, MENU_SLIDE_PX, true), 0.0);

        open.snap(false);
        assert!(!open.is_open());
        assert!(!open.is_animating(t0));
        assert_eq!(open.value(t0), 0.0);
    }

    #[test]
    fn cubic_ease_out_is_monotonic_and_settles_at_140ms() {
        let t0 = Instant::now();
        let mut anim = SlideFadeAnim::new(false, t0);
        anim.set_open(true, t0);

        let t_mid = t0 + Duration::from_millis(70);
        let t_end = t0 + MENU_ANIM_DURATION;
        let t_after = t0 + Duration::from_millis(200);

        let v0 = anim.value(t0);
        let v_mid = anim.value(t_mid);
        let v_end = anim.value(t_end);

        assert!(anim.is_animating(t0));
        assert!(anim.is_animating(t_mid));
        assert!(!anim.is_animating(t_end));
        assert!(!anim.is_animating(t_after));

        // At t = 0.5, cubic ease-out 1 - (1 - 0.5)^3 = 0.875.
        assert!((v0 - 0.0).abs() < 1e-4);
        assert!((v_mid - 0.875).abs() < 0.01, "expected ~0.875, got {v_mid}");
        assert!((v_end - 1.0).abs() < 1e-4);
        assert!(v0 < v_mid && v_mid < v_end);

        // Directional slide offset moves smoothly toward 0.
        let dy_above_start = anim.slide_offset_y(t0, MENU_SLIDE_PX, true);
        let dy_above_mid = anim.slide_offset_y(t_mid, MENU_SLIDE_PX, true);
        assert!((dy_above_start + MENU_SLIDE_PX).abs() < 1e-4);
        assert!(dy_above_start < dy_above_mid && dy_above_mid < 0.0);

        let dy_below_start = anim.slide_offset_y(t0, MENU_SLIDE_PX, false);
        assert!((dy_below_start - MENU_SLIDE_PX).abs() < 1e-4);
    }

    #[test]
    fn mid_flight_reversal_is_continuous_without_jumping() {
        let t0 = Instant::now();
        let mut anim = SlideFadeAnim::new(false, t0);
        anim.set_open(true, t0);

        let t_rev = t0 + Duration::from_millis(40);
        let val_before = anim.value(t_rev);
        assert!(val_before > 0.3 && val_before < 0.9);

        anim.set_open(false, t_rev);
        assert!(!anim.is_open());
        assert!(anim.is_visible(t_rev));
        assert!(anim.is_animating(t_rev));
        let val_right_after = anim.value(t_rev);
        assert!(
            (val_before - val_right_after).abs() < 1e-4,
            "reversal must start from current value ({val_before} vs {val_right_after})"
        );

        let t_rev_mid = t_rev + Duration::from_millis(70);
        let val_mid_close = anim.value(t_rev_mid);
        assert!(val_mid_close > 0.0 && val_mid_close < val_before);

        let t_rev_end = t_rev + MENU_ANIM_DURATION;
        assert!(!anim.is_animating(t_rev_end));
        assert!(!anim.is_visible(t_rev_end));
        assert_eq!(anim.value(t_rev_end), 0.0);
    }

    #[test]
    fn draw_slide_fade_layer_blends_alpha_and_shifts_y() {
        let mut target = Pixmap::new(160, 120).unwrap();
        target.fill(Color::TRANSPARENT);

        let draw_rect = |pm: &mut Pixmap, dx: f32, dy: f32| {
            let mut paint = Paint::default();
            paint.set_color_rgba8(200, 100, 50, 255);
            let r = Rect::from_xywh(40.0 + dx, 40.0 + dy, 40.0, 20.0).unwrap();
            pm.fill_rect(r, &paint, Transform::identity(), None);
        };

        // At alpha = 0.5 and offset_y = -6.0, rectangle draws shifted upward at y = 34..54 with ~50% alpha.
        let res = draw_slide_fade_layer(
            &mut target,
            (40.0, 40.0, 40.0, 20.0),
            0.5,
            -6.0,
            1.0,
            draw_rect,
        );
        assert!(res.is_some());
        let shifted_px = target.pixel(50, 36).unwrap();
        assert!(
            shifted_px.alpha() > 110 && shifted_px.alpha() < 145,
            "expected ~50% alpha at shifted y=36, got {:?}",
            shifted_px
        );
        let unshifted_bottom = target.pixel(50, 58).unwrap();
        assert_eq!(unshifted_bottom.alpha(), 0);

        // At alpha = 0.0, skips drawing completely.
        let mut empty = Pixmap::new(160, 120).unwrap();
        assert!(
            draw_slide_fade_layer(
                &mut empty,
                (40.0, 40.0, 40.0, 20.0),
                0.0,
                -6.0,
                1.0,
                draw_rect
            )
            .is_none()
        );
        assert!(empty.data().iter().all(|&b| b == 0));
    }

    #[test]
    fn scalar_anim_cubic_ease_out_mid_flight_retarget_and_settle() {
        let t0 = Instant::now();
        let mut anim = ScalarAnim::new(38.0, t0);
        assert!(!anim.is_animating(t0));
        assert_eq!(anim.target(), 38.0);
        assert!((anim.value(t0) - 38.0).abs() < 1e-4);

        // Retarget 38.0 -> 73.0 over 140ms cubic ease-out.
        anim.set_target(73.0, t0);
        assert!(anim.is_animating(t0));
        let t_mid = t0 + Duration::from_millis(70);
        let v_mid = anim.value(t_mid);
        // At t = 0.5, ease = 0.875 -> 38.0 + 35.0 * 0.875 = 68.625.
        assert!(
            (v_mid - 68.625).abs() < 0.05,
            "expected ~68.625 at 70ms, got {v_mid}"
        );
        assert!(anim.is_animating(t_mid));

        // Mid-flight retarget back to 38.0 starts smoothly from v_mid without jumping.
        anim.set_target(38.0, t_mid);
        assert!(anim.is_animating(t_mid));
        assert!((anim.value(t_mid) - v_mid).abs() < 1e-4);

        let t_back_mid = t_mid + Duration::from_millis(70);
        let v_back_mid = anim.value(t_back_mid);
        assert!(v_back_mid > 38.0 && v_back_mid < v_mid);

        // Settles cleanly at +140ms with is_animating == false (0% idle CPU).
        let t_done = t_mid + MENU_ANIM_DURATION;
        assert!(!anim.is_animating(t_done));
        assert!((anim.value(t_done) - 38.0).abs() < 1e-4);

        // Snap settles immediately with no animation.
        anim.snap(100.0);
        assert!(!anim.is_animating(t_done));
        assert_eq!(anim.value(t_done), 100.0);
    }

    #[test]
    fn draw_clipped_fade_region_clips_overflow_and_blends_alpha() {
        let mut target = Pixmap::new(120, 100).unwrap();
        target.fill(Color::TRANSPARENT);

        let _ = draw_clipped_fade_region(
            &mut target,
            (20.0, 20.0, 40.0, 15.0),
            0.5,
            0.0,
            0.0,
            1.0,
            |pm, dx, dy| {
                let mut paint = Paint::default();
                paint.set_color_rgba8(240, 80, 60, 255);
                // Intentionally taller than clip height (30 > 15).
                let r = Rect::from_xywh(20.0 + dx, 20.0 + dy, 40.0, 30.0).unwrap();
                pm.fill_rect(r, &paint, Transform::identity(), None);
            },
        );

        let inside = target.pixel(35, 28).unwrap();
        assert!(
            inside.alpha() > 110 && inside.alpha() < 145,
            "expected ~50% alpha inside clip, got {inside:?}"
        );
        let clipped = target.pixel(35, 42).unwrap();
        assert_eq!(
            clipped.alpha(),
            0,
            "pixels past clip bottom must be clipped cleanly"
        );
    }
}
