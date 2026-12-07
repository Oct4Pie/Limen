//! Picture in Picture geometry for Home.
//!
//! Frames are `AppKit` points with a bottom-left origin. The guest keeps its
//! mode; Home scales the image to the window.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    #[must_use]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn valid(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite())
            && self.width > 0.0
            && self.height > 0.0
    }

    fn contains_center_of(self, other: Self) -> bool {
        let cx = other.x + other.width / 2.0;
        let cy = other.y + other.height / 2.0;
        cx >= self.x && cx < self.x + self.width && cy >= self.y && cy < self.y + self.height
    }
}

pub const MIN_WIDTH: f64 = 240.0;
pub const MAX_DEFAULT_WIDTH: f64 = 720.0;
pub const MARGIN: f64 = 16.0;
/// Height of the hover bar that moves the window.
pub const BAR_HEIGHT: f64 = 28.0;
/// Frame around the desktop. A borderless window resizes from a few points
/// inside its edges; the frame keeps those zones off the desktop's own edges
/// (its top panel is about 7 pt tall at a quarter-screen width).
pub const BEZEL: f64 = 6.0;
pub const OPACITY_LEVELS: [u8; 4] = [100, 90, 75, 50];
pub const DEFAULT_OPACITY: u8 = 100;
/// Each bilinear tap covers 2x2 source pixels; four taps per axis cover an
/// 8:1 reduction, beyond which a few source pixels are skipped.
pub const MAX_TAPS: u32 = 4;

fn aspect((width, height): (u32, u32)) -> f64 {
    if width == 0 || height == 0 {
        9.0 / 16.0
    } else {
        f64::from(height) / f64::from(width)
    }
}

fn height_for(width: f64, ratio: f64) -> f64 {
    (width - 2.0 * BEZEL) * ratio + 2.0 * BEZEL
}

fn width_for(height: f64, ratio: f64) -> f64 {
    (height - 2.0 * BEZEL) / ratio + 2.0 * BEZEL
}

/// Largest window size no wider than `width` whose desktop area keeps the
/// guest aspect and that fits inside `visible` with a margin.
fn fitted_size(width: f64, visible: Rect, guest: (u32, u32)) -> (f64, f64) {
    let ratio = aspect(guest);
    let max_width = (visible.width - 2.0 * MARGIN).max(1.0);
    let max_height = (visible.height - 2.0 * MARGIN).max(1.0);
    let mut w = width.min(max_width).max(MIN_WIDTH.min(max_width));
    let mut h = height_for(w, ratio);
    if h > max_height {
        h = max_height;
        w = width_for(h, ratio);
    }
    (w.round(), h.round())
}

/// The desktop's area inside a window of this size.
#[must_use]
pub fn desktop_rect(width: f64, height: f64) -> Rect {
    Rect::new(
        BEZEL,
        BEZEL,
        (width - 2.0 * BEZEL).max(1.0),
        (height - 2.0 * BEZEL).max(1.0),
    )
}

/// Keep the desktop area's aspect while the player resizes. The axis
/// that changed more, relative to the current size, decides the other
/// one.
#[must_use]
pub fn constrain_size(current: (f64, f64), proposed: (f64, f64), guest: (u32, u32)) -> (f64, f64) {
    let ratio = aspect(guest);
    let min_height = height_for(MIN_WIDTH, ratio);
    let dw = ((proposed.0 - current.0) / current.0.max(1.0)).abs();
    let dh = ((proposed.1 - current.1) / current.1.max(1.0)).abs();
    if dw >= dh {
        let w = proposed.0.max(MIN_WIDTH);
        (w.round(), height_for(w, ratio).round())
    } else {
        let h = proposed.1.max(min_height);
        (width_for(h, ratio).round(), h.round())
    }
}

/// A quarter of the screen width, in the bottom-right corner.
#[must_use]
pub fn default_frame(visible: Rect, guest: (u32, u32)) -> Rect {
    let (width, height) = fitted_size(
        (visible.width / 4.0).clamp(MIN_WIDTH, MAX_DEFAULT_WIDTH),
        visible,
        guest,
    );
    Rect::new(
        visible.x + visible.width - width - MARGIN,
        visible.y + MARGIN,
        width,
        height,
    )
}

/// The last Picture in Picture frame on whichever screen holds its center,
/// resized to the current guest aspect and kept on that screen. Falls back to
/// the default corner when nothing was saved.
#[must_use]
pub fn restore_frame(
    saved: Option<Rect>,
    screens: &[Rect],
    fallback: Rect,
    guest: (u32, u32),
) -> Rect {
    let Some(saved) = saved.filter(|rect| rect.valid()) else {
        return default_frame(fallback, guest);
    };
    let visible = screens
        .iter()
        .copied()
        .find(|screen| screen.contains_center_of(saved))
        .unwrap_or(fallback);
    let (width, height) = fitted_size(saved.width, visible, guest);
    // Keep the top edge where it was, as a resize from the bottom would.
    let top = saved.y + saved.height;
    let x = saved.x.clamp(visible.x, visible.x + visible.width - width);
    let y = (top - height).clamp(visible.y, visible.y + visible.height - height);
    Rect::new(x, y, width, height)
}

/// Pixel size for Home's drawable while in Picture in Picture: the viewport's
/// backing size, never larger than the guest copy.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn drawable_size(
    viewport_width: f64,
    viewport_height: f64,
    backing_scale: f64,
    copy: (u32, u32),
) -> (u32, u32) {
    if !(viewport_width.is_finite()
        && viewport_height.is_finite()
        && backing_scale.is_finite()
        && viewport_width > 0.0
        && viewport_height > 0.0
        && backing_scale > 0.0)
        || copy.0 == 0
        || copy.1 == 0
    {
        return copy;
    }
    let width = (viewport_width * backing_scale).round().max(1.0);
    let height = (viewport_height * backing_scale).round().max(1.0);
    (
        (width.min(f64::from(copy.0))) as u32,
        (height.min(f64::from(copy.1))) as u32,
    )
}

/// Bilinear taps per axis for a box-filtered reduction from `source` to `target`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn downscale_taps(source: (u32, u32), target: (u32, u32)) -> u32 {
    if target.0 == 0 || target.1 == 0 {
        return 1;
    }
    let ratio =
        (f64::from(source.0) / f64::from(target.0)).max(f64::from(source.1) / f64::from(target.1));
    ((ratio / 2.0).ceil() as u32).clamp(1, MAX_TAPS)
}

#[must_use]
pub fn format_frame(frame: Rect) -> String {
    format!(
        "{} {} {} {}",
        frame.x.round(),
        frame.y.round(),
        frame.width.round(),
        frame.height.round()
    )
}

#[must_use]
pub fn parse_frame(text: &str) -> Option<Rect> {
    let mut values = text.split_whitespace().map(str::parse::<f64>);
    let frame = Rect::new(
        values.next()?.ok()?,
        values.next()?.ok()?,
        values.next()?.ok()?,
        values.next()?.ok()?,
    );
    (values.next().is_none() && frame.valid()).then_some(frame)
}

/// Saved opacity, or the default when unset or not one of the menu's levels.
#[must_use]
pub fn opacity_level(saved: i64) -> u8 {
    OPACITY_LEVELS
        .into_iter()
        .find(|level| i64::from(*level) == saved)
        .unwrap_or(DEFAULT_OPACITY)
}

/// Whether a point in the desktop area (bottom-left origin) is in the hover
/// bar along its top edge.
#[must_use]
pub fn in_bar(x: f64, y: f64, width: f64, height: f64) -> bool {
    x >= 0.0 && x <= width && y <= height && y >= height - BAR_HEIGHT
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // Frames are rounded to whole points.
mod tests {
    use super::*;
    use crate::desktop_geometry::GuestViewport;

    const SCREEN: Rect = Rect::new(0.0, 0.0, 1728.0, 1084.0);

    #[test]
    fn default_frame_is_a_quarter_width_bottom_right_with_guest_aspect() {
        let frame = default_frame(SCREEN, (2560, 1440));
        assert_eq!(frame, Rect::new(1280.0, 16.0, 432.0, 248.0));
        let desktop = desktop_rect(frame.width, frame.height);
        assert!((desktop.height / desktop.width - 0.5625).abs() < 0.002);
        let narrow = default_frame(Rect::new(0.0, 0.0, 800.0, 600.0), (1920, 1080));
        assert_eq!(narrow.width, MIN_WIDTH);
        let wide = default_frame(Rect::new(0.0, 0.0, 5120.0, 2800.0), (1920, 1080));
        assert_eq!(wide.width, MAX_DEFAULT_WIDTH);
    }

    #[test]
    fn default_frame_respects_offset_screens_and_tall_guests() {
        let second = Rect::new(-1920.0, 200.0, 1920.0, 1055.0);
        let frame = default_frame(second, (1080, 1920));
        assert!(frame.x >= second.x && frame.x + frame.width <= second.x + second.width);
        assert!(frame.y >= second.y && frame.y + frame.height <= second.y + second.height);
        let desktop = desktop_rect(frame.width, frame.height);
        assert!((desktop.height / desktop.width - 1920.0 / 1080.0).abs() < 0.01);
    }

    #[test]
    fn restore_keeps_saved_width_top_edge_and_screen() {
        let second = Rect::new(1728.0, 0.0, 2560.0, 1415.0);
        let saved = Rect::new(2000.0, 900.0, 640.0, 400.0);
        let frame = restore_frame(Some(saved), &[SCREEN, second], SCREEN, (1920, 1080));
        assert_eq!(frame.x, 2000.0);
        assert_eq!(frame.width, 640.0);
        assert_eq!(frame.height, 365.0);
        assert_eq!(frame.y + frame.height, 1300.0);
    }

    #[test]
    fn restore_pulls_a_frame_from_a_missing_screen_onto_the_fallback() {
        let saved = Rect::new(5000.0, 3000.0, 3000.0, 2000.0);
        let frame = restore_frame(Some(saved), &[SCREEN], SCREEN, (1920, 1080));
        assert!(frame.x >= 0.0 && frame.x + frame.width <= SCREEN.width);
        assert!(frame.y >= 0.0 && frame.y + frame.height <= SCREEN.height);
        assert_eq!(frame.width, SCREEN.width - 2.0 * MARGIN);
        assert_eq!(
            restore_frame(None, &[SCREEN], SCREEN, (1920, 1080)),
            default_frame(SCREEN, (1920, 1080))
        );
    }

    #[test]
    fn drawable_matches_the_window_pixels_and_never_upscales() {
        assert_eq!(drawable_size(432.0, 243.0, 2.0, (2560, 1440)), (864, 486));
        assert_eq!(
            drawable_size(1500.0, 900.0, 2.0, (2560, 1440)),
            (2560, 1440)
        );
        assert_eq!(drawable_size(0.0, 243.0, 2.0, (2560, 1440)), (2560, 1440));
        assert_eq!(drawable_size(0.2, 0.2, 1.0, (2560, 1440)), (1, 1));
    }

    #[test]
    fn taps_cover_the_source_footprint() {
        assert_eq!(downscale_taps((2560, 1440), (2560, 1440)), 1);
        assert_eq!(downscale_taps((2560, 1440), (1280, 720)), 1);
        assert_eq!(downscale_taps((2560, 1440), (864, 486)), 2);
        assert_eq!(downscale_taps((3840, 2160), (480, 270)), 4);
        assert_eq!(downscale_taps((7680, 4320), (240, 135)), MAX_TAPS);
        assert_eq!(downscale_taps((2560, 1440), (0, 0)), 1);
    }

    #[test]
    fn frame_text_round_trips_and_rejects_garbage() {
        let frame = Rect::new(-1200.0, 40.0, 480.0, 270.0);
        assert_eq!(parse_frame(&format_frame(frame)), Some(frame));
        assert_eq!(parse_frame("1 2 3"), None);
        assert_eq!(parse_frame("1 2 3 4 5"), None);
        assert_eq!(parse_frame("1 2 0 4"), None);
        assert_eq!(parse_frame("a b c d"), None);
    }

    #[test]
    fn opacity_only_accepts_menu_levels() {
        assert_eq!(opacity_level(75), 75);
        assert_eq!(opacity_level(0), DEFAULT_OPACITY);
        assert_eq!(opacity_level(42), DEFAULT_OPACITY);
    }

    #[test]
    fn resize_keeps_the_desktop_aspect_on_either_axis() {
        let guest = (2560, 1440);
        // Width dragged: height follows.
        assert_eq!(
            constrain_size((432.0, 248.0), (600.0, 250.0), guest),
            (600.0, 343.0)
        );
        // Height dragged: width follows.
        assert_eq!(
            constrain_size((432.0, 248.0), (433.0, 350.0), guest),
            (613.0, 350.0)
        );
        // Never below the minimum width.
        assert_eq!(
            constrain_size((432.0, 248.0), (100.0, 248.0), guest).0,
            MIN_WIDTH
        );
    }

    #[test]
    fn bar_is_the_top_strip_only() {
        assert!(in_bar(10.0, 240.0, 432.0, 243.0));
        assert!(!in_bar(10.0, 200.0, 432.0, 243.0));
        assert!(!in_bar(-1.0, 240.0, 432.0, 243.0));
        assert!(!in_bar(10.0, 250.0, 432.0, 243.0));
    }

    #[test]
    fn scaled_window_input_maps_to_guest_corners_and_center() {
        // A 2560x1440 guest shown in a 432x243 window; input stays normalized.
        let viewport = GuestViewport::fit(432.0, 243.0, 2560, 1440);
        assert_eq!(viewport.absolute(0.0, 243.0, false), Some((0, 0)));
        assert_eq!(viewport.absolute(432.0, 0.0, false), Some((32_767, 32_767)));
        assert_eq!(
            viewport.absolute(216.0, 121.5, false),
            Some((16_384, 16_384))
        );
        // A guest pixel near the right edge lands within one guest pixel.
        let (x, _) = viewport.absolute(431.0, 121.5, false).unwrap();
        let guest_x = f64::from(x) / 32_767.0 * 2560.0;
        assert!((guest_x - 2560.0 * 431.0 / 432.0).abs() < 1.0);
    }

    #[test]
    fn resized_window_with_other_aspect_letterboxes_and_ignores_bars() {
        let viewport = GuestViewport::fit(500.0, 243.0, 2560, 1440);
        assert!(viewport.x > 0.0 && viewport.y.abs() < 1e-9);
        assert_eq!(viewport.absolute(5.0, 100.0, false), None);
        assert!(viewport.absolute(5.0, 100.0, true).is_some());
    }
}
