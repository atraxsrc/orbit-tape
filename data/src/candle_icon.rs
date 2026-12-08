//! The shape of Orbit Tape's panel icon: the app icon's three candles
//! (assets/app-icon/orbit-tape.svg) in one color, with room at the top
//! right for a dot that marks unread alerts and reports. The tray icon of
//! `orbit-tape watch` draws it as pixmaps; the COSMIC panel applet draws it
//! as an SVG that the panel tints like its own icons.

/// Bounding box of the candles in icon units (x, y, width, height). The
/// icon centers it.
pub const BOX: (f32, f32, f32, f32) = (133.0, 109.0, 246.0, 250.0);
/// Share of the icon's side that the box fills.
pub const FILL: f32 = 0.92;
/// The unread dot: center x, center y and radius, as shares of the side.
pub const DOT: (f32, f32, f32) = (0.8, 0.2, 0.2);
/// Outline width of the down candle's body, in icon units.
pub const OUTLINE: f32 = 22.0;
/// Corner radius of the hole in the down candle's body, in icon units.
const HOLE_RADIUS: f32 = 4.0;
/// Width of the clear ring around the dot in the SVG, as a share of the
/// side: about 1.5 px at the panel's 20 px, like the tray icon's ring.
const DOT_GAP: f32 = 0.075;

/// A rounded rectangle in the app icon's 512-unit space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub radius: f32,
}

impl RoundRect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        if x < self.x0 || x > self.x1 || y < self.y0 || y > self.y1 {
            return false;
        }
        let r = self.radius;
        let cx = x.clamp(self.x0 + r, self.x1 - r);
        let cy = y.clamp(self.y0 + r, self.y1 - r);
        (x - cx).powi(2) + (y - cy).powi(2) <= r * r
    }

    /// A closed SVG subpath, clockwise from the end of the top left corner.
    fn svg_path(&self) -> String {
        let RoundRect {
            x0,
            y0,
            x1,
            y1,
            radius: r,
        } = *self;
        let arc = |x: f32, y: f32| format!("A{r} {r} 0 0 1 {x} {y}");
        format!(
            "M{} {y0}H{}{}V{}{}H{}{}V{}{}Z",
            x0 + r,
            x1 - r,
            arc(x1, y0 + r),
            y1 - r,
            arc(x1 - r, y1),
            x0 + r,
            arc(x0, y1 - r),
            y0 + r,
            arc(x0 + r, y0),
        )
    }
}

/// One candle of the app icon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candle {
    pub wick: RoundRect,
    pub body: RoundRect,
    /// Up candles are filled; the down candle is an outline, so it still
    /// reads in one color.
    pub up: bool,
}

impl Candle {
    /// The hole inside a down candle's outlined body.
    pub fn hole(&self) -> RoundRect {
        RoundRect {
            x0: self.body.x0 + OUTLINE,
            y0: self.body.y0 + OUTLINE,
            x1: self.body.x1 - OUTLINE,
            y1: self.body.y1 - OUTLINE,
            radius: HOLE_RADIUS,
        }
    }
}

pub fn candles() -> [Candle; 3] {
    let candle = |x: f32, wick_top: f32, wick_bottom: f32, top: f32, height: f32, up| Candle {
        wick: RoundRect {
            x0: x - 9.0,
            y0: wick_top - 9.0,
            x1: x + 9.0,
            y1: wick_bottom + 9.0,
            radius: 9.0,
        },
        body: RoundRect {
            x0: x - 32.0,
            y0: top,
            x1: x + 32.0,
            y1: top + height,
            radius: 12.0,
        },
        up,
    };
    [
        candle(174.0, 206.0, 350.0, 232.0, 96.0, true),
        candle(256.0, 160.0, 318.0, 182.0, 108.0, false),
        candle(338.0, 118.0, 282.0, 138.0, 122.0, true),
    ]
}

/// Whether the point, in icon units, is inside the candles.
pub fn covered(candles: &[Candle], x: f32, y: f32) -> bool {
    candles.iter().any(|candle| {
        if candle.body.contains(x, y) {
            return candle.up || !candle.hole().contains(x, y);
        }
        candle.wick.contains(x, y)
    })
}

/// The icon's square in icon units: left, top and side.
pub fn frame() -> (f32, f32, f32) {
    let side = BOX.2.max(BOX.3) / FILL;
    (
        BOX.0 - (side - BOX.2) / 2.0,
        BOX.1 - (side - BOX.3) / 2.0,
        side,
    )
}

/// The candles as an SVG, black on clear, for a one-color icon that the
/// desktop tints. With `dot_gap` the candles leave a clear ring where the
/// unread dot goes, so a dot drawn there stands apart from them.
pub fn svg(dot_gap: bool) -> String {
    let (left, top, side) = frame();
    let mut shapes = String::new();
    for candle in candles() {
        if candle.up {
            shapes += &format!(
                "<path d=\"{}{}\"/>",
                candle.wick.svg_path(),
                candle.body.svg_path()
            );
        } else {
            // The wick only outside the body, its ends hidden in the
            // outline, so the hole stays clear.
            let upper_wick = RoundRect {
                y1: candle.body.y0 + OUTLINE / 2.0,
                ..candle.wick
            };
            let lower_wick = RoundRect {
                y0: candle.body.y1 - OUTLINE / 2.0,
                ..candle.wick
            };
            shapes += &format!(
                "<path d=\"{}{}\"/><path fill-rule=\"evenodd\" d=\"{}{}\"/>",
                upper_wick.svg_path(),
                lower_wick.svg_path(),
                candle.body.svg_path(),
                candle.hole().svg_path()
            );
        }
    }
    if dot_gap {
        let (x, y, r) = DOT;
        shapes = format!(
            "<mask id=\"gap\" maskUnits=\"userSpaceOnUse\" x=\"{left}\" y=\"{top}\" \
             width=\"{side}\" height=\"{side}\">\
             <rect x=\"{left}\" y=\"{top}\" width=\"{side}\" height=\"{side}\" fill=\"#fff\"/>\
             <circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"#000\"/></mask>\
             <g mask=\"url(#gap)\">{shapes}</g>",
            left + x * side,
            top + y * side,
            (r + DOT_GAP) * side,
        );
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" \
         viewBox=\"{left} {top} {side} {side}\">{shapes}</svg>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn down_candle_is_hollow() {
        let candles = candles();
        // Middle of each body.
        assert!(covered(&candles, 174.0, 280.0));
        assert!(!covered(&candles, 256.0, 236.0));
        assert!(covered(&candles, 226.0, 236.0));
        assert!(covered(&candles, 338.0, 200.0));
    }

    #[test]
    fn frame_centers_the_candles() {
        let (left, top, side) = frame();
        assert!((left + side / 2.0 - (BOX.0 + BOX.2 / 2.0)).abs() < 1e-3);
        assert!((top + side / 2.0 - (BOX.1 + BOX.3 / 2.0)).abs() < 1e-3);
        assert!((BOX.3 / side - FILL).abs() < 1e-6);
    }

    #[test]
    fn svg_path_traces_the_rounded_rectangle() {
        let rect = RoundRect {
            x0: 10.0,
            y0: 20.0,
            x1: 50.0,
            y1: 80.0,
            radius: 5.0,
        };
        assert_eq!(
            rect.svg_path(),
            "M15 20H45A5 5 0 0 1 50 25V75A5 5 0 0 1 45 80H15A5 5 0 0 1 10 75V25A5 5 0 0 1 15 20Z"
        );
    }

    #[test]
    fn svg_has_the_candles_and_the_gap_only_when_asked() {
        let plain = svg(false);
        let gap = svg(true);
        assert!(plain.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert_eq!(plain.matches("<path").count(), 4);
        assert_eq!(gap.matches("<path").count(), 4);
        assert!(!plain.contains("mask"));
        assert!(gap.contains("<g mask=\"url(#gap)\">"));
    }
}
