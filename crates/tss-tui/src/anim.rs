//! Easing and the camera mapping used by morph animations.

use tss_layout::Rect;

/// A rectangle in float subcells, for positions between two layouts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fr {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Fr {
    pub fn from_rect(r: Rect) -> Fr {
        Fr {
            x0: r.x as f64,
            y0: r.y as f64,
            x1: r.right() as f64,
            y1: r.bottom() as f64,
        }
    }

    /// Snaps to subcells by rounding edges.
    pub fn to_rect(self) -> Rect {
        let r = |v: f64| (v + 0.5).floor() as i32;
        let (x0, y0, x1, y1) = (r(self.x0), r(self.y0), r(self.x1), r(self.y1));
        Rect::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }

    pub fn lerp(self, o: Fr, t: f64) -> Fr {
        let l = |a: f64, b: f64| a + (b - a) * t;
        Fr {
            x0: l(self.x0, o.x0),
            y0: l(self.y0, o.y0),
            x1: l(self.x1, o.x1),
            y1: l(self.y1, o.y1),
        }
    }

    /// The same rectangle shrunk to a point at its centre.
    pub fn center_point(self) -> Fr {
        let cx = (self.x0 + self.x1) / 2.0;
        let cy = (self.y0 + self.y1) / 2.0;
        Fr {
            x0: cx,
            y0: cy,
            x1: cx,
            y1: cy,
        }
    }

    pub fn w(self) -> f64 {
        self.x1 - self.x0
    }

    pub fn h(self) -> f64 {
        self.y1 - self.y0
    }
}

/// Maps positions in the old layout to the new one: the camera move of a zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub sx: f64,
    pub sy: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Camera {
    pub const IDENTITY: Camera = Camera {
        sx: 1.0,
        sy: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    /// The camera that moves rectangle `from` onto rectangle `to`.
    pub fn between(from: Fr, to: Fr) -> Camera {
        let sx = if from.w() > 0.0 { to.w() / from.w() } else { 1.0 };
        let sy = if from.h() > 0.0 { to.h() / from.h() } else { 1.0 };
        Camera {
            sx,
            sy,
            tx: to.x0 - from.x0 * sx,
            ty: to.y0 - from.y0 * sy,
        }
    }

    pub fn is_identity(self) -> bool {
        self == Camera::IDENTITY
    }

    pub fn apply(self, r: Fr) -> Fr {
        Fr {
            x0: r.x0 * self.sx + self.tx,
            y0: r.y0 * self.sy + self.ty,
            x1: r.x1 * self.sx + self.tx,
            y1: r.y1 * self.sy + self.ty,
        }
    }

    pub fn invert(self, r: Fr) -> Fr {
        Fr {
            x0: (r.x0 - self.tx) / self.sx,
            y0: (r.y0 - self.ty) / self.sy,
            x1: (r.x1 - self.tx) / self.sx,
            y1: (r.y1 - self.ty) / self.sy,
        }
    }
}

/// Fast start, gentle stop.
pub fn ease_out_cubic(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// How much animation the user wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Motion {
    #[default]
    Full,
    /// Flashes stay; moves become short cross-fades.
    Reduced,
    None,
    /// A morph of this many milliseconds, for comparing speeds.
    Millis(u16),
}

impl Motion {
    /// Duration of a layout morph in seconds.
    pub fn morph_secs(self) -> f64 {
        match self {
            Motion::Full => 0.26,
            Motion::Reduced => 0.08,
            Motion::None => 0.0,
            Motion::Millis(ms) => ms as f64 / 1000.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_maps_a_rect_onto_another_and_back() {
        // Arrange
        let from = Fr {
            x0: 10.0,
            y0: 4.0,
            x1: 30.0,
            y1: 14.0,
        };
        let to = Fr {
            x0: 0.0,
            y0: 0.0,
            x1: 200.0,
            y1: 100.0,
        };
        let cam = Camera::between(from, to);

        // Act
        let mapped = cam.apply(from);
        let back = cam.invert(mapped);

        // Assert
        assert_eq!(mapped, to);
        assert!((back.x0 - from.x0).abs() < 1e-9 && (back.y1 - from.y1).abs() < 1e-9);
    }

    #[test]
    fn easing_starts_at_zero_and_ends_at_one() {
        // Arrange
        let ts = [0.0, 0.5, 1.0];

        // Act
        let es: Vec<f64> = ts.iter().map(|&t| ease_out_cubic(t)).collect();

        // Assert
        assert_eq!(es[0], 0.0);
        assert!(es[1] > 0.5, "ease-out runs ahead early");
        assert_eq!(es[2], 1.0);
    }
}
