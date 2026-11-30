//! Intersections between every kind of sketch curve: lines, circles, arcs, whole and
//! partial ellipses, and splines (`docs/re/sketch-entities.md`, "Editing tools (#214)").
//!
//! [`Path2`] is the curve an entity describes, with a parameter along it, so the editing
//! tools (trim, extend, split) can treat all kinds alike. Intersections are exact where
//! there is a closed form (line with line, circle or ellipse; circle with circle) and
//! otherwise found by bracketing the roots of one curve's implicit equation along the
//! other and polishing them to machine precision; two splines are intersected by
//! subdividing their Bézier spans and finishing with Newton's method.

use crate::curve::{intersect_unbounded as simple_unbounded, Curve2};
use crate::ellipse::Ellipse2;
use crate::sketch::{EntityId, Sketch};
use crate::spline::Spline2;
use anvil_kernel::profile::{cubic_derivative, cubic_point};
use anvil_kernel::{v2, Vec2};
use std::f64::consts::{PI, TAU};

const EPS: f64 = 1e-9;

/// The curve of any sketch entity, with a parameter along it.
#[derive(Clone, Debug, PartialEq)]
pub enum Path2 {
    /// A line, circle or circular arc.
    Simple(Curve2),
    /// The part of `el` from eccentric anomaly `start` sweeping `sweep` (0, 2π]
    /// counter-clockwise; a whole ellipse starts at 0 and sweeps 2π.
    Ellipse { el: Ellipse2, start: f64, sweep: f64, closed: bool },
    /// A spline; its parameter runs from 0 to the number of spans, span `i` covering
    /// `[i, i + 1]`.
    Spline(Spline2),
}

impl Path2 {
    /// The curve of entity `e`, or `None` if it does not exist or is degenerate.
    pub fn of(sk: &Sketch, e: EntityId) -> Option<Path2> {
        let en = sk.entities.get(e)?;
        if en.is_ellipse() {
            let (el, start, sweep) = crate::ellipse::of(sk, e)?;
            let closed = matches!(en.geom, crate::sketch::Geom::Ellipse { .. });
            return Some(Path2::Ellipse { el, start, sweep, closed });
        }
        if en.is_spline() {
            return crate::spline::of(sk, e).map(Path2::Spline);
        }
        Curve2::of(sk, e).map(Path2::Simple)
    }

    /// True for a curve without ends: a circle or a whole ellipse.
    pub fn is_closed(&self) -> bool {
        match self {
            Path2::Simple(c) => matches!(c, Curve2::Circle { .. }),
            Path2::Ellipse { closed, .. } => *closed,
            Path2::Spline(_) => false,
        }
    }

    /// The parameter range the entity covers.
    pub fn range(&self) -> (f64, f64) {
        match self {
            Path2::Simple(c) => c.range(),
            Path2::Ellipse { sweep, .. } => (0.0, *sweep),
            Path2::Spline(s) => (0.0, s.spans.len() as f64),
        }
    }

    /// The parameter of the point of the curve nearest `p`. For
    /// lines and arcs see [`Curve2::param`]. For a partial ellipse it is the eccentric
    /// anomaly from the start, and a point just before the start comes out negative, as
    /// for an arc. A spline's is clamped to its range.
    pub fn param(&self, p: Vec2) -> f64 {
        match self {
            Path2::Simple(c) => c.param(p),
            Path2::Ellipse { el, start, sweep, closed } => {
                // The nearest point, searched for in the half turn either side of the
                // point on the same ray from the centre (exact for a point on the curve).
                let guess = el.param(p);
                let t = (el.nearest_param(p, guess - PI, TAU) - start).rem_euclid(TAU);
                if !closed && t > *sweep && t - sweep > 0.5 * (TAU - sweep) {
                    t - TAU
                } else {
                    t
                }
            }
            Path2::Spline(s) => {
                let (i, t, _) = s.nearest(p);
                i as f64 + t
            }
        }
    }

    /// The point at parameter `t` (see [`Path2::param`]).
    pub fn at(&self, t: f64) -> Vec2 {
        match self {
            Path2::Simple(c) => c.at(t),
            Path2::Ellipse { el, start, .. } => el.at(start + t),
            Path2::Spline(s) => {
                let n = s.spans.len();
                if n == 0 {
                    return Vec2::ZERO;
                }
                let i = (t.floor().max(0.0) as usize).min(n - 1);
                s.at(i, (t - i as f64).clamp(0.0, 1.0))
            }
        }
    }

    /// The derivative of [`Path2::at`] with respect to its parameter.
    pub fn derivative(&self, t: f64) -> Vec2 {
        match self {
            Path2::Simple(Curve2::Line { a, b }) => *b - *a,
            Path2::Simple(Curve2::Circle { r, .. }) => Vec2::from_angle(t).perp() * *r,
            Path2::Simple(Curve2::Arc { r, start, .. }) => Vec2::from_angle(start + t).perp() * *r,
            Path2::Ellipse { el, start, .. } => el.derivative(start + t),
            Path2::Spline(s) => {
                let n = s.spans.len();
                if n == 0 {
                    return Vec2::ZERO;
                }
                let i = (t.floor().max(0.0) as usize).min(n - 1);
                cubic_derivative(&s.spans[i], (t - i as f64).clamp(0.0, 1.0))
            }
        }
    }

    /// The end points, for a curve that has them.
    pub fn ends(&self) -> Option<(Vec2, Vec2)> {
        if self.is_closed() {
            return None;
        }
        let (lo, hi) = self.range();
        Some((self.at(lo), self.at(hi)))
    }

    /// True when the point (assumed on the underlying line, circle or ellipse) lies on the
    /// entity, within `tol` along it.
    pub fn contains(&self, p: Vec2, tol: f64) -> bool {
        match self {
            Path2::Simple(c) => c.contains(p, tol),
            Path2::Ellipse { el, sweep, closed, .. } => {
                if *closed {
                    return true;
                }
                let slack = tol / el.r1.min(el.r2).max(EPS);
                let t = self.param(p);
                t >= -slack && t <= sweep + slack
            }
            Path2::Spline(s) => s.distance(p) <= tol,
        }
    }

    /// A length that bounds the curve's coordinates, for scaling tolerances.
    pub fn scale(&self) -> f64 {
        1.0_f64.max(match self {
            Path2::Simple(Curve2::Line { a, b }) => a.length().max(b.length()),
            Path2::Simple(Curve2::Circle { c, r } | Curve2::Arc { c, r, .. }) => c.length() + r,
            Path2::Ellipse { el, .. } => el.c.length() + el.r1.max(el.r2),
            Path2::Spline(s) => s.spans.iter().flatten().map(|p| p.length()).fold(0.0, f64::max),
        })
    }
}

/// Points where the curves meet. Lines, circles and ellipses count as their whole
/// (infinite or closed) curves; a spline counts only as far as it runs.
pub fn intersect_unbounded(a: &Path2, b: &Path2) -> Vec<Vec2> {
    let tol = EPS * a.scale().max(b.scale());
    let mut pts = match (a, b) {
        (Path2::Simple(p), Path2::Simple(q)) => intersect_unbounded_simple(p, q),
        (Path2::Simple(Curve2::Line { a: p, b: q }), Path2::Ellipse { el, .. })
        | (Path2::Ellipse { el, .. }, Path2::Simple(Curve2::Line { a: p, b: q })) => line_ellipse(*p, *q, el),
        (Path2::Spline(s), Path2::Spline(t)) => spline_spline(s, t, tol),
        (Path2::Spline(s), other) | (other, Path2::Spline(s)) => {
            let Some(f) = Implicit::of(other) else { return Vec::new() };
            s.spans
                .iter()
                .flat_map(|span| {
                    roots_along(&|t| f.value(cubic_point(span, t)), 0.0, 1.0, 96)
                        .into_iter()
                        .map(|t| cubic_point(span, t))
                })
                .collect()
        }
        // A circle or an ellipse with an ellipse: along the ellipse, the other's implicit
        // equation is a trigonometric polynomial of degree two, with at most four roots.
        (other, Path2::Ellipse { el, .. }) | (Path2::Ellipse { el, .. }, other) => {
            let Some(f) = Implicit::of(other) else { return Vec::new() };
            roots_along(&|t| f.value(el.at(t)), 0.0, TAU, 720).into_iter().map(|t| el.at(t)).collect()
        }
    };
    dedupe(&mut pts, tol);
    pts
}

/// Points where entity `a` meets entity `b`, within both entities' extents.
pub fn intersect(a: &Path2, b: &Path2, tol: f64) -> Vec<Vec2> {
    intersect_unbounded(a, b).into_iter().filter(|p| a.contains(*p, tol) && b.contains(*p, tol)).collect()
}

fn intersect_unbounded_simple(a: &Curve2, b: &Curve2) -> Vec<Vec2> {
    simple_unbounded(a, b)
}

fn dedupe(pts: &mut Vec<Vec2>, tol: f64) {
    let mut out: Vec<Vec2> = Vec::with_capacity(pts.len());
    for p in pts.drain(..) {
        if p.x.is_finite() && p.y.is_finite() && !out.iter().any(|q| q.distance(p) <= 10.0 * tol) {
            out.push(p);
        }
    }
    *pts = out;
}

/// The infinite line through `p` and `q` with the ellipse: in the ellipse's own axes,
/// scaled to the unit circle, a line and a circle.
fn line_ellipse(p: Vec2, q: Vec2, el: &Ellipse2) -> Vec<Vec2> {
    if el.r1 < EPS || el.r2 < EPS {
        return Vec::new();
    }
    let unit = |x: Vec2| {
        let l = el.local(x);
        v2(l.x / el.r1, l.y / el.r2)
    };
    let (u, w) = el.axes();
    let back = |l: Vec2| el.c + u * (l.x * el.r1) + w * (l.y * el.r2);
    let l = Curve2::Line { a: unit(p), b: unit(q) };
    let c = Curve2::Circle { c: Vec2::ZERO, r: 1.0 };
    simple_unbounded(&l, &c).into_iter().map(back).collect()
}

/// A curve's implicit equation, zero on it and about the distance from it nearby. It is a
/// polynomial in the coordinates, so it is smooth along any other curve.
enum Implicit {
    /// Through `a` along unit direction `u`.
    Line {
        a: Vec2,
        u: Vec2,
    },
    Circle {
        c: Vec2,
        r: f64,
    },
    Ellipse(Ellipse2),
}

impl Implicit {
    /// `None` for a spline, which has no implicit form here.
    fn of(c: &Path2) -> Option<Implicit> {
        Some(match c {
            Path2::Simple(Curve2::Line { a, b }) => Implicit::Line { a: *a, u: (*b - *a).normalized() },
            Path2::Simple(Curve2::Circle { c, r } | Curve2::Arc { c, r, .. }) => {
                Implicit::Circle { c: *c, r: *r }
            }
            Path2::Ellipse { el, .. } => Implicit::Ellipse(*el),
            Path2::Spline(_) => return None,
        })
    }

    fn value(&self, p: Vec2) -> f64 {
        match self {
            Implicit::Line { a, u } => u.cross(p - *a),
            Implicit::Circle { c, r } => ((p - *c).dot(p - *c) - r * r) / (2.0 * r.max(EPS)),
            Implicit::Ellipse(el) => {
                let q = el.local(p);
                let (r1, r2) = (el.r1.max(EPS), el.r2.max(EPS));
                ((q.x / r1).powi(2) + (q.y / r2).powi(2) - 1.0) * 0.5 * (r1 * r2).sqrt()
            }
        }
    }
}

/// The roots of `f` on `[lo, hi]`: `n` samples, each sign change bracketed and closed
/// by bisection, and each touching zero (a local minimum of |f| that reaches zero without
/// a sign change, as at a tangency) found by golden-section search.
fn roots_along(f: &dyn Fn(f64) -> f64, lo: f64, hi: f64, n: usize) -> Vec<f64> {
    let ts: Vec<f64> = (0..=n).map(|i| lo + (hi - lo) * i as f64 / n as f64).collect();
    let fs: Vec<f64> = ts.iter().map(|&t| f(t)).collect();
    if fs.iter().any(|v| !v.is_finite()) {
        return Vec::new();
    }
    // How small a value counts as zero: relative to the function's size over the range.
    let size = fs.iter().fold(0.0_f64, |m, v| m.max(v.abs())).max(1.0);
    let zero = 1e-10 * size;
    let mut out = Vec::new();
    for i in 0..n {
        let (a, b) = (fs[i], fs[i + 1]);
        if a == 0.0 {
            out.push(ts[i]);
        } else if a * b < 0.0 {
            out.push(bisect(f, ts[i], ts[i + 1], a));
        }
    }
    if fs[n] == 0.0 {
        out.push(ts[n]);
    }
    for i in 1..n {
        let (a, m, b) = (fs[i - 1], fs[i], fs[i + 1]);
        if a * m > 0.0 && m * b > 0.0 && m.abs() <= a.abs() && m.abs() <= b.abs() {
            let t = golden_min(&|t| f(t).abs(), ts[i - 1], ts[i + 1]);
            if f(t).abs() <= zero {
                out.push(t);
            }
        }
    }
    out
}

fn bisect(f: &dyn Fn(f64) -> f64, mut a: f64, mut b: f64, mut fa: f64) -> f64 {
    for _ in 0..200 {
        let m = 0.5 * (a + b);
        if m <= a || m >= b {
            break;
        }
        let fm = f(m);
        if fm == 0.0 {
            return m;
        }
        if fa * fm < 0.0 {
            b = m;
        } else {
            a = m;
            fa = fm;
        }
    }
    0.5 * (a + b)
}

fn golden_min(f: &dyn Fn(f64) -> f64, mut a: f64, mut b: f64) -> f64 {
    let g = 0.5 * (5f64.sqrt() - 1.0);
    let (mut c, mut d) = (b - g * (b - a), a + g * (b - a));
    let (mut fc, mut fd) = (f(c), f(d));
    for _ in 0..200 {
        if (b - a).abs() <= 1e-15 * (1.0 + a.abs()) {
            break;
        }
        if fc < fd {
            b = d;
            d = c;
            fd = fc;
            c = b - g * (b - a);
            fc = f(c);
        } else {
            a = c;
            c = d;
            fc = fd;
            d = a + g * (b - a);
            fd = f(d);
        }
    }
    0.5 * (a + b)
}

/// Two splines: pairs of Bézier spans whose control-point boxes overlap are halved until
/// small, and each candidate is finished by Newton's method on B1(s) = B2(t) on the
/// original spans. A candidate where the spans touch tangentially (Newton cannot
/// converge) is kept if the spans come within `tol` of each other there.
fn spline_spline(a: &Spline2, b: &Spline2, tol: f64) -> Vec<Vec2> {
    let mut out = Vec::new();
    for sa in &a.spans {
        for sb in &b.spans {
            let mut cand = Vec::new();
            let mut budget = 4096;
            subdivide(sa, (0.0, 1.0), sb, (0.0, 1.0), tol, 0, &mut budget, &mut cand);
            for (s0, t0) in cand {
                if let Some(p) = newton_pair(sa, sb, s0, t0, tol) {
                    out.push(p);
                }
            }
        }
    }
    out
}

fn newton_pair(sa: &[Vec2; 4], sb: &[Vec2; 4], s0: f64, t0: f64, tol: f64) -> Option<Vec2> {
    let (mut s, mut t) = (s0, t0);
    for _ in 0..50 {
        let f = cubic_point(sa, s) - cubic_point(sb, t);
        if f.length() <= 1e-3 * tol {
            break;
        }
        let (da, db) = (cubic_derivative(sa, s), -cubic_derivative(sb, t));
        let det = da.cross(db);
        if det.abs() < 1e-300 {
            break;
        }
        // Solve [da db] (ds, dt) = -f.
        let ds = -f.cross(db) / det;
        let dt = -da.cross(f) / det;
        s += ds;
        t += dt;
        if !(s.is_finite() && t.is_finite() && (-0.5..=1.5).contains(&s) && (-0.5..=1.5).contains(&t)) {
            return None;
        }
    }
    let slack = 1e-9;
    if !(-slack..=1.0 + slack).contains(&s) || !(-slack..=1.0 + slack).contains(&t) {
        return None;
    }
    let (s, t) = (s.clamp(0.0, 1.0), t.clamp(0.0, 1.0));
    let (p, q) = (cubic_point(sa, s), cubic_point(sb, t));
    (p.distance(q) <= tol).then_some((p + q) * 0.5)
}

fn bbox(s: &[Vec2; 4]) -> (Vec2, Vec2) {
    let mut lo = s[0];
    let mut hi = s[0];
    for p in &s[1..] {
        lo = v2(lo.x.min(p.x), lo.y.min(p.y));
        hi = v2(hi.x.max(p.x), hi.y.max(p.y));
    }
    (lo, hi)
}

fn split_half(s: &[Vec2; 4]) -> ([Vec2; 4], [Vec2; 4]) {
    let m = |p: Vec2, q: Vec2| (p + q) * 0.5;
    let (p01, p12, p23) = (m(s[0], s[1]), m(s[1], s[2]), m(s[2], s[3]));
    let (p012, p123) = (m(p01, p12), m(p12, p23));
    let mid = m(p012, p123);
    ([s[0], p01, p012, mid], [mid, p123, p23, s[3]])
}

/// Collects `(s, t)` starting points on the original spans: the middles of sub-spans whose
/// boxes still overlap once they are small (a millionth of the coordinates' size).
#[allow(clippy::too_many_arguments)]
fn subdivide(
    sa: &[Vec2; 4],
    ra: (f64, f64),
    sb: &[Vec2; 4],
    rb: (f64, f64),
    tol: f64,
    depth: usize,
    budget: &mut usize,
    out: &mut Vec<(f64, f64)>,
) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    let ((alo, ahi), (blo, bhi)) = (bbox(sa), bbox(sb));
    let slack = 10.0 * tol;
    if alo.x > bhi.x + slack || blo.x > ahi.x + slack || alo.y > bhi.y + slack || blo.y > ahi.y + slack {
        return;
    }
    let (am, bm) = (0.5 * (ra.0 + ra.1), 0.5 * (rb.0 + rb.1));
    let size = (ahi - alo).length().max((bhi - blo).length());
    // tol is 1e-9 of the coordinates' size.
    if size <= 1e3 * tol || depth >= 30 {
        out.push((am, bm));
        return;
    }
    let (a1, a2) = split_half(sa);
    let (b1, b2) = split_half(sb);
    subdivide(&a1, (ra.0, am), &b1, (rb.0, bm), tol, depth + 1, budget, out);
    subdivide(&a1, (ra.0, am), &b2, (bm, rb.1), tol, depth + 1, budget, out);
    subdivide(&a2, (am, ra.1), &b1, (rb.0, bm), tol, depth + 1, budget, out);
    subdivide(&a2, (am, ra.1), &b2, (bm, rb.1), tol, depth + 1, budget, out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

    fn ellipse(r1: f64, r2: f64, rotation: f64) -> Path2 {
        Path2::Ellipse {
            el: Ellipse2 { c: Vec2::ZERO, r1, r2, rotation },
            start: 0.0,
            sweep: TAU,
            closed: true,
        }
    }

    fn line(a: Vec2, b: Vec2) -> Path2 {
        Path2::Simple(Curve2::Line { a, b })
    }

    fn sorted(mut pts: Vec<Vec2>) -> Vec<Vec2> {
        let key = |p: &Vec2| ((p.x * 1e6).round() as i64, (p.y * 1e6).round() as i64);
        pts.sort_by_key(key);
        pts
    }

    fn assert_points(got: Vec<Vec2>, want: &[Vec2]) {
        let got = sorted(got);
        let want = sorted(want.to_vec());
        assert_eq!(got.len(), want.len(), "{got:?} vs {want:?}");
        for (g, w) in got.iter().zip(&want) {
            assert!(g.distance(*w) < 1e-9, "{g:?} vs {w:?}");
        }
    }

    /// The line y = 10 crosses the ellipse x²/30² + y²/20² = 1 at x = ±15√3.
    #[test]
    fn line_and_ellipse() {
        let e = ellipse(30.0, 20.0, 0.0);
        let x = 15.0 * 3f64.sqrt();
        assert_points(
            intersect_unbounded(&line(v2(-1.0, 10.0), v2(1.0, 10.0)), &e),
            &[v2(-x, 10.0), v2(x, 10.0)],
        );
        // Bounded, the segment from x = 0 to 40 meets it once.
        assert_points(intersect(&line(v2(0.0, 10.0), v2(40.0, 10.0)), &e, 1e-9), &[v2(x, 10.0)]);
        // y = 20 touches it at the end of its second axis.
        assert_points(intersect_unbounded(&line(v2(-5.0, 20.0), v2(5.0, 20.0)), &e), &[v2(0.0, 20.0)]);
        assert!(intersect_unbounded(&line(v2(-5.0, 21.0), v2(5.0, 21.0)), &e).is_empty());
    }

    /// A circle of radius 25 about the centre of a 30 by 20 ellipse meets it where
    /// x² = 405 and y² = 220.
    #[test]
    fn circle_and_ellipse() {
        let e = ellipse(30.0, 20.0, 0.0);
        let c = Path2::Simple(Curve2::Circle { c: Vec2::ZERO, r: 25.0 });
        let (x, y) = (405f64.sqrt(), 220f64.sqrt());
        assert_points(intersect_unbounded(&c, &e), &[v2(x, y), v2(-x, y), v2(x, -y), v2(-x, -y)]);
        // A circle of radius 20 touches it from inside at both ends of its second axis.
        let touch = Path2::Simple(Curve2::Circle { c: Vec2::ZERO, r: 20.0 });
        let got = sorted(intersect_unbounded(&e, &touch));
        assert_eq!(got.len(), 2, "{got:?}");
        for (g, w) in got.iter().zip([v2(0.0, -20.0), v2(0.0, 20.0)]) {
            // A tangency is ill-conditioned: the point is good to the square root of the
            // precision.
            assert!(g.distance(w) < 1e-6, "{g:?} vs {w:?}");
        }
    }

    /// Two 30 by 20 ellipses, one turned a quarter, meet where x² = y² = 3600/13.
    #[test]
    fn ellipse_and_ellipse() {
        let a = ellipse(30.0, 20.0, 0.0);
        let b = ellipse(30.0, 20.0, FRAC_PI_2);
        let x = (3600.0_f64 / 13.0).sqrt();
        assert_points(intersect_unbounded(&a, &b), &[v2(x, x), v2(-x, x), v2(x, -x), v2(-x, -x)]);
        // A partial ellipse over the upper half keeps the two upper points.
        let upper = Path2::Ellipse {
            el: Ellipse2 { c: Vec2::ZERO, r1: 30.0, r2: 20.0, rotation: 0.0 },
            start: 0.0,
            sweep: std::f64::consts::PI,
            closed: false,
        };
        assert_points(intersect(&upper, &b, 1e-9), &[v2(x, x), v2(-x, x)]);
    }

    /// The arch (0, 0), (0, 30), (40, 30), (40, 0) has y = 90 t (1 − t) and
    /// x = 40 t² (3 − 2 t); y = 15 at t = (1 ± 1/√3) / 2.
    #[test]
    fn spline_and_line() {
        let arch = Path2::Spline(Spline2 {
            spans: vec![[v2(0.0, 0.0), v2(0.0, 30.0), v2(40.0, 30.0), v2(40.0, 0.0)]],
        });
        let at = |t: f64| v2(40.0 * t * t * (3.0 - 2.0 * t), 15.0);
        let r = 1.0 / 3f64.sqrt();
        let (t1, t2) = (0.5 * (1.0 - r), 0.5 * (1.0 + r));
        assert_points(intersect_unbounded(&line(v2(-10.0, 15.0), v2(60.0, 15.0)), &arch), &[at(t1), at(t2)]);
        // Its top, (20, 22.5), touches y = 22.5.
        let top = intersect_unbounded(&arch, &line(v2(0.0, 22.5), v2(1.0, 22.5)));
        assert_eq!(top.len(), 1, "{top:?}");
        assert!(top[0].distance(v2(20.0, 22.5)) < 1e-6, "{top:?}");
        // A circle about (20, 0) of radius 21 crosses it twice, symmetrically.
        let c = Path2::Simple(Curve2::Circle { c: v2(20.0, 0.0), r: 21.0 });
        let pts = sorted(intersect_unbounded(&c, &arch));
        assert_eq!(pts.len(), 2, "{pts:?}");
        assert!((pts[0].x + pts[1].x - 40.0).abs() < 1e-9 && (pts[0].y - pts[1].y).abs() < 1e-9);
        assert!((pts[0].distance(v2(20.0, 0.0)) - 21.0).abs() < 1e-9);
    }

    /// The arch above and the same arch turned upside down, (0, 30), (0, 0), (40, 0),
    /// (40, 30), share x(t) and cross where 90 t (1 − t) = 15.
    #[test]
    fn spline_and_spline() {
        let a = Path2::Spline(Spline2 {
            spans: vec![[v2(0.0, 0.0), v2(0.0, 30.0), v2(40.0, 30.0), v2(40.0, 0.0)]],
        });
        let b = Path2::Spline(Spline2 {
            spans: vec![[v2(0.0, 30.0), v2(0.0, 0.0), v2(40.0, 0.0), v2(40.0, 30.0)]],
        });
        let at = |t: f64| v2(40.0 * t * t * (3.0 - 2.0 * t), 15.0);
        let r = 1.0 / 3f64.sqrt();
        assert_points(intersect_unbounded(&a, &b), &[at(0.5 * (1.0 - r)), at(0.5 * (1.0 + r))]);
        // Apart, they do not meet.
        let far = Path2::Spline(Spline2 {
            spans: vec![[v2(0.0, 40.0), v2(0.0, 70.0), v2(40.0, 70.0), v2(40.0, 40.0)]],
        });
        assert!(intersect_unbounded(&a, &far).is_empty());
    }

    #[test]
    fn partial_ellipse_params() {
        let el = Ellipse2 { c: Vec2::ZERO, r1: 30.0, r2: 20.0, rotation: 0.0 };
        let arc = Path2::Ellipse { el, start: 0.0, sweep: FRAC_PI_2, closed: false };
        assert!((arc.param(v2(0.0, 20.0)) - FRAC_PI_2).abs() < 1e-12);
        // Just before the start comes out negative; past the end, beyond the sweep.
        assert!(arc.param(el.at(-0.1)) < 0.0);
        assert!(arc.param(el.at(FRAC_PI_2 + 0.1)) > FRAC_PI_2);
        assert!(arc.contains(el.at(0.3), 1e-9) && !arc.contains(el.at(2.0), 1e-9));
        assert_eq!(arc.ends(), Some((v2(30.0, 0.0), el.at(FRAC_PI_2))));
    }
}
