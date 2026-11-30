//! Geometric constraint solver.
//!
//! Unknowns are every point coordinate plus each circle radius. Ellipses and splines are
//! held by their points alone (`docs/re/sketch-entities.md`, "Ellipses" and "Splines"). Each constraint contributes
//! one or two residual equations. We minimise the residuals with a damped Gauss-Newton
//! iteration in its minimum-norm form, dx = -J^T (J J^T + mu I)^-1 r, which moves the
//! geometry as little as possible. That keeps under-defined sketches stable while the user
//! drags them, the same way commercial sketchers behave.

use crate::ellipse::Ellipse2;
use crate::sketch::{arc_sweep, Constraint, Geom, PointId, Sketch};
use crate::spline::{curvature_vector, Spline2};
use anvil_kernel::{v2, Vec2};

const TOL: f64 = 1e-9;
const MAX_ITERS: usize = 200;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SolveResult {
    /// True once the solver has run. A default result has not, and says so rather than
    /// reading as a failure.
    pub solved: bool,
    pub converged: bool,
    pub iterations: usize,
    pub max_residual: f64,
    /// Remaining degrees of freedom. Zero means the sketch is fully defined.
    pub dof: usize,
    /// Indices of constraints that could not be satisfied.
    pub unsatisfied: Vec<usize>,
}

impl SolveResult {
    /// The solver ran and could not satisfy every constraint.
    pub fn failed(&self) -> bool {
        self.solved && !self.converged
    }

    /// The solver ran, satisfied every constraint and left no freedom.
    pub fn fully_defined(&self) -> bool {
        self.solved && self.converged && self.dof == 0
    }

    pub fn status_text(&self) -> String {
        if !self.solved {
            "Not solved yet".to_string()
        } else if !self.converged && !self.unsatisfied.is_empty() {
            format!("Over defined / unsolvable ({} conflicting)", self.unsatisfied.len())
        } else if !self.converged {
            // Every constraint's own residual is within tolerance, but the whole system
            // still is not: no single constraint to point at.
            "Unsolvable: the solver did not converge".to_string()
        } else if self.dof == 0 {
            "Fully defined".to_string()
        } else {
            format!("Under defined ({} DOF)", self.dof)
        }
    }
}

struct Layout {
    n_points: usize,
    radius_var: Vec<Option<usize>>,
    n: usize,
    /// Constraints the solver leaves out: reference dimensions.
    skip: Vec<bool>,
}

impl Sketch {
    fn layout(&self) -> Layout {
        let n_points = self.points.len();
        let mut n = 2 * n_points;
        let radius_var = self
            .entities
            .iter()
            .map(|e| match e.geom {
                Geom::Circle { .. } => {
                    n += 1;
                    Some(n - 1)
                }
                _ => None,
            })
            .collect();
        let mut skip = vec![false; self.constraints.len()];
        for a in &self.annotations {
            if a.reference && a.constraint < skip.len() {
                skip[a.constraint] = true;
            }
        }
        Layout { n_points, radius_var, n, skip }
    }

    fn gather(&self, l: &Layout) -> Vec<f64> {
        let mut x = vec![0.0; l.n];
        for (i, p) in self.points.iter().enumerate() {
            x[2 * i] = p.x;
            x[2 * i + 1] = p.y;
        }
        for (e, rv) in l.radius_var.iter().enumerate() {
            if let (Some(v), Geom::Circle { r, .. }) = (rv, &self.entities[e].geom) {
                x[*v] = *r;
            }
        }
        x
    }

    fn scatter(&mut self, l: &Layout, x: &[f64]) {
        for i in 0..l.n_points {
            self.points[i].x = x[2 * i];
            self.points[i].y = x[2 * i + 1];
        }
        for (e, rv) in l.radius_var.iter().enumerate() {
            if let (Some(v), Geom::Circle { r, .. }) = (rv, &mut self.entities[e].geom) {
                *r = x[*v];
            }
        }
    }

    /// Evaluates all residuals. `owner[i]` is the constraint index of row i
    /// (`usize::MAX` for implicit arc equations).
    fn residuals(&self, l: &Layout, x: &[f64], out: &mut Vec<f64>, owner: &mut Vec<usize>) {
        out.clear();
        owner.clear();
        let p = |i: PointId| v2(x[2 * i], x[2 * i + 1]);
        let line = |e: usize| -> (Vec2, Vec2) {
            match self.entities[e].geom {
                Geom::Line { a, b } => (p(a), p(b)),
                _ => (Vec2::ZERO, Vec2::ZERO),
            }
        };
        let center = |e: usize| -> Vec2 {
            match self.entities[e].geom {
                Geom::Circle { c, .. }
                | Geom::Arc { c, .. }
                | Geom::Ellipse { c, .. }
                | Geom::EllipseArc { c, .. } => p(c),
                Geom::Line { a, b } => (p(a) + p(b)) * 0.5,
                Geom::Spline { ref pts, .. } | Geom::ControlSpline { ref pts } => {
                    match (pts.first(), pts.last()) {
                        (Some(&a), Some(&b)) => (p(a) + p(b)) * 0.5,
                        _ => Vec2::ZERO,
                    }
                }
                Geom::Text { at, .. } => p(at),
            }
        };
        let ellipse = |e: usize| -> Option<Ellipse2> {
            match self.entities[e].geom {
                Geom::Ellipse { c, axis1, axis2 } | Geom::EllipseArc { c, axis1, axis2, .. } => {
                    Some(Ellipse2::from_points(p(c), p(axis1), p(axis2)))
                }
                _ => None,
            }
        };
        let spline = |e: usize| -> Option<Spline2> { crate::spline::of_geom(&self.entities[e].geom, &p) };
        // Whether end point `q` of entity `e` is its second end (where it finishes).
        let is_last = |e: usize, q: PointId| self.entities[e].ends().is_some_and(|[a, b]| b == q && a != q);
        // The outward normal of a circle, arc or ellipse at a point on it.
        let normal = |e: usize, q: Vec2| -> Vec2 {
            match ellipse(e) {
                Some(el) => el.normal_at(q),
                None => q - center(e),
            }
        };
        let radius = |e: usize| -> f64 {
            match self.entities[e].geom {
                // The layout gives every circle a radius variable; fall back to the stored radius.
                Geom::Circle { r, .. } => l.radius_var[e].map_or(r, |v| x[v]),
                Geom::Arc { c, a, .. } => p(a).distance(p(c)),
                Geom::Line { a, b } => p(a).distance(p(b)),
                Geom::Ellipse { .. }
                | Geom::EllipseArc { .. }
                | Geom::Spline { .. }
                | Geom::ControlSpline { .. }
                | Geom::Text { .. } => 0.0,
            }
        };
        // A normal of entity `e` at its end point `q`: square to its direction there.
        let end_normal = |e: usize, q: PointId| -> Vec2 {
            match self.entities[e].geom {
                Geom::Line { a, b } => (p(b) - p(a)).perp(),
                Geom::Spline { .. } | Geom::ControlSpline { .. } => {
                    spline(e).map_or(Vec2::ZERO, |sp| sp.end_tangent(is_last(e, q)).perp())
                }
                _ => normal(e, p(q)),
            }
        };
        // The curvature vector of entity `e` at its end point `q` (towards the centre of
        // curvature, of length one over the radius).
        let end_curvature = |e: usize, q: PointId| -> Vec2 {
            match self.entities[e].geom {
                Geom::Arc { c, .. } => {
                    let d = p(c) - p(q);
                    d / d.dot(d).max(1e-24)
                }
                Geom::EllipseArc { .. } => match ellipse(e) {
                    Some(el) => {
                        let t = el.param(p(q));
                        curvature_vector(el.derivative(t), el.c - el.at(t))
                    }
                    None => Vec2::ZERO,
                },
                Geom::Spline { .. } | Geom::ControlSpline { .. } => {
                    spline(e).map_or(Vec2::ZERO, |sp| sp.end_curvature(is_last(e, q)))
                }
                _ => Vec2::ZERO,
            }
        };
        // A length the size of the entity, to scale curvature residuals to lengths.
        let extent = |e: usize| -> f64 {
            match self.entities[e].ends() {
                Some([a, b]) => p(a).distance(p(b)).max(radius(e)),
                None => radius(e),
            }
        };
        let size = |e: usize| -> f64 {
            match self.entities[e].geom {
                Geom::Line { a, b } => p(a).distance(p(b)),
                _ => radius(e),
            }
        };
        let dir = |e: usize| {
            let (a, b) = line(e);
            b - a
        };
        let norm_cross = |u: Vec2, v: Vec2| u.cross(v) / (u.length() * v.length()).max(1e-12);
        let norm_dot = |u: Vec2, v: Vec2| u.dot(v) / (u.length() * v.length()).max(1e-12);

        for (ci, c) in self.constraints.iter().enumerate() {
            if l.skip[ci] {
                continue;
            }
            let mut push = |v: f64| {
                out.push(v);
                owner.push(ci);
            };
            use Constraint::*;
            match *c {
                Fix { p: i, x: fx, y: fy } => {
                    push(p(i).x - fx);
                    push(p(i).y - fy);
                }
                Coincident { p: a, q: b } => {
                    push(p(a).x - p(b).x);
                    push(p(a).y - p(b).y);
                }
                Horizontal { line: e } => {
                    let (a, b) = line(e);
                    push(a.y - b.y);
                }
                Vertical { line: e } => {
                    let (a, b) = line(e);
                    push(a.x - b.x);
                }
                HorizontalPoints { p: a, q: b } => push(p(a).y - p(b).y),
                VerticalPoints { p: a, q: b } => push(p(a).x - p(b).x),
                Distance { p: a, q: b, value } => push(p(a).distance(p(b)) - value),
                HDistance { p: a, q: b, value } => push(p(b).x - p(a).x - value),
                VDistance { p: a, q: b, value } => push(p(b).y - p(a).y - value),
                Length { line: e, value } => push(size(e) - value),
                PointLineDistance { p: i, line: e, value } => {
                    let (a, b) = line(e);
                    let d = b - a;
                    push((d.cross(p(i) - a) / d.length().max(1e-12)).abs() - value);
                }
                Radius { entity, value } => push(radius(entity) - value),
                Diameter { entity, value } => push(2.0 * radius(entity) - value),
                Parallel { a, b } => push(norm_cross(dir(a), dir(b))),
                Perpendicular { a, b } => push(norm_dot(dir(a), dir(b))),
                Equal { a, b } => push(size(a) - size(b)),
                Angle { a, b, degrees } => {
                    let (u, v) = (dir(a), dir(b));
                    let ang = u.cross(v).atan2(u.dot(v));
                    let d = ang - degrees.to_radians();
                    push((d + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI);
                }
                PointOnLine { p: i, line: e } => {
                    let (a, b) = line(e);
                    let d = b - a;
                    push(d.cross(p(i) - a) / d.length().max(1e-12));
                }
                PointOnCircle { p: i, entity } => {
                    match (ellipse(entity), self.entities[entity].is_spline()) {
                        (Some(el), _) => push(el.residual(p(i))),
                        // On a spline: the signed distance, smooth across the curve.
                        (None, true) => push(spline(entity).map_or(0.0, |sp| sp.signed_distance(p(i)))),
                        (None, false) => push(p(i).distance(center(entity)) - radius(entity)),
                    }
                }
                Midpoint { p: i, line: e } => {
                    let (a, b) = line(e);
                    let m = (a + b) * 0.5;
                    push(p(i).x - m.x);
                    push(p(i).y - m.y);
                }
                Tangent { line: e, entity } => {
                    let (a, b) = line(e);
                    let d = b - a;
                    match self.shared_end(e, entity) {
                        // Touching at a shared end point, the radius there is square to the
                        // line. Written this way the residual has a useful gradient; the
                        // distance form below is flat at the solution (any point of the
                        // line is at least as far from the centre as the line is).
                        Some(q) => push(norm_dot(end_normal(entity, q), d)),
                        // A spline touches a line only at a shared end; the tools refuse
                        // otherwise.
                        None if self.entities[entity].is_spline() => push(0.0),
                        None => {
                            let dist = (d.cross(center(entity) - a) / d.length().max(1e-12)).abs();
                            // An ellipse touches a line whose distance from its centre is
                            // its support distance square to the line.
                            let reach = match ellipse(entity) {
                                Some(el) => el.support(d.perp() / d.length().max(1e-12)),
                                None => radius(entity),
                            };
                            push(dist - reach);
                        }
                    }
                }
                Concentric { a, b } => {
                    let (ca, cb) = (center(a), center(b));
                    push(ca.x - cb.x);
                    push(ca.y - cb.y);
                }
                ArcLength { entity, value } => match self.entities[entity].geom {
                    Geom::Arc { c, a, b } => {
                        let (cc, pa, pb) = (p(c), p(a), p(b));
                        push(pa.distance(cc) * arc_sweep((pa - cc).angle(), (pb - cc).angle()) - value);
                    }
                    Geom::Spline { .. } | Geom::ControlSpline { .. } => {
                        push(spline(entity).map_or(0.0, |sp| sp.length()) - value)
                    }
                    _ => push(0.0),
                },
                RayAngle { a, b, flip_a, flip_b, degrees } => {
                    let u = if flip_a { -dir(a) } else { dir(a) };
                    let v = if flip_b { -dir(b) } else { dir(b) };
                    let d = u.cross(v).atan2(u.dot(v)) - degrees.to_radians();
                    push((d + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI);
                }
                AxisDiameter { p: i, axis, value } => {
                    let (a, b) = line(axis);
                    let d = b - a;
                    push(2.0 * (d.cross(p(i) - a) / d.length().max(1e-12)).abs() - value);
                }
                Collinear { a, b } => {
                    let (a0, a1) = line(a);
                    let (b0, b1) = line(b);
                    let d = a1 - a0;
                    let len = d.length().max(1e-12);
                    push(d.cross(b0 - a0) / len);
                    push(d.cross(b1 - a0) / len);
                }
                Coradial { a, b } => {
                    let (ca, cb) = (center(a), center(b));
                    push(ca.x - cb.x);
                    push(ca.y - cb.y);
                    push(radius(a) - radius(b));
                }
                Symmetric { p: i, q: j, line: e } => {
                    let (a, b) = line(e);
                    let d = b - a;
                    let len = d.length().max(1e-12);
                    let (pi, pj) = (p(i), p(j));
                    push(d.cross((pi + pj) * 0.5 - a) / len);
                    push(d.dot(pj - pi) / len);
                }
                TangentCircles { a, b, inside } => match self.shared_end(a, b) {
                    // Touching at a shared end point, both centres lie on one line through
                    // it (see Tangent above for why this form).
                    Some(q) => push(norm_cross(end_normal(a, q), end_normal(b, q))),
                    // Ellipses and splines touch other curves only at a shared end point;
                    // the tools that add this relation refuse otherwise.
                    None if ellipse(a).is_some()
                        || ellipse(b).is_some()
                        || self.entities[a].is_spline()
                        || self.entities[b].is_spline() =>
                    {
                        push(0.0)
                    }
                    None => {
                        let dist = center(a).distance(center(b));
                        let (ra, rb) = (radius(a), radius(b));
                        push(if inside { dist - (ra - rb).abs() } else { dist - (ra + rb) });
                    }
                },
                Intersection { p: i, a, b } => {
                    for e in [a, b] {
                        let (l0, l1) = line(e);
                        let d = l1 - l0;
                        push(d.cross(p(i) - l0) / d.length().max(1e-12));
                    }
                }
                FixLine { line: e, x: fx, y: fy, degrees } => {
                    let (a, b) = line(e);
                    let u = Vec2::from_angle(degrees.to_radians());
                    let o = v2(fx, fy);
                    push(u.cross(a - o));
                    push(u.cross(b - o));
                }
                FixRound { entity, x: fx, y: fy, r } => {
                    let c = center(entity);
                    push(c.x - fx);
                    push(c.y - fy);
                    push(radius(entity) - r);
                }
                Offset { base, entity, value } => {
                    self.offset_residuals(&p, &radius, base, entity, value, &mut push)
                }
                SameOffset { base, entity, like_base, like_entity, flip } => {
                    let v = self.offset_of(&p, &radius, like_base, like_entity);
                    let v = if flip { -v } else { v };
                    self.offset_residuals(&p, &radius, base, entity, v, &mut push);
                }
                PatternPoint { seed, inst, d1, i, d2, j } => {
                    let q = p(seed) + dir(d1) * f64::from(i) + dir(d2) * f64::from(j);
                    let r = p(inst);
                    push(r.x - q.x);
                    push(r.y - q.y);
                }
                EqualCurvature { a, b } => match self.shared_end(a, b) {
                    // Tangent there, and bending alike: the curvature vectors agree along
                    // the normal. Scaled by the curves' size squared, so the residual is a
                    // length like the others.
                    Some(q) => {
                        let (na, nb) = (end_normal(a, q), end_normal(b, q));
                        push(norm_cross(na, nb));
                        let s = 0.5 * (extent(a) + extent(b));
                        let n = na / na.length().max(1e-12);
                        push((end_curvature(a, q) - end_curvature(b, q)).dot(n) * s * s);
                    }
                    None => {
                        push(0.0);
                        push(0.0);
                    }
                },
                RotatedPoint { seed, inst, k0, k1, k } => {
                    let (c, _) = line(k0);
                    let (u, w) = (dir(k0), dir(k1));
                    let step = u.cross(w).atan2(u.dot(w));
                    let q = crate::curve::rotate_about(p(seed), c, step * f64::from(k));
                    let r = p(inst);
                    push(r.x - q.x);
                    push(r.y - q.y);
                }
            }
        }
        // Arcs keep both endpoints on the same radius; an ellipse keeps its second axis
        // square to its first, and a partial ellipse keeps its ends on the curve.
        for e in &self.entities {
            match e.geom {
                Geom::Arc { c, a, b } => {
                    out.push(p(a).distance(p(c)) - p(b).distance(p(c)));
                    owner.push(usize::MAX);
                }
                Geom::Ellipse { c, axis1, axis2 } | Geom::EllipseArc { c, axis1, axis2, .. } => {
                    let u = p(axis1) - p(c);
                    out.push(u.dot(p(axis2) - p(c)) / u.length().max(1e-12));
                    owner.push(usize::MAX);
                    if let Geom::EllipseArc { a, b, .. } = e.geom {
                        let el = Ellipse2::from_points(p(c), p(axis1), p(axis2));
                        for q in [a, b] {
                            out.push(el.residual(p(q)));
                            owner.push(usize::MAX);
                        }
                    }
                }
                Geom::Line { .. }
                | Geom::Circle { .. }
                | Geom::Spline { .. }
                | Geom::ControlSpline { .. }
                | Geom::Text { .. } => {}
            }
        }
    }

    /// An end point two entities share, if any. It depends only on the entities, so it
    /// never changes between iterations.
    fn shared_end(&self, e: usize, f: usize) -> Option<PointId> {
        let (x, y) = (self.entities[e].ends()?, self.entities[f].ends()?);
        x.into_iter().find(|p| y.contains(p))
    }

    /// The signed offset of `entity` from `base` (see [`Constraint::Offset`]).
    fn offset_of(
        &self,
        p: &dyn Fn(PointId) -> Vec2,
        radius: &dyn Fn(usize) -> f64,
        base: usize,
        entity: usize,
    ) -> f64 {
        match (&self.entities[base].geom, &self.entities[entity].geom) {
            (&Geom::Line { a, b }, &Geom::Line { a: ea, .. }) => {
                let d = p(b) - p(a);
                d.cross(p(ea) - p(a)) / d.length().max(1e-12)
            }
            (Geom::Line { .. }, _) | (_, Geom::Line { .. }) => 0.0,
            _ => radius(entity) - radius(base),
        }
    }

    /// The residuals that hold `entity` at offset `value` from `base`. Their number
    /// depends only on the entities, so it never changes between iterations.
    fn offset_residuals(
        &self,
        p: &dyn Fn(PointId) -> Vec2,
        radius: &dyn Fn(usize) -> f64,
        base: usize,
        entity: usize,
        value: f64,
        push: &mut dyn FnMut(f64),
    ) {
        match (&self.entities[base].geom, &self.entities[entity].geom) {
            (&Geom::Line { a, b }, &Geom::Line { a: ea, b: eb }) => {
                let (pa, d) = (p(a), p(b) - p(a));
                let len = d.length().max(1e-12);
                push(d.cross(p(ea) - pa) / len - value);
                push(d.cross(p(eb) - pa) / len - value);
            }
            (Geom::Line { .. }, _) | (_, Geom::Line { .. }) => push(0.0),
            (bg, eg) => {
                let (bc, ec) = (center_point(bg), center_point(eg));
                if bc != ec {
                    let (cb, ce) = (p(bc), p(ec));
                    push(ce.x - cb.x);
                    push(ce.y - cb.y);
                }
                push(radius(entity) - radius(base) - value);
            }
        }
    }

    fn jacobian(&self, l: &Layout, x: &[f64], m: usize) -> Vec<f64> {
        let n = l.n;
        let mut jac = vec![0.0; m * n];
        let mut xp = x.to_vec();
        let (mut rp, mut rm, mut ow) = (Vec::new(), Vec::new(), Vec::new());
        for j in 0..n {
            let h = 1e-7 * x[j].abs().max(1.0);
            xp[j] = x[j] + h;
            self.residuals(l, &xp, &mut rp, &mut ow);
            xp[j] = x[j] - h;
            self.residuals(l, &xp, &mut rm, &mut ow);
            xp[j] = x[j];
            for i in 0..m {
                jac[i * n + j] = (rp[i] - rm[i]) / (2.0 * h);
            }
        }
        jac
    }

    /// Solves the sketch in place.
    pub fn solve(&mut self) -> SolveResult {
        let l = self.layout();
        let mut x = self.gather(&l);
        let (mut r, mut owner) = (Vec::new(), Vec::new());
        self.residuals(&l, &x, &mut r, &mut owner);
        let m = r.len();
        let n = l.n;
        let cost = |r: &[f64]| r.iter().map(|v| v * v).sum::<f64>();
        let max_abs = |r: &[f64]| r.iter().fold(0.0f64, |a, v| a.max(v.abs()));

        let mut c0 = cost(&r);
        let mut mu = 1e-9;
        let mut iters = 0;
        let mut r_new = Vec::new();
        let mut ow = Vec::new();
        while iters < MAX_ITERS && max_abs(&r) > TOL && m > 0 {
            iters += 1;
            let jac = self.jacobian(&l, &x, m);
            // A = J J^T + mu I
            let mut a = vec![0.0; m * m];
            for i in 0..m {
                for k in i..m {
                    let mut s = 0.0;
                    for j in 0..n {
                        s += jac[i * n + j] * jac[k * n + j];
                    }
                    a[i * m + k] = s;
                    a[k * m + i] = s;
                }
                a[i * m + i] += mu;
            }
            let Some(y) = solve_dense(&mut a, &r, m) else {
                mu *= 10.0;
                continue;
            };
            let mut xn = x.clone();
            for j in 0..n {
                let mut s = 0.0;
                for i in 0..m {
                    s += jac[i * n + j] * y[i];
                }
                xn[j] -= s;
            }
            self.residuals(&l, &xn, &mut r_new, &mut ow);
            let c1 = cost(&r_new);
            if c1 < c0 {
                x = xn;
                std::mem::swap(&mut r, &mut r_new);
                c0 = c1;
                mu = (mu * 0.1).max(1e-12);
            } else {
                mu *= 10.0;
                if mu > 1e10 {
                    break;
                }
            }
        }

        let converged = max_abs(&r) <= 1e-7;
        let jac = self.jacobian(&l, &x, m);
        let rank = matrix_rank(&jac, m, n);
        let mut unsatisfied: Vec<usize> = r
            .iter()
            .zip(&owner)
            .filter(|(v, &o)| v.abs() > 1e-7 && o != usize::MAX)
            .map(|(_, &o)| o)
            .collect();
        unsatisfied.dedup();
        self.scatter(&l, &x);
        for (ci, skipped) in l.skip.iter().enumerate() {
            if *skipped {
                self.refresh_reference(ci);
            }
        }
        SolveResult {
            solved: true,
            converged,
            iterations: iters,
            max_residual: max_abs(&r),
            dof: n.saturating_sub(rank),
            unsatisfied,
        }
    }

    /// Moves a point toward `target` while keeping constraints satisfied.
    /// The sketch is left unchanged if no valid configuration is found.
    pub fn drag_point(&mut self, p: PointId, target: Vec2) -> SolveResult {
        let backup = self.clone();
        self.points[p].x = target.x;
        self.points[p].y = target.y;
        let ci = self.add_constraint(Constraint::Fix { p, x: target.x, y: target.y });
        let res = self.solve();
        self.constraints.remove(ci);
        if res.converged {
            return self.solve();
        }
        // The target is unreachable; settle for the nearest valid configuration.
        let mut res = self.solve();
        if !res.converged {
            *self = backup;
            res = self.solve();
        }
        res
    }
}

fn center_point(g: &Geom) -> PointId {
    match *g {
        Geom::Circle { c, .. }
        | Geom::Arc { c, .. }
        | Geom::Ellipse { c, .. }
        | Geom::EllipseArc { c, .. } => c,
        Geom::Line { a, .. } => a,
        Geom::Spline { ref pts, .. } | Geom::ControlSpline { ref pts } => pts.first().copied().unwrap_or(0),
        Geom::Text { at, .. } => at,
    }
}

/// Solves `a x = b` with partial pivoting. `a` is overwritten.
fn solve_dense(a: &mut [f64], b: &[f64], n: usize) -> Option<Vec<f64>> {
    let mut x = b.to_vec();
    for col in 0..n {
        let piv = (col..n).max_by(|&i, &j| a[i * n + col].abs().total_cmp(&a[j * n + col].abs()))?;
        if a[piv * n + col].abs() < 1e-300 {
            return None;
        }
        if piv != col {
            for k in 0..n {
                a.swap(piv * n + k, col * n + k);
            }
            x.swap(piv, col);
        }
        let d = a[col * n + col];
        for i in col + 1..n {
            let f = a[i * n + col] / d;
            if f != 0.0 {
                for k in col..n {
                    a[i * n + k] -= f * a[col * n + k];
                }
                x[i] -= f * x[col];
            }
        }
    }
    for i in (0..n).rev() {
        let mut s = x[i];
        for k in i + 1..n {
            s -= a[i * n + k] * x[k];
        }
        x[i] = s / a[i * n + i];
    }
    Some(x)
}

/// Numerical rank by Gaussian elimination with full pivoting.
fn matrix_rank(jac: &[f64], m: usize, n: usize) -> usize {
    let mut a = jac.to_vec();
    let scale = a.iter().fold(0.0f64, |s, v| s.max(v.abs())).max(1.0);
    let tol = 1e-8 * scale;
    let mut rows: Vec<usize> = (0..m).collect();
    let mut rank = 0;
    let mut used_cols = vec![false; n];
    for _ in 0..m.min(n) {
        // Find the largest remaining pivot.
        let mut best = (0.0, 0, 0);
        for (ri, &r) in rows.iter().enumerate() {
            for c in 0..n {
                if !used_cols[c] && a[r * n + c].abs() > best.0 {
                    best = (a[r * n + c].abs(), ri, c);
                }
            }
        }
        if best.0 <= tol {
            break;
        }
        let (_, ri, c) = best;
        let pr = rows.swap_remove(ri);
        used_cols[c] = true;
        rank += 1;
        let pv = a[pr * n + c];
        for &r in &rows {
            let f = a[r * n + c] / pv;
            if f != 0.0 {
                for k in 0..n {
                    a[r * n + k] -= f * a[pr * n + k];
                }
            }
        }
    }
    rank
}
