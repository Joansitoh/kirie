//! Fixed proportions for the selection rectangle (1:1, 16:9…).

use crate::i18n::{lang, Lang};
use crate::raster::Rect;

/// Width and height of a proportion, in the smallest whole numbers.
pub type Ratio = (i32, i32);

/// Proportions the selection can be locked to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Aspect {
    #[default]
    Free,
    Square,
    Classic,
    Wide,
    Portrait,
    Vertical,
}

impl Aspect {
    /// In the order shown in menus.
    pub const ALL: [Aspect; 6] =
        [Aspect::Free, Aspect::Square, Aspect::Classic, Aspect::Wide, Aspect::Portrait, Aspect::Vertical];

    /// `None` when any proportion goes.
    pub fn ratio(self) -> Option<Ratio> {
        match self {
            Aspect::Free => None,
            Aspect::Square => Some((1, 1)),
            Aspect::Classic => Some((4, 3)),
            Aspect::Wide => Some((16, 9)),
            Aspect::Portrait => Some((4, 5)),
            Aspect::Vertical => Some((9, 16)),
        }
    }

    /// Short form, for buttons and the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Aspect::Free => "free",
            Aspect::Square => "1:1",
            Aspect::Classic => "4:3",
            Aspect::Wide => "16:9",
            Aspect::Portrait => "4:5",
            Aspect::Vertical => "9:16",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        Aspect::ALL.into_iter().find(|a| a.key() == s)
    }

    /// Name shown in menus.
    pub fn label(self) -> &'static str {
        let es = lang() == Lang::Es;
        match self {
            Aspect::Free if es => "Libre",
            Aspect::Free => "Free",
            Aspect::Square if es => "1:1 · Cuadrado",
            Aspect::Square => "1:1 · Square",
            Aspect::Classic if es => "4:3 · Clásico",
            Aspect::Classic => "4:3 · Classic",
            Aspect::Wide if es => "16:9 · Panorámico",
            Aspect::Wide => "16:9 · Widescreen",
            Aspect::Portrait if es => "4:5 · Retrato",
            Aspect::Portrait => "4:5 · Portrait",
            Aspect::Vertical => "9:16 · Vertical",
        }
    }

    /// The one after this in [`Aspect::ALL`], back to the first after the last.
    pub fn next(self) -> Aspect {
        let i = Aspect::ALL.iter().position(|a| *a == self).unwrap_or(0);
        Aspect::ALL[(i + 1) % Aspect::ALL.len()]
    }
}

/// Size with proportion `ratio` as close to `w` pixels wide as whole pixels allow.
fn sized(w: f64, (rw, rh): Ratio) -> (i32, i32) {
    (w.round() as i32, (w * rh as f64 / rw as f64).round() as i32)
}

/// Corner opposite to `a` of the largest rectangle with proportion `ratio` that reaches towards
/// `p` and stays inside `area`.
pub fn corner(a: (i32, i32), p: (i32, i32), ratio: Ratio, area: Rect) -> (i32, i32) {
    let r = ratio.0 as f64 / ratio.1 as f64;
    let (dx, dy) = (p.0 - a.0, p.1 - a.1);
    let (sx, sy) = (if dx < 0 { -1 } else { 1 }, if dy < 0 { -1 } else { 1 });
    let room_x = if sx < 0 { a.0 - area.x } else { area.right() - a.0 };
    let room_y = if sy < 0 { a.1 - area.y } else { area.bottom() - a.1 };
    let wanted = (dx.abs() as f64).max(dy.abs() as f64 * r);
    let (w, h) = sized(wanted.min(room_x as f64).min(room_y as f64 * r).max(0.0), ratio);
    (a.0 + sx * w, a.1 + sy * h)
}

/// The largest rectangle with proportion `ratio` inside `r`, around the same centre. It is at
/// least `min` pixels on its short side, as long as that fits in `bounds`, and never leaves them.
pub fn fit(r: Rect, ratio: Ratio, bounds: Rect, min: i32) -> Rect {
    let k = ratio.0 as f64 / ratio.1 as f64;
    let least = min as f64 * k.max(1.0);
    let most = (bounds.w as f64).min(bounds.h as f64 * k);
    let (w, h) = sized((r.w as f64).min(r.h as f64 * k).max(least).min(most), ratio);
    let (cx, cy) = r.center();
    let x = (cx - w / 2).clamp(bounds.x, (bounds.right() - w).max(bounds.x));
    let y = (cy - h / 2).clamp(bounds.y, (bounds.bottom() - h).max(bounds.y));
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_square_follows_the_pointer_and_stays_inside() {
        let area = Rect::new(0, 0, 100, 60);
        let square = |a, p| corner(a, p, (1, 1), area);
        assert_eq!(square((10, 10), (30, 20)), (30, 30));
        assert_eq!(square((50, 50), (45, 20)), (20, 20));
        assert_eq!(square((50, 50), (90, 55)), (60, 60));
        assert_eq!(square((50, 50), (50, 50)), (50, 50));
    }

    #[test]
    fn other_proportions_too() {
        let area = Rect::new(0, 0, 1920, 1080);
        assert_eq!(corner((0, 0), (160, 10), (16, 9), area), (160, 90));
        assert_eq!(corner((0, 0), (10, 90), (16, 9), area), (160, 90));
        assert_eq!(corner((100, 200), (10, 40), (9, 16), area), (10, 40));
        // No room to the right: the width gives, and the height with it.
        assert_eq!(corner((1600, 0), (1920, 1000), (16, 9), area), (1920, 180));
    }

    #[test]
    fn fitting_keeps_the_centre() {
        let b = Rect::new(0, 0, 1920, 1080);
        assert_eq!(fit(Rect::new(100, 100, 400, 200), (1, 1), b, 48), Rect::new(200, 100, 200, 200));
        assert_eq!(fit(Rect::new(0, 0, 1920, 1080), (9, 16), b, 48).h, 1080);
        // Too small to use: grows, but not out of the screen.
        assert_eq!(fit(Rect::new(0, 0, 10, 10), (4, 3), b, 48), Rect::new(0, 0, 64, 48));
    }

    #[test]
    fn next_goes_round() {
        let mut a = Aspect::Free;
        for want in Aspect::ALL {
            assert_eq!(a, want);
            assert_eq!(Aspect::parse(a.key()), Some(a));
            a = a.next();
        }
        assert_eq!(a, Aspect::Free);
    }
}
