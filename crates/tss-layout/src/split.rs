//! Splitting one rectangle among weighted children: squarified (Bruls et al.,
//! with d3's target ratio), the same rows again with new weights (d3's
//! resquarify), and SpaceMonger's balanced bisection.
//!
//! Coordinates are floats in subcells. `aspect` is a subcell's height divided by
//! its width in pixels, so shape decisions are made on what the eye sees.

/// A rectangle in float subcell coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FRect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl FRect {
    /// The rectangle `t` of the way to `o`, for frames between two layouts.
    pub fn lerp(self, o: FRect, t: f64) -> FRect {
        let l = |a: f64, b: f64| a + (b - a) * t;
        FRect {
            x0: l(self.x0, o.x0),
            y0: l(self.y0, o.y0),
            x1: l(self.x1, o.x1),
            y1: l(self.y1, o.y1),
        }
    }

    /// The same rectangle shrunk to a point at its centre, where a new tile
    /// grows from.
    pub fn center_point(self) -> FRect {
        let (cx, cy) = ((self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0);
        FRect {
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

/// The golden ratio, d3's default target, after Kong, Heer and Agrawala (2010).
pub const PHI: f64 = std::f64::consts::GOLDEN_RATIO;

/// One row of a squarified layout: the children before `end` not in an
/// earlier row, laid left to right across the top (`dice`) or top to
/// bottom down the left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub end: usize,
    pub dice: bool,
}

/// Squarified layout. `weights` must be sorted largest first and all
/// positive. The rows it chose go in `rows`.
pub fn squarify(weights: &[f64], r: FRect, aspect: f64, ratio: f64, out: &mut Vec<FRect>, rows: &mut Vec<Row>) {
    out.clear();
    rows.clear();
    let n = weights.len();
    if n == 0 {
        return;
    }
    let (mut x0, mut y0, x1, y1) = (r.x0, r.y0, r.x1, r.y1);
    let mut value: f64 = weights.iter().sum();
    let (mut i0, mut i1) = (0usize, 0usize);
    while i0 < n {
        let dx = x1 - x0;
        let dy = (y1 - y0) * aspect;
        let mut sum = weights[i1];
        i1 += 1;
        let (mut min_v, mut max_v) = (sum, sum);
        let alpha = (dy / dx).max(dx / dy) / (value * ratio);
        let mut beta = sum * sum * alpha;
        let mut min_ratio = (max_v / beta).max(beta / min_v);
        while i1 < n {
            let v = weights[i1];
            let s = sum + v;
            let (mn, mx) = (min_v.min(v), max_v.max(v));
            beta = s * s * alpha;
            let new_ratio = (mx / beta).max(beta / mn);
            if new_ratio > min_ratio {
                break;
            }
            sum = s;
            min_v = mn;
            max_v = mx;
            min_ratio = new_ratio;
            i1 += 1;
        }
        let row = Row { end: i1, dice: dx < dy };
        (x0, y0) = place_row(&weights[i0..i1], sum / value, i1 >= n, row, (x0, y0, x1, y1), out);
        rows.push(row);
        value -= sum;
        i0 = i1;
    }
}

/// Lays `weights` out in the rows of an earlier squarified layout, so each
/// tile keeps its row and only the rows' sizes change: tiles grow in place
/// instead of jumping (d3's resquarify). `rows` must cover `weights`.
pub fn resquarify(weights: &[f64], rows: &[Row], r: FRect, out: &mut Vec<FRect>) {
    out.clear();
    let (mut x0, mut y0, x1, y1) = (r.x0, r.y0, r.x1, r.y1);
    let mut value: f64 = weights.iter().sum();
    let mut i0 = 0;
    for (at, &row) in rows.iter().enumerate() {
        let sum: f64 = weights[i0..row.end].iter().sum();
        let last = at + 1 == rows.len();
        (x0, y0) = place_row(&weights[i0..row.end], sum / value, last, row, (x0, y0, x1, y1), out);
        value -= sum;
        i0 = row.end;
    }
}

/// Places one row holding `share` of what is left, and returns the corner
/// of what is left after it. The `last` row takes all of it, so rounding
/// never leaves a sliver.
fn place_row(
    ws: &[f64],
    share: f64,
    last: bool,
    row: Row,
    (x0, y0, x1, y1): (f64, f64, f64, f64),
    out: &mut Vec<FRect>,
) -> (f64, f64) {
    if row.dice {
        let ye = if last { y1 } else { y0 + (y1 - y0) * share };
        spread(
            ws,
            x0,
            x1,
            |a, b| FRect {
                x0: a,
                y0,
                x1: b,
                y1: ye,
            },
            out,
        );
        (x0, ye)
    } else {
        let xe = if last { x1 } else { x0 + (x1 - x0) * share };
        spread(
            ws,
            y0,
            y1,
            |a, b| FRect {
                x0,
                y0: a,
                x1: xe,
                y1: b,
            },
            out,
        );
        (xe, y0)
    }
}

/// Splits `[a, b]` in proportion to `ws`, ending exactly at `b`.
fn spread(ws: &[f64], a: f64, b: f64, make: impl Fn(f64, f64) -> FRect, out: &mut Vec<FRect>) {
    let total: f64 = ws.iter().sum();
    let mut at = a;
    for (i, w) in ws.iter().enumerate() {
        let end = if i + 1 == ws.len() { b } else { at + (b - a) * w / total };
        out.push(make(at, end));
        at = end;
    }
}

/// SpaceMonger's recursive balanced bisection (Werkema, 2008): take the largest
/// items while their sum stays under half, cut the longer side in proportion,
/// recurse. Keeps the largest item top-left.
pub fn bisect(weights: &[f64], r: FRect, aspect: f64, out: &mut Vec<FRect>) {
    out.clear();
    out.resize(weights.len(), r);
    bisect_into(weights, 0, r, aspect, out);
}

fn bisect_into(ws: &[f64], offset: usize, r: FRect, aspect: f64, out: &mut [FRect]) {
    match ws.len() {
        0 => {}
        1 => out[offset] = r,
        n => {
            let total: f64 = ws.iter().sum();
            let mut k = 1;
            let mut sum_a = ws[0];
            while k < n - 1 && (sum_a + ws[k]) * 2.0 < total {
                sum_a += ws[k];
                k += 1;
            }
            let frac = if total > 0.0 { sum_a / total } else { 0.5 };
            let wide = (r.x1 - r.x0) >= (r.y1 - r.y0) * aspect;
            let (ra, rb) = if wide {
                let xm = r.x0 + (r.x1 - r.x0) * frac;
                (FRect { x1: xm, ..r }, FRect { x0: xm, ..r })
            } else {
                let ym = r.y0 + (r.y1 - r.y0) * frac;
                (FRect { y1: ym, ..r }, FRect { y0: ym, ..r })
            };
            bisect_into(&ws[..k], offset, ra, aspect, out);
            bisect_into(&ws[k..], offset + k, rb, aspect, out);
        }
    }
}
