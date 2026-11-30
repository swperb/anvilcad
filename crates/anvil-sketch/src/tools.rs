//! Sketch editing tools that cut and join curves: sketch fillet and chamfer, trim,
//! corner trim, extend, split and join, and the construction toggle.
//!
//! The behaviour follows `docs/re/sketch-tools.md`. Where that specification records an
//! AnvilCAD decision (what happens to a constrained corner, to relations on a trimmed
//! entity, to a split point) the code says so next to it. Every tool either finishes its
//! edit or returns an error and leaves the sketch exactly as it was.

use crate::curve::{intersect_unbounded, Curve2};
use crate::intersect::{self as isect, Path2};
use crate::sketch::{Constraint, EntityId, Geom, PointId, Renumbering, Sketch, SketchError, ORIGIN};
use anvil_kernel::Vec2;
use std::f64::consts::{PI, TAU};

/// Lengths below this are treated as zero.
const EPS: f64 = 1e-9;

/// Options of the Sketch Fillet tool (sketch-tools.md, "Sketch Fillet").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilletOptions {
    pub radius: f64,
    /// "Keep constrained corners": a corner that carries relations or dimensions stays as
    /// a virtual sharp, held on both curves.
    pub keep_constrained_corners: bool,
    /// "Dimension each fillet": every fillet gets its own radius dimension. When off, the
    /// first fillet of a run is dimensioned and the others are made `Equal` to it.
    pub dimension_each: bool,
}

impl Default for FilletOptions {
    fn default() -> Self {
        FilletOptions { radius: 5.0, keep_constrained_corners: true, dimension_each: false }
    }
}

/// What a fillet or chamfer run added.
#[derive(Clone, Debug, PartialEq)]
pub struct CornerResult {
    /// The new fillet arcs or chamfer lines, one per corner, after renumbering.
    pub entities: Vec<EntityId>,
    /// Corners kept as virtual sharps, after renumbering.
    pub virtual_sharps: Vec<PointId>,
    /// Corners that were not kept were removed; this says how indices moved.
    pub renumbering: Renumbering,
}

/// The three kinds of sketch chamfer (sketch-tools.md, "Sketch Chamfer").
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChamferKind {
    /// "Distance-distance": along the first line, then along the second.
    Distances(f64, f64),
    /// "Distance-distance" with "Equal distance".
    Equal(f64),
    /// "Angle-distance": the distance along the first line, and the angle at that end of
    /// the chamfer between the first line (pointing back to the corner) and the chamfer.
    AngleDistance { distance: f64, degrees: f64 },
}

/// Options of the Trim tool (sketch-tools.md, "Trim Entities").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrimOptions {
    /// "Keep trimmed entities as construction geometry".
    pub keep_as_construction: bool,
    /// "Ignore trimming of construction geometry".
    pub ignore_construction: bool,
}

/// What a trim did.
#[derive(Clone, Debug, PartialEq)]
pub struct TrimResult {
    /// The pieces of the trimmed entity that remain, after renumbering. Empty if it was
    /// deleted.
    pub kept: Vec<EntityId>,
    /// Trimmed-off pieces kept as construction geometry, after renumbering.
    pub construction: Vec<EntityId>,
    pub renumbering: Renumbering,
}

/// One place a cutting entity crosses the entity being trimmed.
#[derive(Clone, Copy, Debug)]
struct Cut {
    t: f64,
    at: Vec2,
    by: EntityId,
    /// An end point of the cutting entity at the crossing, shared instead of a new point.
    shared: Option<PointId>,
}

fn ends_of(g: &Geom) -> Option<(PointId, PointId)> {
    match *g {
        Geom::Line { a, b } | Geom::Arc { a, b, .. } | Geom::EllipseArc { a, b, .. } => Some((a, b)),
        Geom::Spline { ref pts, .. } | Geom::ControlSpline { ref pts } => Some((*pts.first()?, *pts.last()?)),
        Geom::Circle { .. } | Geom::Ellipse { .. } | Geom::Text { .. } => None,
    }
}

fn set_end(g: &mut Geom, old: PointId, new: PointId) {
    match g {
        Geom::Line { a, b } | Geom::Arc { a, b, .. } | Geom::EllipseArc { a, b, .. } => {
            if *a == old {
                *a = new;
            } else if *b == old {
                *b = new;
            }
        }
        Geom::Spline { pts, .. } | Geom::ControlSpline { pts } => {
            if pts.first() == Some(&old) {
                pts[0] = new;
            } else if let Some(last) = pts.last_mut().filter(|p| **p == old) {
                *last = new;
            }
        }
        Geom::Circle { .. } | Geom::Ellipse { .. } | Geom::Text { .. } => {}
    }
}

/// The part of curve `g` from `a` to `b`: an arc of a circle or arc, a partial ellipse of
/// a whole or partial ellipse (sharing its centre and axis points), otherwise a line.
/// Trim, Extend and Split never pass a spline (see [`Sketch::path_of`]).
fn part_of(g: &Geom, a: PointId, b: PointId) -> Geom {
    match *g {
        Geom::Circle { c, .. } | Geom::Arc { c, .. } => Geom::Arc { c, a, b },
        Geom::Ellipse { c, axis1, axis2 } | Geom::EllipseArc { c, axis1, axis2, .. } => {
            Geom::EllipseArc { c, axis1, axis2, a, b }
        }
        _ => Geom::Line { a, b },
    }
}

impl Sketch {
    pub(crate) fn check_entities(&self, ids: &[EntityId]) -> Result<(), SketchError> {
        if ids.iter().all(|&e| e < self.entities.len()) {
            Ok(())
        } else {
            Err(SketchError::Missing)
        }
    }

    pub(crate) fn check_points(&self, ids: &[PointId]) -> Result<(), SketchError> {
        if ids.iter().all(|&p| p < self.points.len()) {
            Ok(())
        } else {
            Err(SketchError::Missing)
        }
    }

    pub(crate) fn curve_of(&self, e: EntityId) -> Result<Curve2, SketchError> {
        match self.entities.get(e) {
            None => Err(SketchError::Missing),
            // sketch-entities.md, "Ellipses", "Editing tools".
            Some(en) if en.is_ellipse() => {
                Err(SketchError::Unsupported("this tool does not work on ellipses yet"))
            }
            // sketch-entities.md, "Splines", "Editing tools".
            Some(en) if en.is_spline() => {
                Err(SketchError::Unsupported("this tool does not work on splines yet"))
            }
            Some(en) if en.is_text() => Err(SketchError::Unsupported("this tool does not work on text")),
            Some(_) => Curve2::of(self, e).ok_or(SketchError::Missing),
        }
    }

    /// The curve of entity `e` for Trim, Extend and Split, which work on lines, arcs,
    /// circles and whole or partial ellipses (sketch-entities.md, "Editing tools (#214)").
    pub(crate) fn path_of(&self, e: EntityId) -> Result<Path2, SketchError> {
        match self.entities.get(e) {
            None => Err(SketchError::Missing),
            Some(en) if en.is_spline() => {
                Err(SketchError::Unsupported("this tool does not work on splines yet"))
            }
            Some(en) if en.is_text() => Err(SketchError::Unsupported("this tool does not work on text")),
            Some(_) => Path2::of(self, e).ok_or(SketchError::Degenerate),
        }
    }

    /// The relation that holds point `p` on entity `e`: on its infinite line or full
    /// circle.
    pub(crate) fn on_curve(&self, p: PointId, e: EntityId) -> Constraint {
        if self.entities[e].is_line() {
            Constraint::PointOnLine { p, line: e }
        } else {
            Constraint::PointOnCircle { p, entity: e }
        }
    }

    /// Sets or clears the construction flag of entities (sketch-tools.md, "Construction
    /// Geometry").
    pub fn set_construction(&mut self, ids: &[EntityId], on: bool) -> Result<(), SketchError> {
        self.check_entities(ids)?;
        for &e in ids {
            self.entities[e].construction = on;
        }
        Ok(())
    }

    /// The Construction Geometry command: makes the entities construction geometry, or
    /// ordinary geometry if they all were construction already. Returns the new state.
    pub fn toggle_construction(&mut self, ids: &[EntityId]) -> Result<bool, SketchError> {
        self.check_entities(ids)?;
        let on = !ids.iter().all(|&e| self.entities[e].construction);
        self.set_construction(ids, on)?;
        Ok(on)
    }

    /// The two curves that meet at corner `x`. Construction curves are left out when two
    /// ordinary curves meet there, so a centre rectangle's diagonals do not get in the way.
    fn corner_pair(&self, x: PointId) -> Result<(EntityId, EntityId), SketchError> {
        self.check_points(&[x])?;
        let all = self.entities_ending_at(x);
        let solid: Vec<EntityId> = all.iter().copied().filter(|&e| !self.entities[e].construction).collect();
        match (solid.as_slice(), all.as_slice()) {
            ([a, b], _) | (_, [a, b]) => Ok((*a, *b)),
            _ => Err(SketchError::Unsupported("pick a corner where exactly two curves meet")),
        }
    }

    /// Unit direction from corner `x` into entity `e` along it.
    fn direction_into(&self, e: EntityId, x: PointId) -> Option<Vec2> {
        self.leaving_direction(e, x).map(|t| -t)
    }

    /// True if the corner carries something a fillet would otherwise lose: a relation or
    /// dimension, or another curve.
    fn corner_is_constrained(&self, x: PointId, pair: (EntityId, EntityId)) -> bool {
        self.point_is_constrained(x) || self.entities_using(x).iter().any(|&e| e != pair.0 && e != pair.1)
    }

    /// The fillet circle of radius `r` tangent to entities `e1` and `e2` near their shared
    /// corner `x`: (centre, tangent point on `e1`, tangent point on `e2`).
    ///
    /// The centre lies `r` from each curve, on the offset lines (±r) and offset circles
    /// (R ± r); of those crossings, the fillet is the one inside the angle between the
    /// curves at the corner whose tangent points lie on both entities, nearest the corner
    /// (sketch-tools.md, "Geometry", Inferred).
    fn fillet_circle(
        &self,
        e1: EntityId,
        e2: EntityId,
        x: PointId,
        r: f64,
    ) -> Result<(Vec2, Vec2, Vec2), SketchError> {
        let (c1, c2) = (self.curve_of(e1)?, self.curve_of(e2)?);
        let corner = self.pos(x);
        let (t1, t2) = match (self.direction_into(e1, x), self.direction_into(e2, x)) {
            (Some(a), Some(b)) => (a, b),
            _ => return Err(SketchError::Unsupported("a fillet joins two lines or arcs")),
        };
        if t1.cross(t2).abs() < 1e-9 {
            // Already tangent, or folded back on each other.
            return Err(SketchError::Unsupported("the curves are tangent or parallel at that corner"));
        }
        let bis = (t1 + t2).normalized();
        let offsets = |c: &Curve2| -> Vec<Curve2> {
            match *c {
                Curve2::Line { a, b } => {
                    let n = (b - a).normalized().perp() * r;
                    vec![Curve2::Line { a: a + n, b: b + n }, Curve2::Line { a: a - n, b: b - n }]
                }
                Curve2::Circle { c, r: rr } | Curve2::Arc { c, r: rr, .. } => {
                    let mut v = vec![Curve2::Circle { c, r: rr + r }];
                    if rr - r > EPS {
                        v.push(Curve2::Circle { c, r: rr - r });
                    }
                    v
                }
            }
        };
        let foot = |c: &Curve2, p: Vec2| -> Vec2 {
            match *c {
                Curve2::Line { a, b } => {
                    let d = (b - a).normalized();
                    a + d * (p - a).dot(d)
                }
                Curve2::Circle { c, r } | Curve2::Arc { c, r, .. } => c + (p - c).normalized() * r,
            }
        };
        let scale = corner.length().max(r).max(1.0);
        let tol = 1e-9 * scale;
        let mut best: Option<(f64, (Vec2, Vec2, Vec2))> = None;
        for o1 in offsets(&c1) {
            for o2 in offsets(&c2) {
                for c in intersect_unbounded(&o1, &o2) {
                    if (c - corner).dot(bis) <= 0.0 {
                        continue;
                    }
                    let (p1, p2) = (foot(&c1, c), foot(&c2, c));
                    if !c1.contains(p1, tol) || !c2.contains(p2, tol) {
                        continue;
                    }
                    let cost = p1.distance(corner) + p2.distance(corner);
                    if best.is_none_or(|(b, _)| cost < b) {
                        best = Some((cost, (c, p1, p2)));
                    }
                }
            }
        }
        let (_, (c, p1, p2)) = best.ok_or(SketchError::TooLarge)?;
        // A tangent point at the far end would shrink that curve away.
        for (e, p) in [(e1, p1), (e2, p2)] {
            if let Some((a, b)) = ends_of(&self.entities[e].geom) {
                let far = if a == x { b } else { a };
                if self.pos(far).distance(p) <= 1e-7 * scale {
                    return Err(SketchError::TooLarge);
                }
            }
        }
        Ok((c, p1, p2))
    }

    /// Sketch Fillet at one corner. See [`Sketch::fillet_corners`].
    pub fn fillet_corner(
        &mut self,
        corner: PointId,
        opts: FilletOptions,
    ) -> Result<CornerResult, SketchError> {
        self.fillet_corners(&[corner], opts, None)
    }

    /// Sketch Fillet at each corner (a point where two lines or arcs end), with radius
    /// `opts.radius` (sketch-tools.md, "Sketch Fillet"). Each corner gets an arc tangent
    /// to both curves, which are cut back to the tangent points and share their new end
    /// points with the arc.
    ///
    /// The first fillet gets a `Radius` dimension, and later ones `Equal` to it, unless
    /// `dimension_each` is set; `equal_to` continues an earlier run instead. A corner with
    /// relations, dimensions or other curves on it is kept as a virtual sharp held on both
    /// curves (the same `PointId`, so nothing on it is lost) when
    /// `keep_constrained_corners` is set; otherwise the corner point and whatever was on
    /// it go. If any corner cannot be filleted the sketch is left unchanged.
    pub fn fillet_corners(
        &mut self,
        corners: &[PointId],
        opts: FilletOptions,
        equal_to: Option<EntityId>,
    ) -> Result<CornerResult, SketchError> {
        if !opts.radius.is_finite() || opts.radius <= EPS {
            return Err(SketchError::Degenerate);
        }
        self.check_points(corners)?;
        if let Some(e) = equal_to {
            self.check_entities(&[e])?;
        }
        let backup = self.clone();
        let r = self.fillet_run(corners, opts, equal_to);
        if r.is_err() {
            *self = backup;
        }
        r
    }

    fn fillet_run(
        &mut self,
        corners: &[PointId],
        opts: FilletOptions,
        mut first: Option<EntityId>,
    ) -> Result<CornerResult, SketchError> {
        let mut arcs = Vec::new();
        let mut kept = Vec::new();
        let mut doomed = Vec::new();
        for &x in corners {
            let (e1, e2) = self.corner_pair(x)?;
            let (c, p1, p2) = self.fillet_circle(e1, e2, x, opts.radius)?;
            let constrained = self.corner_is_constrained(x, (e1, e2));
            let (t1, t2, pc) = (self.add_point(p1), self.add_point(p2), self.add_point(c));
            set_end(&mut self.entities[e1].geom, x, t1);
            set_end(&mut self.entities[e2].geom, x, t2);
            let arc = if (p1 - c).cross(p2 - c) > 0.0 {
                self.add_arc(pc, t1, t2)
            } else {
                self.add_arc(pc, t2, t1)
            };
            for e in [e1, e2] {
                let rel = if self.entities[e].is_line() {
                    Constraint::Tangent { line: e, entity: arc }
                } else {
                    Constraint::TangentCircles { a: e, b: arc, inside: self.circles_inside(e, arc) }
                };
                self.add_constraint(rel);
            }
            match first {
                Some(f) if !opts.dimension_each => {
                    self.add_constraint(Constraint::Equal { a: f, b: arc });
                }
                _ => {
                    self.add_constraint(Constraint::Radius { entity: arc, value: opts.radius });
                    first = first.or(Some(arc));
                }
            }
            if constrained && opts.keep_constrained_corners {
                // The virtual sharp (sketch-tools.md, "The corner point and its
                // dimensions", Decision).
                let (a, b) = (self.on_curve(x, e1), self.on_curve(x, e2));
                self.add_constraint(a);
                self.add_constraint(b);
                kept.push(x);
            } else {
                doomed.push(x);
            }
            arcs.push(arc);
        }
        let ren = self.remove_points(&doomed);
        Ok(CornerResult {
            entities: arcs,
            virtual_sharps: kept.iter().filter_map(|&p| ren.point(p)).collect(),
            renumbering: ren,
        })
    }

    /// Sketch Fillet between two curves that need not touch: both are first extended or
    /// cut back to their virtual corner (the parts picked are kept), then that corner is
    /// filleted.
    pub fn fillet_entities(
        &mut self,
        e1: EntityId,
        pick1: Vec2,
        e2: EntityId,
        pick2: Vec2,
        opts: FilletOptions,
        equal_to: Option<EntityId>,
    ) -> Result<CornerResult, SketchError> {
        let backup = self.clone();
        let r = self.trim_corner(e1, pick1, e2, pick2).and_then(|(x, ren)| {
            let eq = equal_to.and_then(|e| ren.entity(e));
            let f = self.fillet_corners(&[x], opts, eq)?;
            Ok(CornerResult { renumbering: ren.then(f.renumbering.clone()), ..f })
        });
        if r.is_err() {
            *self = backup;
        }
        r
    }

    /// Sketch Chamfer at a corner where two lines meet (sketch-tools.md, "Sketch
    /// Chamfer"). `first` names the line "Distance 1" (and the angle) is measured on; by
    /// default the line with the lower index. The corner is kept as a virtual sharp, with
    /// the chamfer's distances (and angle) as dimensions measured from it, when it is
    /// constrained and `keep_constrained_corner` is set; otherwise it is removed and the
    /// chamfer has no dimensions.
    pub fn chamfer_corner(
        &mut self,
        corner: PointId,
        first: Option<EntityId>,
        kind: ChamferKind,
        keep_constrained_corner: bool,
    ) -> Result<CornerResult, SketchError> {
        let (mut e1, mut e2) = self.corner_pair(corner)?;
        if !self.entities[e1].is_line() || !self.entities[e2].is_line() {
            return Err(SketchError::Unsupported("a sketch chamfer joins two lines"));
        }
        if e1 > e2 {
            std::mem::swap(&mut e1, &mut e2);
        }
        if first == Some(e2) {
            std::mem::swap(&mut e1, &mut e2);
        }
        let x = self.pos(corner);
        let far = |e: EntityId| match self.entities[e].geom {
            Geom::Line { a, b } => self.pos(if a == corner { b } else { a }),
            _ => x,
        };
        let (f1, f2) = (far(e1), far(e2));
        let (u1, u2) = ((f1 - x).normalized(), (f2 - x).normalized());
        let theta = u1.dot(u2).clamp(-1.0, 1.0).acos();
        if theta < 1e-9 || PI - theta < 1e-9 {
            return Err(SketchError::Unsupported("the lines are parallel at that corner"));
        }
        let (d1, d2) = match kind {
            ChamferKind::Distances(a, b) => (a, b),
            ChamferKind::Equal(d) => (d, d),
            ChamferKind::AngleDistance { distance, degrees } => {
                let alpha = degrees.to_radians();
                let opposite = PI - alpha - theta;
                if !(alpha > 0.0 && opposite > 1e-9) {
                    return Err(SketchError::Degenerate);
                }
                (distance, distance * alpha.sin() / opposite.sin())
            }
        };
        if !(d1.is_finite() && d2.is_finite()) || d1 <= EPS || d2 <= EPS {
            return Err(SketchError::Degenerate);
        }
        let scale = x.length().max(1.0);
        if d1 >= f1.distance(x) - 1e-9 * scale || d2 >= f2.distance(x) - 1e-9 * scale {
            return Err(SketchError::TooLarge);
        }
        let constrained = self.corner_is_constrained(corner, (e1, e2));
        let (p1, p2) = (self.add_point(x + u1 * d1), self.add_point(x + u2 * d2));
        set_end(&mut self.entities[e1].geom, corner, p1);
        set_end(&mut self.entities[e2].geom, corner, p2);
        let chamfer = self.add_line(p1, p2);
        let mut kept = Vec::new();
        let mut doomed = Vec::new();
        if constrained && keep_constrained_corner {
            let (a, b) = (self.on_curve(corner, e1), self.on_curve(corner, e2));
            self.add_constraint(a);
            self.add_constraint(b);
            match kind {
                // The specification asks for one distance and an Equal between the two;
                // AnvilCAD has no Equal between point distances, so both get the value.
                ChamferKind::Distances(..) | ChamferKind::Equal(_) => {
                    self.add_constraint(Constraint::Distance { p: corner, q: p1, value: d1 });
                    self.add_constraint(Constraint::Distance { p: corner, q: p2, value: d2 });
                }
                ChamferKind::AngleDistance { distance, degrees } => {
                    self.add_constraint(Constraint::Distance { p: corner, q: p1, value: distance });
                    self.add_constraint(self.chamfer_angle(e1, p1, chamfer, degrees));
                }
            }
            kept.push(corner);
        } else {
            doomed.push(corner);
        }
        let ren = self.remove_points(&doomed);
        Ok(CornerResult {
            entities: vec![chamfer],
            virtual_sharps: kept.iter().filter_map(|&p| ren.point(p)).collect(),
            renumbering: ren,
        })
    }

    /// The angle-distance chamfer's angle: at `p1`, from line `first` pointing back
    /// towards the corner, to the chamfer line. The rays are chosen so that the stored
    /// counter-clockwise angle is the one the user gave.
    fn chamfer_angle(&self, first: EntityId, p1: PointId, chamfer: EntityId, degrees: f64) -> Constraint {
        // `first` now ends at p1; its ray towards the (virtual) corner runs away from its
        // other end.
        let flip_a = matches!(self.entities[first].geom, Geom::Line { a, .. } if a == p1);
        let c = Constraint::RayAngle { a: first, b: chamfer, flip_a, flip_b: false, degrees };
        match self.measure(&c) {
            Some(v) if (v - degrees).abs() < 1e-6 => c,
            _ => Constraint::RayAngle { a: chamfer, b: first, flip_a: false, flip_b: flip_a, degrees },
        }
    }

    /// Where other entities cross entity `e`, as parameters along it (see
    /// [`Path2::param`]), leaving out crossings at its own ends. Every kind of entity
    /// cuts, splines included.
    fn cuts_on(&self, e: EntityId) -> Result<Vec<Cut>, SketchError> {
        let ce = self.path_of(e)?;
        let ends = ce.ends();
        let mut out: Vec<Cut> = Vec::new();
        for f in 0..self.entities.len() {
            if f == e {
                continue;
            }
            let Some(cf) = Path2::of(self, f) else { continue };
            let tol = 1e-9 * ce.scale().max(cf.scale());
            for at in isect::intersect(&ce, &cf, tol) {
                if ends.is_some_and(|(a, b)| a.distance(at) <= tol || b.distance(at) <= tol) {
                    continue;
                }
                let shared = ends_of(&self.entities[f].geom)
                    .and_then(|(a, b)| [a, b].into_iter().find(|&p| self.pos(p).distance(at) <= tol));
                if out.iter().any(|c| c.at.distance(at) <= tol) {
                    continue;
                }
                out.push(Cut { t: ce.param(at), at, by: f, shared });
            }
        }
        out.sort_by(|a, b| a.t.total_cmp(&b.t));
        Ok(out)
    }

    /// A point for a cut: the cutting entity's own end point if the cut is there,
    /// otherwise a new point held on the cutting entity.
    fn cut_point(&mut self, cut: &Cut) -> PointId {
        match cut.shared {
            Some(p) => p,
            None => {
                let p = self.add_point(cut.at);
                let rel = self.on_curve(p, cut.by);
                self.add_constraint(rel);
                p
            }
        }
    }

    /// Relations of entity `e` that also make sense for a second piece cut from it
    /// (sketch-tools.md, "What happens to relations", Decision): horizontal, vertical,
    /// parallel and perpendicular for lines; concentric and equal radius for arcs.
    fn copy_piece_relations(&mut self, e: EntityId, piece: EntityId) {
        let line = self.entities[e].is_line();
        // Pieces of a partial ellipse share its centre and axis points, so they are the
        // same ellipse already; nothing needs copying.
        if self.entities[e].is_ellipse() {
            return;
        }
        let swap = |x: EntityId| if x == e { piece } else { x };
        let copies: Vec<Constraint> = self
            .constraints
            .iter()
            .filter_map(|c| {
                use Constraint::*;
                match *c {
                    Horizontal { line: l } if line && l == e => Some(Horizontal { line: piece }),
                    Vertical { line: l } if line && l == e => Some(Vertical { line: piece }),
                    Parallel { a, b } if line && (a == e || b == e) && a != b => {
                        Some(Parallel { a: swap(a), b: swap(b) })
                    }
                    Perpendicular { a, b } if line && (a == e || b == e) => {
                        Some(Perpendicular { a: swap(a), b: swap(b) })
                    }
                    Concentric { a, b } if !line && (a == e || b == e) => {
                        Some(Concentric { a: swap(a), b: swap(b) })
                    }
                    Equal { a, b } if !line && (a == e || b == e) => Some(Equal { a: swap(a), b: swap(b) }),
                    _ => None,
                }
            })
            .collect();
        for c in copies {
            self.add_constraint(c);
        }
    }

    /// Power trim (and Trim to closest) at `pick` on entity `e` (sketch-tools.md, "Trim
    /// Entities"): the part of `e` under the pick is cut back to the nearest crossings
    /// with other entities on either side. An entity crossed by nothing is deleted, and a
    /// circle needs two crossings to become an arc.
    ///
    /// The piece holding `e`'s first end point keeps `e`'s id and its relations. A cut end
    /// is held on the entity that cut it, or shares that entity's end point when the cut
    /// is there. When a middle part is cut out, the second piece is a new entity that
    /// copies the relations that still apply. Points left unused are removed with their
    /// relations, unless `keep_as_construction` keeps the removed parts as construction
    /// geometry.
    pub fn trim_at(&mut self, e: EntityId, pick: Vec2, opts: TrimOptions) -> Result<TrimResult, SketchError> {
        self.check_entities(&[e])?;
        if opts.ignore_construction && self.entities[e].construction {
            return Err(SketchError::Unsupported("construction geometry is not trimmed"));
        }
        let backup = self.clone();
        let r = self.trim_inner(e, pick, opts);
        if r.is_err() {
            *self = backup;
        }
        r
    }

    fn trim_inner(&mut self, e: EntityId, pick: Vec2, opts: TrimOptions) -> Result<TrimResult, SketchError> {
        let ce = self.path_of(e)?;
        let cuts = self.cuts_on(e)?;
        let construction = self.entities[e].construction;
        if cuts.is_empty() {
            if opts.keep_as_construction {
                self.entities[e].construction = true;
                let ren = Renumbering::identity(self);
                return Ok(TrimResult { kept: vec![], construction: vec![e], renumbering: ren });
            }
            let ren = self.delete_entities_renumbered(&[e]);
            return Ok(TrimResult { kept: vec![], construction: vec![], renumbering: ren });
        }
        let tp = ce.param(pick);
        let mut kept = vec![e];
        let mut cons = Vec::new();
        let mut loose = Vec::new();
        match self.entities[e].geom.clone() {
            closed @ (Geom::Circle { .. } | Geom::Ellipse { .. }) => {
                // A circle becomes an arc and a whole ellipse a partial one, running from
                // the cut after the pick round to the cut before it.
                if cuts.len() < 2 {
                    return Err(SketchError::NoIntersection);
                }
                let tp = tp.rem_euclid(TAU);
                let hi = cuts.iter().find(|k| k.t > tp).unwrap_or(&cuts[0]);
                let lo = cuts.iter().rev().find(|k| k.t < tp).unwrap_or(&cuts[cuts.len() - 1]);
                let (hi, lo) = (*hi, *lo);
                let (ph, pl) = (self.cut_point(&hi), self.cut_point(&lo));
                self.entities[e].geom = part_of(&closed, ph, pl);
                if opts.keep_as_construction {
                    let piece = self.add_entity(part_of(&closed, pl, ph));
                    self.entities[piece].construction = true;
                    cons.push(piece);
                }
            }
            g => {
                let Some((a, b)) = ends_of(&g) else { return Err(SketchError::Missing) };
                let lo = cuts.iter().rev().find(|k| k.t < tp).copied();
                let hi = cuts.iter().find(|k| k.t > tp).copied();
                let piece = |sk: &mut Sketch, p: PointId, q: PointId| sk.add_entity(part_of(&g, p, q));
                match (lo, hi) {
                    (None, None) => return Err(SketchError::NoIntersection),
                    (None, Some(h)) => {
                        let ph = self.cut_point(&h);
                        set_end(&mut self.entities[e].geom, a, ph);
                        if opts.keep_as_construction {
                            let k = piece(self, a, ph);
                            self.entities[k].construction = true;
                            cons.push(k);
                        } else {
                            loose.push(a);
                        }
                    }
                    (Some(l), None) => {
                        let pl = self.cut_point(&l);
                        set_end(&mut self.entities[e].geom, b, pl);
                        if opts.keep_as_construction {
                            let k = piece(self, pl, b);
                            self.entities[k].construction = true;
                            cons.push(k);
                        } else {
                            loose.push(b);
                        }
                    }
                    (Some(l), Some(h)) => {
                        let (pl, ph) = (self.cut_point(&l), self.cut_point(&h));
                        set_end(&mut self.entities[e].geom, b, pl);
                        let second = piece(self, ph, b);
                        self.entities[second].construction = construction;
                        self.copy_piece_relations(e, second);
                        kept.push(second);
                        if opts.keep_as_construction {
                            let k = piece(self, pl, ph);
                            self.entities[k].construction = true;
                            cons.push(k);
                        }
                    }
                }
            }
        }
        let first = self.drop_self_holds(&kept);
        // Old end points that nothing uses any more go, with their relations.
        loose.retain(|&p| p != ORIGIN && self.entities_using(p).is_empty());
        let ren = first.then(self.remove_points(&loose));
        Ok(TrimResult {
            kept: kept.iter().filter_map(|&k| ren.entity(k)).collect(),
            construction: cons.iter().filter_map(|&k| ren.entity(k)).collect(),
            renumbering: ren,
        })
    }

    /// Removes relations that hold an end point of one of `ids` on that same entity, which
    /// a trim leaves when it cuts an entity back to a point that was held on it (an end
    /// is on its own entity already). Returns how constraint indices moved.
    fn drop_self_holds(&mut self, ids: &[EntityId]) -> Renumbering {
        let ends: Vec<(EntityId, [PointId; 2])> =
            ids.iter().filter_map(|&e| Some((e, self.entities.get(e)?.ends()?))).collect();
        let mut ren = Renumbering::identity(self);
        ren.constraints = self.retain_constraints(|c| match *c {
            Constraint::PointOnLine { p, line: e } | Constraint::PointOnCircle { p, entity: e } => {
                !ends.iter().any(|&(f, [a, b])| f == e && (p == a || p == b))
            }
            _ => true,
        });
        ren
    }

    /// Trim away inside or outside (sketch-tools.md, "Trim Entities"): two boundary
    /// curves, counted as unlimited, and lines or arcs to trim, each of which must cross
    /// each boundary exactly once (or neither, and is then left alone). Inside removes the
    /// part between the boundaries; outside keeps only that part. Cut ends are held on the
    /// boundaries. The case where a curve crosses one boundary only is refused.
    pub fn trim_away(
        &mut self,
        bounds: [EntityId; 2],
        targets: &[EntityId],
        inside: bool,
    ) -> Result<TrimResult, SketchError> {
        self.check_entities(&bounds)?;
        self.check_entities(targets)?;
        let backup = self.clone();
        let r = self.trim_away_inner(bounds, targets, inside);
        if r.is_err() {
            *self = backup;
        }
        r
    }

    fn trim_away_inner(
        &mut self,
        bounds: [EntityId; 2],
        targets: &[EntityId],
        inside: bool,
    ) -> Result<TrimResult, SketchError> {
        let mut kept = Vec::new();
        let mut loose = Vec::new();
        for &e in targets {
            if bounds.contains(&e) {
                continue;
            }
            let ce = self.path_of(e)?;
            let Some((a, b)) = ends_of(&self.entities[e].geom) else {
                return Err(SketchError::Unsupported("only open curves are trimmed this way"));
            };
            let mut cuts = Vec::new();
            for by in bounds {
                let cb = Path2::of(self, by).ok_or(SketchError::Degenerate)?;
                let scale = ce.scale().max(cb.scale());
                let hits: Vec<Vec2> = isect::intersect_unbounded(&ce, &cb)
                    .into_iter()
                    .filter(|p| ce.contains(*p, 1e-9 * scale))
                    .collect();
                match hits.as_slice() {
                    [] => {}
                    [at] => {
                        let shared = ends_of(&self.entities[by].geom).and_then(|(p, q)| {
                            [p, q].into_iter().find(|&k| self.pos(k).distance(*at) <= 1e-9 * scale)
                        });
                        cuts.push(Cut { t: ce.param(*at), at: *at, by, shared });
                    }
                    _ => return Err(SketchError::Unsupported("each curve must cross each boundary once")),
                }
            }
            match cuts.len() {
                0 => continue,
                1 => return Err(SketchError::Unsupported("each curve must cross both boundaries")),
                _ => {}
            }
            cuts.sort_by(|x, y| x.t.total_cmp(&y.t));
            let (lo, hi) = (cuts[0], cuts[1]);
            let (pl, ph) = (self.cut_point(&lo), self.cut_point(&hi));
            if inside {
                set_end(&mut self.entities[e].geom, b, pl);
                let g = self.entities[e].geom.clone();
                let second = self.add_entity(part_of(&g, ph, b));
                self.entities[second].construction = self.entities[e].construction;
                self.copy_piece_relations(e, second);
                kept.extend([e, second]);
            } else {
                set_end(&mut self.entities[e].geom, a, pl);
                set_end(&mut self.entities[e].geom, b, ph);
                loose.extend([a, b]);
                kept.push(e);
            }
        }
        loose.retain(|&p| p != ORIGIN && self.entities_using(p).is_empty());
        let ren = self.remove_points(&loose);
        Ok(TrimResult {
            kept: kept.iter().filter_map(|&k| ren.entity(k)).collect(),
            construction: Vec::new(),
            renumbering: ren,
        })
    }

    /// Which end of open entity `e` a pick on the far side of `x` from it moves: the end
    /// beyond `x` as seen from the pick, so the picked part is kept.
    fn moving_end(&self, e: EntityId, pick: Vec2, x: Vec2) -> Result<PointId, SketchError> {
        let ce = self.path_of(e)?;
        let (a, b) = ends_of(&self.entities[e].geom)
            .ok_or(SketchError::Unsupported("circles and whole ellipses have no ends to move"))?;
        let (tp, tx) = (ce.param(pick), ce.param(x));
        let (_, hi) = ce.range();
        // Past an end, that end moves; otherwise the end on the far side of x from the pick.
        Ok(if tx <= 0.0 || (tx < hi && tp >= tx) { a } else { b })
    }

    /// A point that only `e` uses at its end `p`: `p` itself if nothing else uses it,
    /// otherwise a new point at the same place, put in `e`.
    fn own_end(&mut self, e: EntityId, p: PointId) -> PointId {
        if p != ORIGIN && self.entities_using(p) == [e] {
            return p;
        }
        let q = self.add_point(self.pos(p));
        set_end(&mut self.entities[e].geom, p, q);
        q
    }

    /// Corner trim (sketch-tools.md, "Trim Entities", Corner): extends or cuts back two
    /// lines or arcs until they meet, keeping the picked part of each. The two ends become
    /// one point, which is returned (after renumbering).
    pub fn trim_corner(
        &mut self,
        e1: EntityId,
        pick1: Vec2,
        e2: EntityId,
        pick2: Vec2,
    ) -> Result<(PointId, Renumbering), SketchError> {
        self.check_entities(&[e1, e2])?;
        if e1 == e2 {
            return Err(SketchError::Unsupported("pick two different curves"));
        }
        let (c1, c2) = (self.path_of(e1)?, self.path_of(e2)?);
        let x = isect::intersect_unbounded(&c1, &c2)
            .into_iter()
            .min_by(|p, q| {
                (p.distance(pick1) + p.distance(pick2)).total_cmp(&(q.distance(pick1) + q.distance(pick2)))
            })
            .ok_or(SketchError::NoIntersection)?;
        let (m1, m2) = (self.moving_end(e1, pick1, x)?, self.moving_end(e2, pick2, x)?);
        let backup = self.clone();
        let p1 = self.own_end(e1, m1);
        let p2 = self.own_end(e2, m2);
        for (e, p) in [(e1, p1), (e2, p2)] {
            self.points[p].x = x.x;
            self.points[p].y = x.y;
            if let Some((a, b)) = ends_of(&self.entities[e].geom) {
                if self.pos(a).distance(self.pos(b)) <= 1e-9 * x.length().max(1.0) {
                    *self = backup;
                    return Err(SketchError::Degenerate);
                }
            }
        }
        let ren = self.merge_points(p1, p2)?;
        let corner = ren.point(p1).or(ren.point(p2)).ok_or(SketchError::Missing)?;
        Ok((corner, ren))
    }

    /// Extend Entities (sketch-tools.md, "Extend Entities"): lengthens line, arc or
    /// partial ellipse `e` at the end nearer `pick` to the nearest entity in the way, of
    /// any kind. A partial ellipse extends along its ellipse (sketch-entities.md, "Editing
    /// tools (#214)"). The new end is held on that entity, or shares its end point. Returns
    /// the moved end point.
    pub fn extend(&mut self, e: EntityId, pick: Vec2) -> Result<(PointId, Renumbering), SketchError> {
        self.check_entities(&[e])?;
        if self.entities[e].is_spline() {
            return Err(SketchError::Unsupported("a spline cannot be extended"));
        }
        let ce = self.path_of(e)?;
        let (a, b) = ends_of(&self.entities[e].geom)
            .ok_or(SketchError::Unsupported("a circle or whole ellipse cannot be extended"))?;
        let (_, hi) = ce.range();
        let at_b = ce.param(pick) >= 0.5 * hi;
        let mut best: Option<(f64, Vec2, EntityId)> = None;
        for f in 0..self.entities.len() {
            if f == e {
                continue;
            }
            let Some(cf) = Path2::of(self, f) else { continue };
            let scale = ce.scale().max(cf.scale());
            for x in isect::intersect_unbounded(&ce, &cf) {
                if !cf.contains(x, 1e-9 * scale) {
                    continue;
                }
                // How far past the end the crossing lies, along the curve.
                let beyond = match ce {
                    Path2::Ellipse { el, start, sweep, .. } => {
                        let u = (el.param(x) - start).rem_euclid(TAU);
                        let d = if at_b { (u - sweep).rem_euclid(TAU) } else { (-u).rem_euclid(TAU) };
                        if d > TAU - sweep - 1e-12 {
                            -1.0
                        } else {
                            // Along the curve, near enough for choosing the nearest.
                            d * 0.5 * (el.r1 + el.r2)
                        }
                    }
                    Path2::Simple(Curve2::Line { a: pa, b: pb }) => {
                        let t = ce.param(x);
                        let len = pa.distance(pb);
                        if at_b {
                            (t - 1.0) * len
                        } else {
                            -t * len
                        }
                    }
                    Path2::Simple(Curve2::Arc { c, r, start, sweep }) => {
                        let ang = (x - c).angle();
                        let d = if at_b {
                            (ang - start - sweep).rem_euclid(TAU)
                        } else {
                            (start - ang).rem_euclid(TAU)
                        };
                        if d > TAU - sweep - 1e-12 {
                            -1.0
                        } else {
                            d * r
                        }
                    }
                    Path2::Simple(Curve2::Circle { .. }) | Path2::Spline(_) => -1.0,
                };
                if beyond > 1e-9 * scale && best.is_none_or(|(d, _, _)| beyond < d) {
                    best = Some((beyond, x, f));
                }
            }
        }
        let (_, x, by) = best.ok_or(SketchError::NoIntersection)?;
        let end = if at_b { b } else { a };
        let p = self.own_end(e, end);
        self.points[p].x = x.x;
        self.points[p].y = x.y;
        let scale = ce.scale().max(x.length());
        let shared = ends_of(&self.entities[by].geom)
            .and_then(|(fa, fb)| [fa, fb].into_iter().find(|&q| self.pos(q).distance(x) <= 1e-9 * scale));
        match shared {
            Some(q) => {
                let ren = self.merge_points(q, p)?;
                let at = ren.point(q).ok_or(SketchError::Missing)?;
                Ok((at, ren))
            }
            None => {
                let rel = self.on_curve(p, by);
                self.add_constraint(rel);
                Ok((p, Renumbering::identity(self)))
            }
        }
    }

    /// Split Entities (sketch-tools.md, "Split Entities"): splits line, arc or partial
    /// ellipse `e` at the point nearest `at` into two pieces sharing a new split point.
    /// Split lines stay `Collinear` and split arcs share their centre and stay `Coradial`,
    /// so deleting the split point can join them again ([`Sketch::join_at`]). Those
    /// relations stand in for copying the original's orientation relations to the second
    /// piece. The pieces of a partial ellipse share its centre and axis points, which keeps
    /// them on one ellipse without a relation (sketch-entities.md, "Editing tools (#214)").
    /// Returns the split point and the new piece.
    pub fn split_at(&mut self, e: EntityId, at: Vec2) -> Result<(PointId, EntityId), SketchError> {
        self.check_entities(&[e])?;
        let ce = self.path_of(e)?;
        if ce.is_closed() {
            return Err(SketchError::Unsupported("a circle or whole ellipse needs two split points"));
        }
        let (lo, hi) = ce.range();
        let t = ce.param(at);
        // Not at (or past) an end: the split point must leave both pieces a length.
        let q = ce.at(t);
        let tol = 1e-9 * ce.scale();
        let inside =
            t > lo && t < hi && ce.ends().is_some_and(|(a, b)| q.distance(a) > tol && q.distance(b) > tol);
        let g = self.entities[e].geom.clone();
        let (true, Some((_, b))) = (inside, ends_of(&g)) else { return Err(SketchError::Degenerate) };
        let construction = self.entities[e].construction;
        let p = self.add_point(q);
        set_end(&mut self.entities[e].geom, b, p);
        let piece = self.add_entity(part_of(&g, p, b));
        self.entities[piece].construction = construction;
        match g {
            Geom::Line { .. } => {
                self.add_constraint(Constraint::Collinear { a: e, b: piece });
            }
            Geom::Arc { .. } => {
                self.add_constraint(Constraint::Coradial { a: e, b: piece });
            }
            _ => {}
        }
        Ok((p, piece))
    }

    /// Splits circle `e` at the points nearest `p1` and `p2` into two coradial arcs. The
    /// circle's id goes to the arc from the first point counter-clockwise to the second.
    /// A whole ellipse splits the same way, into two partial ellipses (see
    /// [`Sketch::split_closed`]).
    pub fn split_circle(
        &mut self,
        e: EntityId,
        p1: Vec2,
        p2: Vec2,
    ) -> Result<(PointId, PointId, EntityId), SketchError> {
        self.split_closed(e, p1, p2)
    }

    /// Splits a circle or whole ellipse `e` at the points of it nearest `p1` and `p2`
    /// (sketch-tools.md, "Split Entities": a closed curve needs two split points). A circle
    /// becomes two coradial arcs; a whole ellipse two partial ellipses sharing its centre
    /// and axis points. The entity's id goes to the part from the first point
    /// counter-clockwise to the second. Returns both split points and the new piece.
    pub fn split_closed(
        &mut self,
        e: EntityId,
        p1: Vec2,
        p2: Vec2,
    ) -> Result<(PointId, PointId, EntityId), SketchError> {
        self.check_entities(&[e])?;
        let g = self.entities[e].geom.clone();
        let (q1, q2) = match g {
            Geom::Circle { c, r } => {
                let o = self.pos(c);
                let (u1, u2) = ((p1 - o).normalized(), (p2 - o).normalized());
                if u1.length() < 0.5 || u2.length() < 0.5 {
                    return Err(SketchError::Degenerate);
                }
                (o + u1 * r, o + u2 * r)
            }
            Geom::Ellipse { .. } => {
                let (el, _, _) = crate::ellipse::of(self, e).ok_or(SketchError::Degenerate)?;
                (el.at(el.nearest_param(p1, 0.0, TAU)), el.at(el.nearest_param(p2, 0.0, TAU)))
            }
            _ => return Err(SketchError::Unsupported("split an open curve with one point")),
        };
        if q1.distance(q2) <= 1e-9 * q1.length().max(1.0) {
            return Err(SketchError::Degenerate);
        }
        let (a, b) = (self.add_point(q1), self.add_point(q2));
        self.entities[e].geom = part_of(&g, a, b);
        let piece = self.add_entity(part_of(&g, b, a));
        self.entities[piece].construction = self.entities[e].construction;
        if matches!(g, Geom::Circle { .. }) {
            self.add_constraint(Constraint::Coradial { a: e, b: piece });
        }
        Ok((a, b, piece))
    }

    /// True if point `p` is a split point [`Sketch::join_at`] can remove.
    pub fn can_join_at(&self, p: PointId) -> bool {
        self.join_pair(p).is_some()
    }

    fn join_pair(&self, p: PointId) -> Option<(EntityId, EntityId)> {
        if p >= self.points.len() || self.entities_using(p).len() != 2 {
            return None;
        }
        let [e1, e2] = self.entities_ending_at(p)[..] else { return None };
        let (g1, g2) = (&self.entities[e1].geom, &self.entities[e2].geom);
        let related = self.constraints.iter().any(|c| {
            matches!(*c, Constraint::Collinear { a, b } | Constraint::Coradial { a, b }
                if (a == e1 && b == e2) || (a == e2 && b == e1))
        });
        let fits = match (g1, g2) {
            (&Geom::Line { a, b }, &Geom::Line { a: c, b: d }) => {
                // Collinear, running away from p in opposite directions.
                let at = self.pos(p);
                let u1 = self.pos(if a == p { b } else { a }) - at;
                let u2 = self.pos(if c == p { d } else { c }) - at;
                let scale = u1.length().max(u2.length()).max(1.0);
                u1.cross(u2).abs() <= 1e-9 * scale * scale && u1.dot(u2) < 0.0
            }
            (&Geom::Arc { c: c1, a: a1, .. }, &Geom::Arc { c: c2, a: a2, .. }) => {
                c1 == c2 && (a1 == p) != (a2 == p)
            }
            // Two pieces of one ellipse: the same centre and axis points, one starting and
            // the other ending at p.
            (
                &Geom::EllipseArc { c: c1, axis1: x1, axis2: y1, a: a1, .. },
                &Geom::EllipseArc { c: c2, axis1: x2, axis2: y2, a: a2, .. },
            ) => (c1, x1, y1) == (c2, x2, y2) && (a1 == p) != (a2 == p),
            _ => false,
        };
        (related || fits).then_some((e1, e2))
    }

    /// Deletes split point `p`, joining the two collinear lines, coradial arcs or pieces
    /// of one ellipse that meet there back into one (sketch-tools.md, "Split Entities",
    /// Decision). Two arcs whose other ends meet become a circle again, and two partial
    /// ellipses the whole ellipse. Returns the joined entity.
    pub fn join_at(&mut self, p: PointId) -> Result<(EntityId, Renumbering), SketchError> {
        let (e1, e2) = self
            .join_pair(p)
            .ok_or(SketchError::Unsupported("that point does not join two pieces of one curve"))?;
        let (keep, gone) = match (&self.entities[e1].geom, &self.entities[e2].geom) {
            // The arc that ends at p keeps its start and takes the other's end.
            (&Geom::Arc { b, .. }, Geom::Arc { .. })
            | (&Geom::EllipseArc { b, .. }, Geom::EllipseArc { .. })
                if b == p =>
            {
                (e1, e2)
            }
            (Geom::Arc { .. }, Geom::Arc { .. }) | (Geom::EllipseArc { .. }, Geom::EllipseArc { .. }) => {
                (e2, e1)
            }
            _ => (e1.min(e2), e1.max(e2)),
        };
        let other_end = |g: &Geom| ends_of(g).map(|(a, b)| if a == p { b } else { a });
        let far = other_end(&self.entities[gone].geom).ok_or(SketchError::Missing)?;
        set_end(&mut self.entities[keep].geom, p, far);
        match self.entities[keep].geom {
            Geom::Arc { c, a, b } if a == b => {
                let r = self.pos(a).distance(self.pos(c));
                self.entities[keep].geom = Geom::Circle { c, r };
            }
            // Two partial ellipses whose other ends meet are the whole ellipse again.
            Geom::EllipseArc { c, axis1, axis2, a, b } if a == b => {
                self.entities[keep].geom = Geom::Ellipse { c, axis1, axis2 };
            }
            _ => {}
        }
        // The split point goes with the second piece, which alone still uses it.
        let ren = self.delete_entities_renumbered(&[gone]);
        let joined = ren.entity(keep).ok_or(SketchError::Missing)?;
        Ok((joined, ren))
    }
}
