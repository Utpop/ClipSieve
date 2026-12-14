//! Symmetric black bar detection on 64x64 analysis frames.
//!
//! Only bars that appear on both opposite sides are accepted; a dark band on a
//! single side is treated as picture content, which keeps letterboxed film
//! scenes from being cropped away.

use cs_core::fingerprint::Border;
use cs_core::types::Gray64;
use cs_core::VisualConfig;

/// A dark row is one whose brightest pixel is at or below this luma.
#[derive(Clone, Copy, Debug)]
pub struct BorderDetector {
    /// Threshold applied to a row or column maximum.
    pub line_max_luma: u8,
    /// Minimum number of dark rows or columns on each side of the pair.
    pub min_lines: u16,
    /// Allowed difference between the two sides of a pair.
    pub max_asymmetry: u16,
    /// Minimum remaining picture share after cropping, in 0..=1.
    pub min_picture_share: f32,
}

impl Default for BorderDetector {
    fn default() -> Self {
        Self {
            line_max_luma: 24,
            min_lines: 3,
            max_asymmetry: 1,
            min_picture_share: 0.3,
        }
    }
}

impl BorderDetector {
    /// Builds a detector from the visual configuration.
    #[must_use]
    pub fn from_config(cfg: &VisualConfig) -> Self {
        Self {
            line_max_luma: cfg.border_line_max_luma,
            min_lines: cfg.border_min_lines,
            max_asymmetry: cfg.border_max_asymmetry,
            min_picture_share: cfg.border_min_picture_share,
        }
    }

    /// Detects the bars of a single frame.
    #[must_use]
    pub fn detect_frame(&self, frame: &Gray64) -> Option<Border> {
        let top = self.dark_rows_from_top(frame);
        let bottom = self.dark_rows_from_bottom(frame);
        let left = self.dark_cols_from_left(frame);
        let right = self.dark_cols_from_right(frame);

        let vertical = self.accepts_pair(top, bottom);
        let horizontal = self.accepts_pair(left, right);

        let mut border = Border::default();
        if vertical {
            border.top = top;
            border.bottom = bottom;
        }
        if horizontal {
            border.left = left;
            border.right = right;
        }
        if border.is_empty() {
            return None;
        }
        let shown_w = 64u32.saturating_sub(u32::from(border.left) + u32::from(border.right));
        let shown_h = 64u32.saturating_sub(u32::from(border.top) + u32::from(border.bottom));
        #[allow(clippy::cast_precision_loss)]
        let share = (shown_w * shown_h) as f32 / (64.0 * 64.0);
        if share < self.min_picture_share {
            return None;
        }
        Some(border)
    }

    /// Combines the evidence of several frames, keeping the most common bar set.
    ///
    /// Bars that only appear in a minority of frames are dropped, because a
    /// single dark scene should not crop the whole file.
    #[must_use]
    pub fn detect(&self, frames: &[Gray64]) -> Option<Border> {
        if frames.is_empty() {
            return None;
        }
        let mut votes: std::collections::HashMap<(u16, u16, u16, u16), usize> =
            std::collections::HashMap::new();
        for f in frames {
            if let Some(b) = self.detect_frame(f) {
                *votes.entry((b.top, b.bottom, b.left, b.right)).or_insert(0) += 1;
            }
        }
        let need = frames.len().div_ceil(2).max(2);
        votes
            .into_iter()
            .filter(|(_, n)| *n >= need)
            .max_by_key(|(_, n)| *n)
            .map(|((top, bottom, left, right), _)| Border {
                top,
                bottom,
                left,
                right,
            })
    }

    fn accepts_pair(&self, a: u16, b: u16) -> bool {
        if a < self.min_lines || b < self.min_lines {
            return false;
        }
        a.abs_diff(b) <= self.max_asymmetry
    }

    fn dark_rows_from_top(&self, f: &Gray64) -> u16 {
        let mut n = 0u16;
        for y in 0..64 {
            if self.row_is_dark(f, y) {
                n += 1;
            } else {
                break;
            }
        }
        n.min(32)
    }

    fn dark_rows_from_bottom(&self, f: &Gray64) -> u16 {
        let mut n = 0u16;
        for y in (0..64).rev() {
            if self.row_is_dark(f, y) {
                n += 1;
            } else {
                break;
            }
        }
        n.min(32)
    }

    fn dark_cols_from_left(&self, f: &Gray64) -> u16 {
        let mut n = 0u16;
        for x in 0..64 {
            if self.col_is_dark(f, x) {
                n += 1;
            } else {
                break;
            }
        }
        n.min(32)
    }

    fn dark_cols_from_right(&self, f: &Gray64) -> u16 {
        let mut n = 0u16;
        for x in (0..64).rev() {
            if self.col_is_dark(f, x) {
                n += 1;
            } else {
                break;
            }
        }
        n.min(32)
    }

    fn row_is_dark(&self, f: &Gray64, y: usize) -> bool {
        (0..64).map(|x| f.at(x, y)).max().unwrap_or(0) <= self.line_max_luma
    }

    fn col_is_dark(&self, f: &Gray64, x: usize) -> bool {
        (0..64).map(|y| f.at(x, y)).max().unwrap_or(0) <= self.line_max_luma
    }
}

/// Crops the detected bars out of a frame and rescales the remainder to 32x32.
///
/// The resample is area weighted so that the cropped result is comparable with a
/// hash taken from an already cropped source.
#[must_use]
pub fn crop_to_gray32(frame: &Gray64, border: &Border) -> Option<cs_core::types::Gray32> {
    let left = usize::from(border.left).min(31);
    let right = usize::from(border.right).min(31);
    let top = usize::from(border.top).min(31);
    let bottom = usize::from(border.bottom).min(31);
    let w = 64usize.checked_sub(left + right)?;
    let h = 64usize.checked_sub(top + bottom)?;
    if w == 0 || h == 0 {
        return None;
    }
    let mut out = Box::new([0u8; 1024]);
    for oy in 0..32usize {
        for ox in 0..32usize {
            let xr0 = ox * w / 32;
            let xr1 = ((ox + 1) * w / 32).max(xr0 + 1);
            let yr0 = oy * h / 32;
            let yr1 = ((oy + 1) * h / 32).max(yr0 + 1);
            let x0 = left + xr0;
            let x1 = (left + xr1).min(64);
            let y0 = top + yr0;
            let y1 = (top + yr1).min(64);
            let mut sum = 0u32;
            let mut n = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    sum += u32::from(frame.at(x, y));
                    n += 1;
                }
            }
            out[oy * 32 + ox] = u8::try_from(sum.checked_div(n).unwrap_or(0)).unwrap_or(0);
        }
    }
    Some(cs_core::types::Gray32(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::needless_range_loop)]
    fn frame_with(f: impl Fn(usize, usize) -> u8) -> Gray64 {
        let mut buf = [0u8; 4096];
        for y in 0..64 {
            for x in 0..64 {
                buf[y * 64 + x] = f(x, y);
            }
        }
        Gray64(Box::new(buf))
    }

    #[test]
    fn letterbox_is_detected() {
        let f = frame_with(|_, y| if (8..56).contains(&y) { 200 } else { 0 });
        let d = BorderDetector::default();
        let b = d.detect_frame(&f).unwrap();
        assert_eq!(b.top, 8);
        assert_eq!(b.bottom, 8);
        assert_eq!(b.left, 0);
    }

    #[test]
    fn pillarbox_is_detected() {
        let f = frame_with(|x, _| if (6..58).contains(&x) { 190 } else { 5 });
        let b = BorderDetector::default().detect_frame(&f).unwrap();
        assert_eq!(b.left, 6);
        assert_eq!(b.right, 6);
    }

    #[test]
    fn one_sided_dark_area_is_not_a_bar() {
        let f = frame_with(|_, y| if y < 10 { 0 } else { 180 });
        assert!(BorderDetector::default().detect_frame(&f).is_none());
    }

    #[test]
    fn asymmetric_bars_are_rejected() {
        let f = frame_with(|_, y| if y < 4 || y >= 60 { 0 } else { 180 });
        // top 4, bottom 4 is symmetric; make it asymmetric instead
        let g = frame_with(|_, y| if y < 3 || y >= 62 { 0 } else { 180 });
        assert!(BorderDetector::default().detect_frame(&f).is_some());
        let h = frame_with(|_, y| if y < 2 || y >= 60 { 0 } else { 180 });
        assert!(
            BorderDetector::default().detect_frame(&h).is_none(),
            "2 vs 4 rows is too asymmetric"
        );
        assert!(
            BorderDetector::default().detect_frame(&g).is_none(),
            "3 vs 2 rows breaks the minimum line count on one side"
        );
    }

    #[test]
    fn full_frame_has_no_border() {
        let f = frame_with(|x, y| u8::try_from((x + y) % 200 + 30).unwrap());
        assert!(BorderDetector::default().detect_frame(&f).is_none());
    }

    #[test]
    fn crop_rescales_to_32() {
        let f = frame_with(|_, y| if (8..56).contains(&y) { 200 } else { 0 });
        let b = Border {
            left: 0,
            right: 0,
            top: 8,
            bottom: 8,
        };
        let g = crop_to_gray32(&f, &b).unwrap();
        assert!(g.as_slice().iter().all(|&v| v > 150));
    }

    #[test]
    fn voting_needs_a_majority() {
        let letterbox = frame_with(|_, y| if (8..56).contains(&y) { 200 } else { 0 });
        let full = frame_with(|x, y| u8::try_from((x * 3 + y) % 200 + 30).unwrap());
        let d = BorderDetector::default();
        assert!(d
            .detect(&[letterbox.clone(), letterbox.clone(), full.clone()])
            .is_some());
        assert!(d.detect(&[letterbox, full.clone(), full]).is_none());
    }
}
