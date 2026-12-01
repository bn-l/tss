//! Splitting one rectangle among weighted children: squarified (Bruls et al.,
//! with d3's target ratio) and SpaceMonger's balanced bisection.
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

/// The golden ratio, d3's default target, after Kong, Heer and Agrawala (2010).
pub const PHI: f64 = std::f64::consts::GOLDEN_RATIO;

/// Squarified layout. `weights` must be sorted largest first and all positive.
pub fn squarify(weights: &[f64], r: FRect, aspect: f64, ratio: f64, out: &mut Vec<FRect>) {
    out.clear();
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
        let last_row = i1 >= n;
        // dice: a row laid left to right across the top; slice: top to bottom down the left.
        let dice = dx < dy;
        if dice {
            let ye = if last_row { y1 } else { y0 + (y1 - y0) * sum / value };
            spread(
                &weights[i0..i1],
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
            y0 = ye;
        } else {
            let xe = if last_row { x1 } else { x0 + (x1 - x0) * sum / value };
            spread(
                &weights[i0..i1],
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
            x0 = xe;
        }
        value -= sum;
        i0 = i1;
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
