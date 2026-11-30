//! Mates: geometric relations between assembly components, and the solver that places
//! components to satisfy them.
//!
//! This follows the specification in `docs/re/assemblies-and-mates.md` (sections "Standard
//! mates", "Solving and status" and "AnvilCAD decisions"). A mate relates two entities, each on a
//! component or on the assembly itself: points, straight and circular edges, planar,
//! cylindrical and spherical faces, reference planes, axes and points, and origins.
//!
//! The solver works on rigid placements. Every component that is not fixed has six
//! unknowns: a translation and a small rotation about its own origin. Mates become
//! residual equations, and a damped least-squares (Levenberg-Marquardt) iteration drives
//! them to zero, re-linearising after each accepted step. The damping keeps under-defined
//! components close to where they were, as dragging a part expects. Components linked by
//! mates are solved together; separate groups are solved on their own.
//!
//! After solving, the null space of the Jacobian gives the motions the mates still allow:
//! a component's remaining degrees of freedom are the rank of that null space restricted
//! to its six unknowns. A mate whose residual is left above the tolerance conflicts with
//! the others.

use crate::measure::Shape;
use anvil_kernel::{Frame, Vec3};
use glam::DVec3;
use serde::{Deserialize, Serialize};

/// Positions closer than this (mm) count as the same.
pub const LINEAR_TOLERANCE: f64 = 1e-6;
/// Directions closer than this (radians) count as the same.
pub const ANGULAR_TOLERANCE: f64 = 1e-8;
/// Eigenvalues of JᵀJ below this fraction of the largest count as zero.
const NULL_RATIO: f64 = 1e-10;

/// What a mate makes true.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum MateKind {
    /// The entities touch: points meet, a point lies on a line or plane, planes coincide.
    Coincident,
    /// Axes are collinear, or centres lie on an axis or on each other.
    Concentric,
    /// Directions are parallel.
    Parallel,
    /// Directions are at right angles.
    Perpendicular,
    /// A plane or cylinder touches a cylinder or sphere.
    Tangent,
    /// The entities are this far apart (mm). `flip` puts the second on the other side of
    /// the first, where a side applies.
    Distance { value: f64, flip: bool },
    /// The directions are at this angle (degrees).
    Angle { degrees: f64 },
    /// The second component keeps its placement relative to the first.
    Lock { relative: Frame },
}

impl MateKind {
    pub fn label(&self) -> &'static str {
        match self {
            MateKind::Coincident => "Coincident",
            MateKind::Concentric => "Concentric",
            MateKind::Parallel => "Parallel",
            MateKind::Perpendicular => "Perpendicular",
            MateKind::Tangent => "Tangent",
            MateKind::Distance { .. } => "Distance",
            MateKind::Angle { .. } => "Angle",
            MateKind::Lock { .. } => "Lock",
        }
    }
}

/// How the directions of the two entities line up (normals of planes, directions of
/// axes). `Closest` keeps whichever the components are nearer to when solving starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Alignment {
    Aligned,
    AntiAligned,
    #[default]
    Closest,
}

/// One side of a mate, with its shape in the component's own coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Side {
    /// Index into the placements, or `None` for the assembly itself.
    pub component: Option<usize>,
    pub shape: Shape,
}

/// A mate ready for the solver.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Relation {
    pub kind: MateKind,
    pub alignment: Alignment,
    pub a: Side,
    pub b: Side,
}

/// Whether a mate holds after solving.
#[derive(Clone, Debug, PartialEq)]
pub enum MateState {
    Satisfied,
    /// The mate is left this far from holding (mm, or radians times the model size)
    /// because it conflicts with other mates.
    Unsatisfied(f64),
    /// A distance or angle mate that holds but repeats what other mates already fix, so
    /// that editing its value would break it.
    Redundant,
    /// The mate cannot apply to these entities.
    Invalid(String),
}

/// How well a component's position is defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Definition {
    Fixed,
    FullyDefined,
    /// Can still move in this many independent ways (1 to 6).
    UnderDefined(usize),
    /// A mate on this component could not be satisfied, or is a redundant distance or
    /// angle.
    OverDefined,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SolveReport {
    pub mates: Vec<MateState>,
    pub components: Vec<Definition>,
}

impl SolveReport {
    pub fn ok(&self) -> bool {
        self.mates.iter().all(|m| *m == MateState::Satisfied)
    }
}

fn d3(v: Vec3) -> DVec3 {
    DVec3::new(v.x, v.y, v.z)
}

fn v3(d: DVec3) -> Vec3 {
    anvil_kernel::v3(d.x, d.y, d.z)
}

/// A shape in world coordinates.
#[derive(Clone, Copy, Debug)]
enum W {
    Point(DVec3),
    Line(DVec3, DVec3),
    Plane(DVec3, DVec3),
    Circle(DVec3, DVec3, f64),
    Cylinder(DVec3, DVec3, f64),
    Sphere(DVec3, f64),
}

fn world(f: &Frame, s: &Shape) -> W {
    let p = |q: Vec3| d3(f.to_world3(q));
    let d = |q: Vec3| d3(f.dir_to_world(q)).normalize_or_zero();
    match *s {
        Shape::Point(q) => W::Point(p(q)),
        Shape::Line { origin, dir } => W::Line(p(origin), d(dir)),
        Shape::Plane { origin, normal } => W::Plane(p(origin), d(normal)),
        Shape::Circle { center, normal, radius } => W::Circle(p(center), d(normal), radius),
        Shape::Cylinder { origin, axis, radius } => W::Cylinder(p(origin), d(axis), radius),
        Shape::Sphere { center, radius } => W::Sphere(p(center), radius),
    }
}

impl W {
    /// A centre point: points, sphere and circle centres.
    fn center(&self) -> Option<DVec3> {
        match *self {
            W::Point(p) | W::Sphere(p, _) | W::Circle(p, _, _) => Some(p),
            _ => None,
        }
    }

    /// An axis: lines, cylinder axes and the axes of circles.
    fn axis(&self) -> Option<(DVec3, DVec3)> {
        match *self {
            W::Line(o, d) | W::Cylinder(o, d, _) | W::Circle(o, d, _) => Some((o, d)),
            _ => None,
        }
    }

    /// A direction for parallel, perpendicular and angle mates, and whether it is the
    /// normal of a plane (rather than the direction of a line).
    fn direction(&self) -> Option<(DVec3, bool)> {
        match *self {
            W::Line(_, d) | W::Cylinder(_, d, _) => Some((d, false)),
            W::Plane(_, n) | W::Circle(_, n, _) => Some((n, true)),
            _ => None,
        }
    }

    fn rank(&self) -> u8 {
        match self {
            W::Point(_) => 0,
            W::Line(..) => 1,
            W::Circle(..) => 2,
            W::Plane(..) => 3,
            W::Cylinder(..) => 4,
            W::Sphere(..) => 5,
        }
    }
}

/// Residuals of one mate. `sign` is the resolved alignment (+1 aligned, -1 anti-aligned)
/// and `scale` turns unitless direction errors into lengths.
struct Eqs<'a> {
    out: &'a mut Vec<f64>,
    scale: f64,
}

impl Eqs<'_> {
    fn len(&mut self, v: f64) {
        self.out.push(v);
    }
    fn len3(&mut self, v: DVec3) {
        self.out.extend([v.x, v.y, v.z]);
    }
    fn dir(&mut self, v: f64) {
        self.out.push(v * self.scale);
    }
    fn dir3(&mut self, v: DVec3) {
        self.out.extend([v.x * self.scale, v.y * self.scale, v.z * self.scale]);
    }
}

fn dist_to_line(p: DVec3, o: DVec3, d: DVec3) -> f64 {
    (p - o).cross(d).length()
}

/// Directions agree with the given sign (+1, -1, or 0 for either).
fn same_dir(e: &mut Eqs, a: DVec3, b: DVec3, sign: f64) {
    if sign == 0.0 {
        e.dir3(a.cross(b));
    } else {
        e.dir3(a - b * sign);
    }
}

/// Lines (or axes) lie on each other.
fn collinear(e: &mut Eqs, (oa, da): (DVec3, DVec3), (ob, db): (DVec3, DVec3), sign: f64) {
    same_dir(e, da, db, sign);
    e.len3((ob - oa).cross(da));
}

/// The sign a pair of directions is closest to.
fn closest_sign(a: DVec3, b: DVec3) -> f64 {
    if a.dot(b) < 0.0 {
        -1.0
    } else {
        1.0
    }
}

/// The alignment sign of a relation in its current position: +1 or -1 where directions
/// have a sense that matters, 0 where they do not.
fn resolve_sign(rel: &Relation, a: &W, b: &W) -> f64 {
    let (Some((da, _)), Some((db, _))) = (a.direction(), b.direction()) else {
        return match rel.alignment {
            Alignment::Aligned => 1.0,
            Alignment::AntiAligned => -1.0,
            Alignment::Closest => 0.0,
        };
    };
    match rel.alignment {
        Alignment::Aligned => 1.0,
        Alignment::AntiAligned => -1.0,
        Alignment::Closest => closest_sign(da, db),
    }
}

/// Which side of a plane `p` is on, +1 or -1.
fn side_of(p: DVec3, o: DVec3, n: DVec3) -> f64 {
    if (p - o).dot(n) < 0.0 {
        -1.0
    } else {
        1.0
    }
}

/// Writes the residuals of a mate between `a` and `b` (in world coordinates). `sign` is
/// the alignment and `side` the tangent side, both fixed when solving starts.
fn residuals(kind: &MateKind, a: &W, b: &W, sign: f64, side: f64, e: &mut Eqs) -> Result<(), String> {
    // Order the pair so that each case below is written once.
    let (a, b) = if a.rank() <= b.rank() { (a, b) } else { (b, a) };
    use W::*;
    let bad = || Err(format!("a {} mate cannot join these entities", kind_name(kind)));
    match kind {
        MateKind::Coincident => match (*a, *b) {
            (Point(p), Point(q)) => e.len3(p - q),
            (Point(p), Line(o, d)) => e.len3((p - o).cross(d)),
            (Point(p), Plane(o, n)) => e.len((p - o).dot(n)),
            (Point(p), Circle(c, n, r)) => {
                e.len((p - c).dot(n));
                e.len((p - c).length() - r);
            }
            (Point(p), Cylinder(o, d, r)) => e.len(dist_to_line(p, o, d) - r),
            (Point(p), Sphere(c, r)) => e.len((p - c).length() - r),
            (Line(oa, da), Line(ob, db)) => collinear(e, (oa, da), (ob, db), sign),
            (Line(o, d), Plane(po, n)) => {
                e.dir(d.dot(n));
                e.len((o - po).dot(n));
            }
            (Line(o, d), Cylinder(co, cd, r)) => {
                e.dir3(d.cross(cd));
                e.len(dist_to_line(o, co, cd) - r);
            }
            (Circle(ca, na, ra), Circle(cb, nb, rb)) if (ra - rb).abs() < 1e-9 => {
                same_dir(e, na, nb, sign);
                e.len3(ca - cb);
            }
            (Circle(c, cn, _), Plane(o, n)) => {
                same_dir(e, cn, n, sign);
                e.len((c - o).dot(n));
            }
            (Plane(oa, na), Plane(ob, nb)) => {
                same_dir(e, na, nb, sign);
                e.len((ob - oa).dot(na));
            }
            (Cylinder(oa, da, ra), Cylinder(ob, db, rb)) if (ra - rb).abs() < 1e-9 => {
                collinear(e, (oa, da), (ob, db), sign)
            }
            (Sphere(ca, ra), Sphere(cb, rb)) if (ra - rb).abs() < 1e-9 => e.len3(ca - cb),
            _ => return bad(),
        },
        MateKind::Concentric => {
            if let (Some(axa), Some(axb)) = (a.axis(), b.axis()) {
                collinear(e, axa, axb, sign);
            } else if let (Some(p), Some((o, d))) = (a.center(), b.axis()) {
                e.len3((p - o).cross(d));
            } else if let (Some(p), Some(q)) = (a.center(), b.center()) {
                e.len3(p - q);
            } else {
                return bad();
            }
        }
        MateKind::Parallel | MateKind::Perpendicular => {
            let (Some((da, pa)), Some((db, pb))) = (a.direction(), b.direction()) else { return bad() };
            // A line parallel to a plane is perpendicular to its normal, and the other
            // way round.
            let parallel_dirs = (*kind == MateKind::Parallel) == (pa == pb);
            if parallel_dirs {
                same_dir(e, da, db, sign);
            } else {
                e.dir(da.dot(db));
            }
        }
        MateKind::Angle { degrees } => {
            let (Some((da, pa)), Some((db, pb))) = (a.direction(), b.direction()) else { return bad() };
            let t = degrees.to_radians();
            let s = if sign == 0.0 { closest_sign(da, db) } else { sign };
            if pa == pb {
                e.dir(da.dot(db) * s - t.cos());
            } else {
                // The angle between a line and a plane.
                e.dir(da.dot(db) * s - t.sin());
            }
        }
        MateKind::Tangent => match (*a, *b) {
            (Plane(o, n), Cylinder(co, cd, r)) => {
                e.dir(cd.dot(n));
                e.len((co - o).dot(n) - side * r);
            }
            (Plane(o, n), Sphere(c, r)) => e.len((c - o).dot(n) - side * r),
            (Line(o, d), Cylinder(co, cd, r)) => {
                e.dir3(d.cross(cd));
                e.len(dist_to_line(o, co, cd) - r);
            }
            (Point(p), Cylinder(o, d, r)) => e.len(dist_to_line(p, o, d) - r),
            (Point(p), Sphere(c, r)) => e.len((p - c).length() - r),
            (Cylinder(oa, da, ra), Cylinder(ob, db, rb)) => {
                e.dir3(da.cross(db));
                e.len(dist_to_line(ob, oa, da) - (ra + rb));
            }
            (Cylinder(o, d, r), Sphere(c, rs)) => e.len(dist_to_line(c, o, d) - (r + rs)),
            (Sphere(ca, ra), Sphere(cb, rb)) => e.len((ca - cb).length() - (ra + rb)),
            _ => return bad(),
        },
        MateKind::Distance { value, flip } => {
            let v = *value;
            let s = if *flip { -1.0 } else { 1.0 };
            // Round entities are measured from their centres and axes.
            let reduce = |w: &W| match *w {
                Sphere(c, _) | Circle(c, _, _) => Point(c),
                Cylinder(o, d, _) => Line(o, d),
                other => other,
            };
            let (a, b) = (reduce(a), reduce(b));
            let (a, b) = if a.rank() <= b.rank() { (a, b) } else { (b, a) };
            match (a, b) {
                (Point(p), Point(q)) => e.len((p - q).length() - v),
                (Point(p), Line(o, d)) => e.len(dist_to_line(p, o, d) - v),
                (Point(p), Plane(o, n)) => e.len((p - o).dot(n) - s * v),
                (Line(oa, da), Line(ob, db)) => {
                    same_dir(e, da, db, if sign == 0.0 { 0.0 } else { sign });
                    e.len(dist_to_line(ob, oa, da) - v);
                }
                (Line(o, d), Plane(po, n)) => {
                    e.dir(d.dot(n));
                    e.len((o - po).dot(n) - s * v);
                }
                (Plane(oa, na), Plane(ob, nb)) => {
                    same_dir(e, na, nb, sign);
                    e.len((ob - oa).dot(na) - s * v);
                }
                _ => return bad(),
            }
        }
        MateKind::Lock { .. } => return bad(),
    }
    Ok(())
}

fn kind_name(k: &MateKind) -> String {
    k.label().to_lowercase()
}

/// Turns the frame by the rotation vector `w` about its origin, and moves it by `t`.
fn moved(f: &Frame, t: DVec3, w: DVec3) -> Frame {
    let angle = w.length();
    let rot = |v: Vec3| -> Vec3 {
        if angle < 1e-300 {
            return v;
        }
        let k = w / angle;
        let v = d3(v);
        v3(v * angle.cos() + k.cross(v) * angle.sin() + k * k.dot(v) * (1.0 - angle.cos()))
    };
    Frame { origin: v3(d3(f.origin) + t), x: rot(f.x), y: rot(f.y), z: rot(f.z) }
}

/// Re-orthonormalises a frame against drift.
fn orthonormal(f: &Frame) -> Frame {
    let z = d3(f.z).normalize_or(DVec3::Z);
    let x = (d3(f.x) - z * z.dot(d3(f.x))).normalize_or(z.any_orthonormal_vector());
    let y = z.cross(x);
    Frame { origin: f.origin, x: v3(x), y: v3(y), z: v3(z) }
}

/// `inner` (given in `outer`'s coordinates) in world coordinates.
pub fn compose(outer: &Frame, inner: &Frame) -> Frame {
    Frame {
        origin: outer.to_world3(inner.origin),
        x: outer.dir_to_world(inner.x),
        y: outer.dir_to_world(inner.y),
        z: outer.dir_to_world(inner.z),
    }
}

/// `f` in `of`'s coordinates.
pub fn relative(of: &Frame, f: &Frame) -> Frame {
    let local = |d: Vec3| anvil_kernel::v3(d.dot(of.x), d.dot(of.y), d.dot(of.z));
    Frame { origin: of.to_local3(f.origin), x: local(f.x), y: local(f.y), z: local(f.z) }
}

/// What a distance or angle mate between two placed entities would measure now: the
/// signed distance in millimetres (negative on the side `flip` selects) or the angle in
/// degrees. `None` for other kinds and for pairs the mate cannot join.
pub fn measure_now(
    kind: &MateKind,
    alignment: Alignment,
    a: (&Frame, &Shape),
    b: (&Frame, &Shape),
) -> Option<f64> {
    let (wa, wb) = (world(a.0, a.1), world(b.0, b.1));
    let rel = Relation {
        kind: *kind,
        alignment,
        a: Side { component: None, shape: *a.1 },
        b: Side { component: None, shape: *b.1 },
    };
    let sign = resolve_sign(&rel, &wa, &wb);
    match kind {
        MateKind::Distance { .. } => {
            let mut out = Vec::new();
            let probe = MateKind::Distance { value: 0.0, flip: false };
            residuals(&probe, &wa, &wb, sign, 1.0, &mut Eqs { out: &mut out, scale: 1.0 }).ok()?;
            out.last().copied()
        }
        MateKind::Angle { .. } => {
            let ((da, pa), (db, pb)) = (wa.direction()?, wb.direction()?);
            let s = if sign == 0.0 { closest_sign(da, db) } else { sign };
            let c = (da.dot(db) * s).clamp(-1.0, 1.0);
            Some(if pa == pb { c.acos() } else { c.asin() }.to_degrees())
        }
        _ => None,
    }
}

/// The checks and grouping every solve starts with.
struct Prepared {
    mates: Vec<MateState>,
    /// Relations that can apply to their entities.
    usable: Vec<bool>,
    /// The free components that mates join, by group.
    groups: std::collections::BTreeMap<usize, Vec<usize>>,
}

fn prepare(placements: &[Frame], fixed: &[bool], relations: &[Relation]) -> Prepared {
    let n = placements.len();
    let is_fixed = |c: Option<usize>| c.is_none_or(|i| fixed.get(i).copied().unwrap_or(true));
    let mut mates = vec![MateState::Satisfied; relations.len()];
    // Check each relation once, up front, so an impossible pairing is reported and left
    // out rather than spoiling the solve.
    let mut usable = vec![true; relations.len()];
    for (i, r) in relations.iter().enumerate() {
        let bad_index = [r.a.component, r.b.component].iter().flatten().any(|&c| c >= n);
        if bad_index {
            mates[i] = MateState::Invalid("the mate refers to a missing component".into());
            usable[i] = false;
            continue;
        }
        if r.a.component.is_some() && r.a.component == r.b.component {
            mates[i] = MateState::Invalid("both entities are on the same component".into());
            usable[i] = false;
            continue;
        }
        if !matches!(r.kind, MateKind::Lock { .. }) {
            let fa = r.a.component.map(|c| placements[c]).unwrap_or(Frame::WORLD);
            let fb = r.b.component.map(|c| placements[c]).unwrap_or(Frame::WORLD);
            let (wa, wb) = (world(&fa, &r.a.shape), world(&fb, &r.b.shape));
            let mut out = Vec::new();
            if let Err(why) = residuals(&r.kind, &wa, &wb, 1.0, 1.0, &mut Eqs { out: &mut out, scale: 1.0 }) {
                mates[i] = MateState::Invalid(why);
                usable[i] = false;
            }
        }
    }

    // Group the free components that mates join.
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for (r, _) in relations.iter().zip(&usable).filter(|(_, u)| **u) {
        if let (Some(a), Some(b)) = (r.a.component, r.b.component) {
            if !is_fixed(Some(a)) && !is_fixed(Some(b)) {
                let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                parent[ra] = rb;
            }
        }
    }
    let mut groups: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
    for c in (0..n).filter(|&c| !is_fixed(Some(c))) {
        let root = find(&mut parent, c);
        groups.entry(root).or_default().push(c);
    }
    Prepared { mates, usable, groups }
}

/// Places the components to satisfy the relations. `placements` are updated in place;
/// `fixed` components never move.
pub fn solve(placements: &mut [Frame], fixed: &[bool], relations: &[Relation]) -> SolveReport {
    let n = placements.len();
    let is_fixed = |c: Option<usize>| c.is_none_or(|i| fixed.get(i).copied().unwrap_or(true));
    let Prepared { mut mates, usable, groups } = prepare(placements, fixed, relations);
    let mut components: Vec<Definition> = (0..n)
        .map(|c| if is_fixed(Some(c)) { Definition::Fixed } else { Definition::UnderDefined(6) })
        .collect();
    for members in groups.values() {
        let rels = group_relations(relations, &usable, members);
        let g = Group::new(placements, members, relations, &rels);
        g.pre_align(placements);
        g.solve(placements);
        let residual = g.mate_residuals(placements);
        let dofs = g.freedom(placements);
        let tol = LINEAR_TOLERANCE.max(g.scale * ANGULAR_TOLERANCE) * 10.0;
        let full_rank = g.rank(placements, None);
        for (k, &ri) in rels.iter().enumerate() {
            if residual[k] > tol {
                mates[ri] = MateState::Unsatisfied(residual[k]);
            } else if matches!(relations[ri].kind, MateKind::Distance { .. } | MateKind::Angle { .. })
                && g.rank(placements, Some(k)) == full_rank
            {
                // Dropping it frees nothing: the other mates already fix its value.
                mates[ri] = MateState::Redundant;
            }
        }
        for (k, &c) in members.iter().enumerate() {
            components[c] =
                if dofs[k] == 0 { Definition::FullyDefined } else { Definition::UnderDefined(dofs[k]) };
        }
    }
    // A component on an unsatisfied or redundant mate is over-defined.
    for (i, m) in mates.iter().enumerate() {
        if matches!(m, MateState::Unsatisfied(_) | MateState::Redundant) {
            for c in [relations[i].a.component, relations[i].b.component].into_iter().flatten() {
                if components.get(c).is_some_and(|d| *d != Definition::Fixed) {
                    components[c] = Definition::OverDefined;
                }
            }
        }
    }
    SolveReport { mates, components }
}

/// The usable relations that touch any of `members`.
fn group_relations(relations: &[Relation], usable: &[bool], members: &[usize]) -> Vec<usize> {
    (0..relations.len())
        .filter(|&i| usable[i])
        .filter(|&i| {
            let r = &relations[i];
            [r.a.component, r.b.component].iter().flatten().any(|c| members.contains(c))
        })
        .collect()
}

/// One group of components solved together.
#[derive(Clone, Debug)]
struct Group {
    members: Vec<usize>,
    relations: Vec<Relation>,
    /// The resolved alignment and tangent side of each relation.
    signs: Vec<(f64, f64)>,
    /// Model size (mm), so that rotations and directions weigh like lengths.
    scale: f64,
    /// A member whose unknown turn is about this point (its own coordinates) rather than
    /// its origin: the pivot of a turn drag.
    centre: Option<(usize, Vec3)>,
}

impl Group {
    fn new(placements: &[Frame], members: &[usize], all: &[Relation], rels: &[usize]) -> Group {
        let relations: Vec<Relation> = rels.iter().map(|&i| all[i]).collect();
        let mut extent: f64 = 1.0;
        let mut signs = Vec::new();
        for r in &relations {
            let fa = r.a.component.map(|c| placements[c]).unwrap_or(Frame::WORLD);
            let fb = r.b.component.map(|c| placements[c]).unwrap_or(Frame::WORLD);
            let (wa, wb) = (world(&fa, &r.a.shape), world(&fb, &r.b.shape));
            for (w, f) in [(&wa, &fa), (&wb, &fb)] {
                let p = match *w {
                    W::Point(p) | W::Line(p, _) | W::Plane(p, _) | W::Circle(p, _, _) => p,
                    W::Cylinder(p, _, _) | W::Sphere(p, _) => p,
                };
                extent = extent.max((p - d3(f.origin)).length());
            }
            let sign = resolve_sign(r, &wa, &wb);
            // The side of a plane a tangent cylinder or sphere is on.
            let (lo, hi) = if wa.rank() <= wb.rank() { (wa, wb) } else { (wb, wa) };
            let side = match (lo, hi) {
                (W::Plane(o, n), W::Cylinder(c, _, _) | W::Sphere(c, _)) => side_of(c, o, n),
                _ => 1.0,
            };
            signs.push((sign, side));
        }
        Group { members: members.to_vec(), relations, signs, scale: extent, centre: None }
    }

    /// Turns components whose directions point the wrong way for an aligned or
    /// anti-aligned mate, so the iteration does not start at a saddle (exactly opposite
    /// directions give it no gradient to follow).
    fn pre_align(&self, placements: &mut [Frame]) {
        for (r, &(sign, _)) in self.relations.iter().zip(&self.signs) {
            if matches!(r.kind, MateKind::Lock { .. }) {
                continue;
            }
            let fa = r.a.component.map(|c| placements[c]).unwrap_or(Frame::WORLD);
            let fb = r.b.component.map(|c| placements[c]).unwrap_or(Frame::WORLD);
            let (Some((da, _)), Some((db, _))) =
                (world(&fa, &r.a.shape).direction(), world(&fb, &r.b.shape).direction())
            else {
                continue;
            };
            let free = |c: Option<usize>| c.filter(|c| self.members.contains(c));
            let Some((comp, from, other)) = (match (free(r.b.component), free(r.a.component)) {
                (Some(c), _) => Some((c, db, da)),
                (None, Some(c)) => Some((c, da, db)),
                (None, None) => None,
            }) else {
                continue;
            };
            if let MateKind::Angle { degrees } = r.kind {
                // At 0 or 180 degrees the angle has no gradient: try turning by the angle
                // about a few axes square to the direction and keep the best.
                let target = degrees.to_radians();
                let now = from.cross(other).length();
                if now > 1e-4 || target.sin().abs() < 1e-9 {
                    continue;
                }
                let cost = |pl: &[Frame]| self.residuals(pl).0.iter().map(|v| v * v).sum::<f64>();
                let mut best = (cost(placements), placements[comp]);
                let e1 = from.any_orthonormal_vector();
                let e2 = from.cross(e1);
                for k in 0..8 {
                    let t = k as f64 * std::f64::consts::PI / 8.0;
                    for s in [1.0, -1.0] {
                        let axis = e1 * t.cos() + e2 * t.sin();
                        let mut trial = placements.to_vec();
                        trial[comp] = orthonormal(&moved(&placements[comp], DVec3::ZERO, axis * target * s));
                        let c = cost(&trial);
                        if c < best.0 {
                            best = (c, trial[comp]);
                        }
                    }
                }
                placements[comp] = best.1;
                continue;
            }
            if sign == 0.0 || from.dot(other) * sign > -0.5 {
                continue;
            }
            let to = other * sign;
            let axis = from.cross(to);
            let w = if axis.length() < 1e-9 {
                from.any_orthonormal_vector() * std::f64::consts::PI
            } else {
                axis.normalize() * from.dot(to).clamp(-1.0, 1.0).acos()
            };
            placements[comp] = orthonormal(&moved(&placements[comp], DVec3::ZERO, w));
        }
    }

    fn frames(&self, placements: &[Frame], x: &[f64]) -> Vec<Frame> {
        let mut out = placements.to_vec();
        for (k, &c) in self.members.iter().enumerate() {
            out[c] = self.member_moved(placements, k, &x[6 * k..6 * k + 6]);
        }
        out
    }

    /// Member `k` moved by its six unknowns `x`.
    fn member_moved(&self, placements: &[Frame], k: usize, x: &[f64]) -> Frame {
        let c = self.members[k];
        let t = DVec3::new(x[0], x[1], x[2]);
        let w = DVec3::new(x[3], x[4], x[5]) / self.scale;
        {
            match self.centre {
                Some((m, centre)) if m == c => {
                    // Turn about the centre: move the origin round it as well.
                    let f = &placements[c];
                    let cw = d3(f.to_world3(centre));
                    let turned = moved(f, DVec3::ZERO, w);
                    let back = d3(turned.to_world3(centre));
                    moved(&turned, t + cw - back, DVec3::ZERO)
                }
                _ => moved(&placements[c], t, w),
            }
        }
    }

    /// The residuals and their Jacobian, by rows: each relation's rows depend only on
    /// the unknowns of the (at most two) members it joins, so only those are
    /// differentiated.
    fn sparse_jacobian(&self, placements: &[Frame]) -> (Vec<f64>, Vec<SparseRow>) {
        let h = 1e-7;
        let mut r = Vec::new();
        let mut rows: Vec<SparseRow> = Vec::new();
        let mut frames = placements.to_vec();
        let mut plus = Vec::new();
        let mut minus = Vec::new();
        for k in 0..self.relations.len() {
            let start = r.len();
            self.relation_residuals(k, placements, &mut r);
            let n = r.len() - start;
            let first = rows.len();
            rows.extend((0..n).map(|_| SparseRow::default()));
            let rel = &self.relations[k];
            let mut sides: Vec<usize> = [rel.a.component, rel.b.component]
                .into_iter()
                .flatten()
                .filter_map(|c| self.members.iter().position(|&m| m == c))
                .collect();
            sides.dedup();
            for m in sides {
                let c = self.members[m];
                for j in 0..6 {
                    let mut x = [0.0; 6];
                    x[j] = h;
                    frames[c] = self.member_moved(placements, m, &x);
                    plus.clear();
                    self.relation_residuals(k, &frames, &mut plus);
                    x[j] = -h;
                    frames[c] = self.member_moved(placements, m, &x);
                    minus.clear();
                    self.relation_residuals(k, &frames, &mut minus);
                    frames[c] = placements[c];
                    if plus.len() != n || minus.len() != n {
                        continue;
                    }
                    for i in 0..n {
                        let d = (plus[i] - minus[i]) / (2.0 * h);
                        if d != 0.0 {
                            rows[first + i].push(6 * m + j, d);
                        }
                    }
                }
            }
        }
        (r, rows)
    }

    /// Puts the mates right again after a drag step: Gauss-Newton with a small damping,
    /// on the sparse Jacobian. Faster than [`Group::solve`] for large groups, and enough
    /// for the small corrections a drag step leaves.
    fn correct(&self, placements: &mut [Frame]) {
        let nx = 6 * self.members.len();
        let cost = |r: &[f64]| r.iter().map(|v| v * v).sum::<f64>();
        let (mut r, mut rows) = self.sparse_jacobian(placements);
        let mut c = cost(&r);
        let mut damping = 1e-9;
        for _ in 0..30 {
            if c < 1e-24 {
                break;
            }
            let Some(f) = Normal::new(&rows, nx, damping) else { break };
            let mut g = vec![0.0; nx];
            for (row, ri) in rows.iter().zip(&r) {
                for (&j, &v) in row.cols.iter().zip(&row.vals) {
                    g[j] -= v * ri;
                }
            }
            let step = f.solve(&g);
            let trial = self.frames(placements, &step);
            let (rt, _) = self.residuals(&trial);
            let ct = cost(&rt);
            if ct.is_finite() && ct < c {
                for &m in &self.members {
                    placements[m] = orthonormal(&trial[m]);
                }
                (r, rows) = self.sparse_jacobian(placements);
                c = cost(&r);
                damping = (damping / 10.0).max(1e-12);
            } else {
                damping *= 100.0;
                if damping > 1e3 {
                    break;
                }
            }
        }
    }

    /// All residuals, and the slice each relation owns.
    fn residuals(&self, frames: &[Frame]) -> (Vec<f64>, Vec<std::ops::Range<usize>>) {
        let mut out = Vec::new();
        let mut spans = Vec::new();
        for k in 0..self.relations.len() {
            let start = out.len();
            self.relation_residuals(k, frames, &mut out);
            spans.push(start..out.len());
        }
        (out, spans)
    }

    /// The residuals of relation `k`, appended to `out`.
    fn relation_residuals(&self, k: usize, frames: &[Frame], out: &mut Vec<f64>) {
        let (r, (sign, side)) = (&self.relations[k], self.signs[k]);
        let fa = r.a.component.map(|c| frames[c]).unwrap_or(Frame::WORLD);
        let fb = r.b.component.map(|c| frames[c]).unwrap_or(Frame::WORLD);
        let mut e = Eqs { out, scale: self.scale };
        if let MateKind::Lock { relative: rel } = r.kind {
            let want = compose(&fa, &rel);
            e.len3(d3(fb.origin) - d3(want.origin));
            e.dir3(d3(fb.x) - d3(want.x));
            e.dir3(d3(fb.y) - d3(want.y));
        } else {
            let (wa, wb) = (world(&fa, &r.a.shape), world(&fb, &r.b.shape));
            // Pairs were checked before solving.
            let _ = residuals(&r.kind, &wa, &wb, sign, side, &mut e);
        }
    }

    fn mate_residuals(&self, placements: &[Frame]) -> Vec<f64> {
        let (r, spans) = self.residuals(placements);
        spans.iter().map(|s| r[s.clone()].iter().map(|v| v * v).sum::<f64>().sqrt()).collect()
    }

    fn jacobian(&self, placements: &[Frame], r0: &[f64]) -> Vec<Vec<f64>> {
        let nx = 6 * self.members.len();
        let h = 1e-7;
        let mut cols = Vec::with_capacity(nx);
        for j in 0..nx {
            let mut x = vec![0.0; nx];
            x[j] = h;
            let (rp, _) = self.residuals(&self.frames(placements, &x));
            x[j] = -h;
            let (rm, _) = self.residuals(&self.frames(placements, &x));
            let col: Vec<f64> = if rp.len() == r0.len() && rm.len() == r0.len() {
                rp.iter().zip(&rm).map(|(p, m)| (p - m) / (2.0 * h)).collect()
            } else {
                vec![0.0; r0.len()]
            };
            cols.push(col);
        }
        cols
    }

    fn solve(&self, placements: &mut [Frame]) {
        let nx = 6 * self.members.len();
        let cost = |r: &[f64]| r.iter().map(|v| v * v).sum::<f64>();
        let (mut r, _) = self.residuals(placements);
        let mut c = cost(&r);
        let mut lambda = 1e-3;
        for _ in 0..200 {
            if c < 1e-24 {
                break;
            }
            let jc = self.jacobian(placements, &r);
            // Normal equations.
            let mut a = vec![vec![0.0; nx]; nx];
            let mut g = vec![0.0; nx];
            for i in 0..nx {
                for j in i..nx {
                    let v: f64 = jc[i].iter().zip(&jc[j]).map(|(p, q)| p * q).sum();
                    a[i][j] = v;
                    a[j][i] = v;
                }
                g[i] = -jc[i].iter().zip(&r).map(|(p, q)| p * q).sum::<f64>();
            }
            // Step only along directions the mates constrain: motions they leave free get
            // no gradient, and solving for them would only amplify rounding noise.
            let (vals, vecs) = jacobi_eigen(a);
            let top = vals.iter().cloned().fold(0.0, f64::max);
            let live: Vec<(f64, f64, usize)> = (0..nx)
                .filter(|&k| vals[k] > top * NULL_RATIO)
                .map(|k| (vals[k], (0..nx).map(|i| vecs[i][k] * g[i]).sum::<f64>(), k))
                .collect();
            let mut improved = false;
            for _ in 0..12 {
                let mut step = vec![0.0; nx];
                for &(val, proj, k) in &live {
                    let t = proj / (val * (1.0 + lambda));
                    for (i, s) in step.iter_mut().enumerate() {
                        *s += t * vecs[i][k];
                    }
                }
                let trial = self.frames(placements, &step);
                let (rt, _) = self.residuals(&trial);
                let ct = cost(&rt);
                if ct.is_finite() && ct < c {
                    for &m in &self.members {
                        placements[m] = orthonormal(&trial[m]);
                    }
                    let small = step.iter().map(|v| v * v).sum::<f64>().sqrt() < 1e-14;
                    r = rt;
                    c = ct;
                    lambda = (lambda / 3.0).max(1e-12);
                    improved = !small;
                    break;
                }
                lambda *= 4.0;
            }
            if !improved {
                break;
            }
        }
    }

    /// The rank of the mate equations' Jacobian, leaving out relation `skip`.
    fn rank(&self, placements: &[Frame], skip: Option<usize>) -> usize {
        let nx = 6 * self.members.len();
        let (r, spans) = self.residuals(placements);
        let jc = self.jacobian(placements, &r);
        let rows: Vec<usize> = (0..r.len()).filter(|i| skip.is_none_or(|s| !spans[s].contains(i))).collect();
        let mut a = vec![vec![0.0; nx]; nx];
        for i in 0..nx {
            for j in i..nx {
                let v: f64 = rows.iter().map(|&k| jc[i][k] * jc[j][k]).sum();
                a[i][j] = v;
                a[j][i] = v;
            }
        }
        let (vals, _) = jacobi_eigen(a);
        let top = vals.iter().cloned().fold(0.0, f64::max).max(1.0);
        vals.iter().filter(|&&v| v > top * NULL_RATIO).count()
    }

    /// The degrees of freedom each member has left.
    fn freedom(&self, placements: &[Frame]) -> Vec<usize> {
        let nx = 6 * self.members.len();
        let (r, _) = self.residuals(placements);
        let jc = self.jacobian(placements, &r);
        let mut a = vec![vec![0.0; nx]; nx];
        for i in 0..nx {
            for j in i..nx {
                let v: f64 = jc[i].iter().zip(&jc[j]).map(|(p, q)| p * q).sum();
                a[i][j] = v;
                a[j][i] = v;
            }
        }
        let (vals, vecs) = jacobi_eigen(a);
        let top = vals.iter().cloned().fold(0.0, f64::max).max(1.0);
        let null: Vec<usize> = (0..nx).filter(|&k| vals[k] <= top * NULL_RATIO).collect();
        (0..self.members.len())
            .map(|m| {
                // The null space restricted to this member's six unknowns.
                let mut p = vec![vec![0.0; 6]; 6];
                for &k in &null {
                    for i in 0..6 {
                        for j in 0..6 {
                            p[i][j] += vecs[6 * m + i][k] * vecs[6 * m + j][k];
                        }
                    }
                }
                let (pv, _) = jacobi_eigen(p);
                pv.iter().filter(|&&v| v > 1e-6).count()
            })
            .collect()
    }
}

/// What a drag asks of the dragged component.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragGoal {
    /// Pull `point`, in the component's own coordinates, toward `target` in the
    /// assembly's: a move drag.
    Move { point: Vec3, target: Vec3 },
    /// Turn by the rotation vector `turn` (assembly coordinates, radians) from where the
    /// drag began, about `pivot` in the component's own coordinates: a turn drag.
    Turn { pivot: Vec3, turn: Vec3 },
}

/// Why a component cannot be dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragRefusal {
    /// There is no such component.
    Missing,
    Fixed,
    /// Its mates leave it no freedom.
    FullyDefined,
    /// Its mates leave it no freedom, and some of them do not hold.
    OverDefined,
}

/// μ for the null-space projector, as a fraction of JᵀJ's largest diagonal entry. A
/// long chain of components has constrained motions with eigenvalues near 1e-5 of the
/// largest; the projector lets (μ/λ)² of them through, so μ must sit well below.
const PROJECTOR_DAMPING: f64 = 1e-11;
/// Motions whose free part has a squared size below this are rounding and the
/// projector's leak, not motions the mates allow.
const FREE_NOISE: f64 = 1e-8;
/// Most steps one [`Drag::to`] takes.
const DRAG_STEPS: usize = 60;
/// Largest turn (radians) one drag step takes, so the linearised step stays good.
const DRAG_MAX_TURN: f64 = 0.2;

/// A component being dragged within the freedom its mates leave, as described under
/// "Dragging components" in `docs/re/assemblies-and-mates.md`.
///
/// Only the group of components that mates join to the dragged one is solved; the other
/// placements never change. The drag owns its data, so it can run on a worker thread.
#[derive(Clone, Debug)]
pub struct Drag {
    placements: Vec<Frame>,
    start: Vec<Frame>,
    group: Group,
    /// The dragged component, as an index into the placements and into the group.
    component: usize,
    member: usize,
    freedom: usize,
}

impl Drag {
    /// Starts dragging `component`. `placements` should be solved already: the drag keeps
    /// the mates as they are and moves within their freedom.
    pub fn new(
        placements: &[Frame],
        fixed: &[bool],
        relations: &[Relation],
        component: usize,
    ) -> Result<Drag, DragRefusal> {
        if component >= placements.len() {
            return Err(DragRefusal::Missing);
        }
        if fixed.get(component).copied().unwrap_or(true) {
            return Err(DragRefusal::Fixed);
        }
        let Prepared { usable, groups, .. } = prepare(placements, fixed, relations);
        let members =
            groups.into_values().find(|m| m.contains(&component)).unwrap_or_else(|| vec![component]);
        let rels = group_relations(relations, &usable, &members);
        let group = Group::new(placements, &members, relations, &rels);
        let member = members.iter().position(|&m| m == component).unwrap_or(0);
        let mut drag = Drag {
            placements: placements.to_vec(),
            start: placements.to_vec(),
            group,
            component,
            member,
            freedom: 0,
        };
        // The free motions restricted to the dragged component's six unknowns: the rank
        // of that block of the projector onto them.
        let projector = drag.projector();
        let base = 6 * member;
        let mut block = vec![vec![0.0; 6]; 6];
        for j in 0..6 {
            let mut e = vec![0.0; 6 * drag.group.members.len()];
            e[base + j] = 1.0;
            let pe = projector.apply(&e);
            for i in 0..6 {
                block[i][j] = pe[base + i];
            }
        }
        // Symmetric up to rounding; make it exactly so.
        let block: Vec<Vec<f64>> =
            (0..6).map(|i| (0..6).map(|j| 0.5 * (block[i][j] + block[j][i])).collect()).collect();
        let (vals, _) = jacobi_eigen(block);
        let freedom = vals.iter().filter(|&&v| v > 1e-6).count();
        let group = drag.group;
        if freedom == 0 {
            let tol = LINEAR_TOLERANCE.max(group.scale * ANGULAR_TOLERANCE) * 10.0;
            let broken = group.mate_residuals(placements).iter().any(|&r| r > tol);
            return Err(if broken { DragRefusal::OverDefined } else { DragRefusal::FullyDefined });
        }
        drag.group = group;
        drag.freedom = freedom;
        Ok(drag)
    }

    /// How many independent ways the dragged component can move.
    pub fn freedom(&self) -> usize {
        self.freedom
    }

    /// The dragged component's index into the placements.
    pub fn component(&self) -> usize {
        self.component
    }

    /// Every placement as the drag has left it.
    pub fn placements(&self) -> &[Frame] {
        &self.placements
    }

    /// The placements as they were when the drag began.
    pub fn start(&self) -> &[Frame] {
        &self.start
    }

    /// Moves toward `goal`, from where the last call left things, and returns the
    /// placements. The mates hold throughout; where the goal cannot be reached the
    /// component stops at the nearest place its freedom allows.
    pub fn to(&mut self, goal: DragGoal) -> &[Frame] {
        self.group.centre = match goal {
            DragGoal::Move { .. } => None,
            DragGoal::Turn { pivot, .. } => Some((self.component, pivot)),
        };
        let mut err = self.goal_error(&self.placements, goal);
        for _ in 0..DRAG_STEPS {
            if err.length() < LINEAR_TOLERANCE * 1e-3 {
                break;
            }
            let Some((mut dx, mut predicted)) = self.step(goal, err) else { break };
            // Keep each step's turn small enough for the linearisation to hold.
            let turn = (0..self.group.members.len())
                .map(|k| DVec3::new(dx[6 * k + 3], dx[6 * k + 4], dx[6 * k + 5]).length() / self.group.scale)
                .fold(0.0, f64::max);
            if turn > DRAG_MAX_TURN {
                let f = DRAG_MAX_TURN / turn;
                dx.iter_mut().for_each(|v| *v *= f);
                predicted *= f;
            }
            // Take the step and put the mates right again; keep it if the mates hold and it
            // got no further from the goal (to rounding), otherwise try shorter steps.
            let f0 = err.length_squared();
            let mut accepted = None;
            let mut alpha = 1.0;
            for _ in 0..12 {
                let scaled: Vec<f64> = dx.iter().map(|v| v * alpha).collect();
                if let Some((trial, e)) = self.trial(&scaled, goal) {
                    if e.length_squared() <= f0 * (1.0 + 1e-12) {
                        accepted = Some((trial, e));
                        break;
                    }
                }
                alpha *= 0.5;
            }
            let Some((trial, e)) = accepted else { break };
            dx.iter_mut().for_each(|v| *v *= alpha);
            predicted *= alpha;
            let small = dx.iter().map(|v| v * v).sum::<f64>().sqrt() < 1e-13 * self.group.scale.max(1.0)
                || predicted.length() < 1e-13 * self.group.scale.max(1.0);
            self.placements = trial;
            err = e;
            if small {
                break;
            }
        }
        &self.placements
    }

    /// The placements after taking step `dx` and solving the mates again, and what is left
    /// of the goal there; `None` when the mates could not be made to hold again.
    fn trial(&self, dx: &[f64], goal: DragGoal) -> Option<(Vec<Frame>, DVec3)> {
        let mut trial = self.group.frames(&self.placements, dx);
        for &m in &self.group.members {
            trial[m] = orthonormal(&trial[m]);
        }
        self.group.correct(&mut trial);
        let tol = LINEAR_TOLERANCE.max(self.group.scale * ANGULAR_TOLERANCE);
        if self.group.mate_residuals(&trial).iter().any(|&r| r > tol) {
            return None;
        }
        let e = self.goal_error(&trial, goal);
        Some((trial, e))
    }

    /// What is left of the goal: the offset from the grabbed point to the target (mm), or
    /// the turn still to make (radians) times the model size, so both weigh like lengths.
    fn goal_error(&self, placements: &[Frame], goal: DragGoal) -> DVec3 {
        let f = &placements[self.component];
        match goal {
            DragGoal::Move { point, target } => d3(target) - d3(f.to_world3(point)),
            DragGoal::Turn { turn, .. } => {
                let want = moved(&self.start[self.component], DVec3::ZERO, d3(turn));
                rotation_between(f, &want) * self.group.scale
            }
        }
    }

    /// The projector onto the motions of the group that keep every mate, to first order
    /// (the null space of the mate equations' Jacobian), at the current placements.
    fn projector(&self) -> Projector {
        if self.group.relations.is_empty() {
            return Projector(None);
        }
        let (_, rows) = self.group.sparse_jacobian(&self.placements);
        Projector(Normal::new(&rows, 6 * self.group.members.len(), PROJECTOR_DAMPING))
    }

    /// One linearised step toward the goal, over the motions that keep every mate, and
    /// what it is expected to achieve; `None` when no free motion helps.
    fn step(&self, goal: DragGoal, err: DVec3) -> Option<(Vec<f64>, DVec3)> {
        let nx = 6 * self.group.members.len();
        let s = self.group.scale;
        let f = &self.placements[self.component];
        // The point the component's unknown turn is about.
        let o = match self.group.centre {
            Some((_, c)) => d3(f.to_world3(c)),
            None => d3(f.origin),
        };
        let base = 6 * self.member;
        // Rows over the unknowns: how a world point `p` on the component moves (one row
        // per axis), and how the component turns.
        let point_rows = |p: DVec3| -> [Vec<f64>; 3] {
            let r = p - o;
            std::array::from_fn(|i| {
                let mut row = vec![0.0; nx];
                row[base + i] = 1.0;
                for j in 0..3 {
                    // Turning by w moves p by w × r: d/dwⱼ = eⱼ × r.
                    let mut ej = DVec3::ZERO;
                    ej[j] = 1.0;
                    row[base + 3 + j] = ej.cross(r)[i] / s;
                }
                row
            })
        };
        let turn_rows = || -> [Vec<f64>; 3] {
            std::array::from_fn(|i| {
                let mut row = vec![0.0; nx];
                row[base + 3 + i] = 1.0;
                row
            })
        };
        // `g` is what a motion does to the goal; `c` is what the first stage keeps still:
        // the component's turn for a move drag, its pivot for a turn drag.
        let (g, c) = match goal {
            DragGoal::Move { point, .. } => (point_rows(d3(f.to_world3(point))), turn_rows()),
            DragGoal::Turn { pivot, .. } => (turn_rows(), point_rows(d3(f.to_world3(pivot)))),
        };
        let p = self.projector();
        let pg: Vec<Vec<f64>> = g.iter().map(|v| p.apply(v)).collect();
        let pc: Vec<Vec<f64>> = c.iter().map(|v| p.apply(v)).collect();
        let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
        // Stage one: free motions that also keep `c` still. Their projector is
        // P − P Cᵀ (C P Cᵀ)⁺ C P.
        let cpc: Vec<Vec<f64>> = (0..3).map(|i| (0..3).map(|j| dot(&c[i], &pc[j])).collect()).collect();
        let cpc_inv = pseudo_inverse(cpc);
        let p1g: Vec<Vec<f64>> = pg
            .iter()
            .map(|v| {
                let cv: Vec<f64> = pc.iter().map(|pcj| dot(pcj, v)).collect();
                let mut out = v.clone();
                for (j, pcj) in pc.iter().enumerate() {
                    let k: f64 = (0..3).map(|l| cpc_inv[j][l] * cv[l]).sum();
                    out.iter_mut().zip(pcj).for_each(|(o, a)| *o -= k * a);
                }
                out
            })
            .collect();
        // The least-norm motion in that space that best matches the goal:
        // dx = P₁Gᵀ (G P₁ Gᵀ)⁺ e.
        let s1: Vec<Vec<f64>> = (0..3).map(|i| (0..3).map(|j| dot(&g[i], &p1g[j])).collect()).collect();
        let s1_inv = pseudo_inverse(s1.clone());
        let e = err.to_array();
        let u: Vec<f64> = (0..3).map(|i| (0..3).map(|j| s1_inv[i][j] * e[j]).sum()).collect();
        let mut dx = vec![0.0; nx];
        for (ui, v) in u.iter().zip(&p1g) {
            dx.iter_mut().zip(v).for_each(|(d, a)| *d += ui * a);
        }
        let mut reached = DVec3::from_array(std::array::from_fn(|i| (0..3).map(|j| s1[i][j] * u[j]).sum()));
        // Stage two: the rest of the goal, with the free motions that move `c`: the span
        // of P Cᵀ.
        let q = orthonormal_rows(&pc, FREE_NOISE.sqrt());
        if !q.is_empty() {
            let a2: Vec<DVec3> =
                q.iter().map(|qi| DVec3::from_array(std::array::from_fn(|i| dot(&g[i], qi)))).collect();
            // A move drag that cannot reach the pointer turns the component; how far the
            // grabbed point swings then bends, so the plain least-squares step overshoots
            // (twice over for a point pulled straight out from a pin's axis). The second
            // derivative of the grabbed point under a turn w about `o` is w × (w × r),
            // which takes ½(e rᵀ + r eᵀ) − (e·r) I off the turn block of the cost's
            // Hessian: Newton's step, kept while it stays a descent.
            let rest = err - reached;
            let bend = match goal {
                DragGoal::Move { point, .. } => {
                    let r = d3(f.to_world3(point)) - o;
                    let w: Vec<DVec3> =
                        q.iter().map(|qi| DVec3::new(qi[base + 3], qi[base + 4], qi[base + 5]) / s).collect();
                    let m = |a: DVec3, b: DVec3| {
                        0.5 * (a.dot(rest) * b.dot(r) + a.dot(r) * b.dot(rest)) - rest.dot(r) * a.dot(b)
                    };
                    Some(
                        w.iter()
                            .map(|wi| w.iter().map(|wj| m(*wi, *wj)).collect::<Vec<f64>>())
                            .collect::<Vec<_>>(),
                    )
                }
                DragGoal::Turn { .. } => None,
            };
            let coef = bend.and_then(|b| newton(&a2, &b, rest)).unwrap_or_else(|| least_norm(&a2, rest));
            for ((qi, ci), col) in q.iter().zip(&coef).zip(&a2) {
                dx.iter_mut().zip(qi).for_each(|(d, a)| *d += ci * a);
                reached += *col * *ci;
            }
        }
        dx.iter().any(|v| *v != 0.0).then_some((dx, reached))
    }
}

/// One row of a sparse matrix: its non-zero columns and their values.
#[derive(Clone, Debug, Default)]
struct SparseRow {
    cols: Vec<usize>,
    vals: Vec<f64>,
}

impl SparseRow {
    fn push(&mut self, col: usize, val: f64) {
        self.cols.push(col);
        self.vals.push(val);
    }
}

/// The Cholesky factor of JᵀJ + μI, with μ a small fraction of JᵀJ's largest diagonal
/// entry, for least-squares steps and for projecting onto J's null space.
#[derive(Clone, Debug)]
struct Normal {
    /// Lower triangle, by rows.
    l: Vec<Vec<f64>>,
    mu: f64,
}

impl Normal {
    fn new(rows: &[SparseRow], nx: usize, damping: f64) -> Option<Normal> {
        let mut a = vec![vec![0.0; nx]; nx];
        for row in rows {
            for (p, (&i, &vi)) in row.cols.iter().zip(&row.vals).enumerate() {
                for (&j, &vj) in row.cols[..=p].iter().zip(&row.vals[..=p]) {
                    let (hi, lo) = if i >= j { (i, j) } else { (j, i) };
                    a[hi][lo] += vi * vj;
                }
            }
        }
        let top = (0..nx).map(|i| a[i][i]).fold(0.0, f64::max).max(1e-300);
        let mu = damping * top;
        for (i, row) in a.iter_mut().enumerate() {
            row[i] += mu;
        }
        // In place: a becomes L.
        for j in 0..nx {
            let d = a[j][j] - a[j][..j].iter().map(|v| v * v).sum::<f64>();
            if d <= 0.0 || !d.is_finite() {
                return None;
            }
            let d = d.sqrt();
            a[j][j] = d;
            for i in j + 1..nx {
                let (head, tail) = a.split_at_mut(i);
                let v = (tail[0][j]
                    - tail[0][..j].iter().zip(&head[j][..j]).map(|(x, y)| x * y).sum::<f64>())
                    / d;
                tail[0][j] = v;
            }
            a[j].truncate(j + 1);
        }
        Some(Normal { l: a, mu })
    }

    /// (JᵀJ + μI)⁻¹ b.
    fn solve(&self, b: &[f64]) -> Vec<f64> {
        let n = self.l.len();
        let mut y = b.to_vec();
        for i in 0..n {
            let s: f64 = self.l[i][..i].iter().zip(&y[..i]).map(|(a, b)| a * b).sum();
            y[i] = (y[i] - s) / self.l[i][i];
        }
        for i in (0..n).rev() {
            let s: f64 = (i + 1..n).map(|k| self.l[k][i] * y[k]).sum();
            y[i] = (y[i] - s) / self.l[i][i];
        }
        y
    }
}

/// The projector onto the null space of a Jacobian, applied as μ (JᵀJ + μI)⁻¹ twice:
/// directions in the null space pass unchanged, the others are scaled by (μ / λ)², far
/// below rounding. `None` stands for no equations: everything is free.
struct Projector(Option<Normal>);

impl Projector {
    fn apply(&self, v: &[f64]) -> Vec<f64> {
        let Some(n) = &self.0 else { return v.to_vec() };
        let once: Vec<f64> = n.solve(v).into_iter().map(|x| x * n.mu).collect();
        n.solve(&once).into_iter().map(|x| x * n.mu).collect()
    }
}

/// The pseudo-inverse of a small symmetric matrix whose entries are dot products of
/// motion rows of about unit size: eigenvalues below [`FREE_NOISE`] are rounding, not
/// motion.
fn pseudo_inverse(m: Vec<Vec<f64>>) -> Vec<Vec<f64>> {
    let n = m.len();
    let (vals, vecs) = jacobi_eigen(m);
    let top = vals.iter().map(|v| v.abs()).fold(0.0, f64::max);
    let mut out = vec![vec![0.0; n]; n];
    for k in 0..n {
        if vals[k].abs() > (top * 1e-12).max(FREE_NOISE) {
            for i in 0..n {
                for j in 0..n {
                    out[i][j] += vecs[i][k] * vecs[j][k] / vals[k];
                }
            }
        }
    }
    out
}

/// An orthonormal basis of the span of `rows`, leaving out directions shorter than `tol`.
fn orthonormal_rows(rows: &[Vec<f64>], tol: f64) -> Vec<Vec<f64>> {
    let mut out: Vec<Vec<f64>> = Vec::new();
    for r in rows {
        let mut v = r.clone();
        // Twice, for rounding.
        for _ in 0..2 {
            for q in &out {
                let d: f64 = q.iter().zip(&v).map(|(a, b)| a * b).sum();
                v.iter_mut().zip(q).for_each(|(vi, a)| *vi -= d * a);
            }
        }
        let len = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        if len > tol {
            out.push(v.into_iter().map(|x| x / len).collect());
        }
    }
    out
}

/// The least-norm `y` minimising |Σ yⱼ colsⱼ − e|, by the pseudo-inverse of the 3 × 3
/// matrix Σ colsⱼ colsⱼᵀ.
fn least_norm(cols: &[DVec3], e: DVec3) -> Vec<f64> {
    let mut m = vec![vec![0.0; 3]; 3];
    for c in cols {
        let c = c.to_array();
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += c[i] * c[j];
            }
        }
    }
    let (vals, vecs) = jacobi_eigen(m);
    let top = vals.iter().cloned().fold(0.0, f64::max);
    let mut u = DVec3::ZERO;
    let e = e.to_array();
    for k in 0..3 {
        if vals[k] > (top * 1e-12).max(1e-12) {
            let v = DVec3::new(vecs[0][k], vecs[1][k], vecs[2][k]);
            let proj = v.x * e[0] + v.y * e[1] + v.z * e[2];
            u += v * (proj / vals[k]);
        }
    }
    cols.iter().map(|c| c.dot(u)).collect()
}

/// Newton's step `c` for the cost ½|e − Σ cⱼ colsⱼ|² with `bend` taken off its
/// Hessian: solves (AᵀA − bend) c = Aᵀe. `None` when that Hessian is not positive
/// definite, so the step would not go downhill.
fn newton(cols: &[DVec3], bend: &[Vec<f64>], e: DVec3) -> Option<Vec<f64>> {
    let n = cols.len();
    let mut h = vec![vec![0.0; n]; n];
    for i in 0..n {
        for j in 0..n {
            h[i][j] = cols[i].dot(cols[j]) - bend[i][j];
        }
    }
    let (vals, vecs) = jacobi_eigen(h);
    let top = vals.iter().cloned().fold(0.0, f64::max);
    if top <= 1e-12 || vals.iter().any(|&v| v <= top * 1e-9) {
        return None;
    }
    let g: Vec<f64> = cols.iter().map(|c| c.dot(e)).collect();
    let mut c = vec![0.0; n];
    for k in 0..n {
        let proj: f64 = (0..n).map(|i| vecs[i][k] * g[i]).sum::<f64>() / vals[k];
        for (i, ci) in c.iter_mut().enumerate() {
            *ci += proj * vecs[i][k];
        }
    }
    Some(c)
}

/// The rotation vector (radians) of the smallest turn that takes `from`'s axes to `to`'s.
fn rotation_between(from: &Frame, to: &Frame) -> DVec3 {
    let m = |f: &Frame| glam::DMat3::from_cols(d3(f.x), d3(f.y), d3(f.z));
    let r = m(to) * m(from).transpose();
    let mut q = glam::DQuat::from_mat3(&r).normalize();
    if q.w < 0.0 {
        q = -q;
    }
    q.to_scaled_axis()
}

/// Eigenvalues and eigenvectors (as columns) of a symmetric matrix, by cyclic Jacobi
/// rotations.
fn jacobi_eigen(mut a: Vec<Vec<f64>>) -> (Vec<f64>, Vec<Vec<f64>>) {
    let n = a.len();
    let mut v = vec![vec![0.0; n]; n];
    for (i, row) in v.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for _ in 0..100 {
        let off: f64 = (0..n)
            .flat_map(|i| (0..n).filter(move |&j| j != i).map(move |j| (i, j)))
            .map(|(i, j)| a[i][j] * a[i][j])
            .sum();
        let diag: f64 = (0..n).map(|i| a[i][i] * a[i][i]).sum();
        if off <= 1e-30 * diag.max(1e-300) {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                if a[p][q].abs() < 1e-300 {
                    continue;
                }
                let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for row in a.iter_mut() {
                    let (akp, akq) = (row[p], row[q]);
                    row[p] = c * akp - s * akq;
                    row[q] = s * akp + c * akq;
                }
                let (rp, rq) = (a[p].clone(), a[q].clone());
                for (k, (apk, aqk)) in rp.into_iter().zip(rq).enumerate() {
                    a[p][k] = c * apk - s * aqk;
                    a[q][k] = s * apk + c * aqk;
                }
                for row in v.iter_mut() {
                    let (vp, vq) = (row[p], row[q]);
                    row[p] = c * vp - s * vq;
                    row[q] = s * vp + c * vq;
                }
            }
        }
    }
    ((0..n).map(|i| a[i][i]).collect(), v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_kernel::v3 as vec3;

    fn plane(o: Vec3, n: Vec3) -> Shape {
        Shape::Plane { origin: o, normal: n }
    }

    fn rel(
        kind: MateKind,
        alignment: Alignment,
        a: (Option<usize>, Shape),
        b: (Option<usize>, Shape),
    ) -> Relation {
        Relation {
            kind,
            alignment,
            a: Side { component: a.0, shape: a.1 },
            b: Side { component: b.0, shape: b.1 },
        }
    }

    fn at(x: f64, y: f64, z: f64) -> Frame {
        Frame { origin: vec3(x, y, z), ..Frame::WORLD }
    }

    /// A 10 mm cube's faces in its own coordinates (corner at the origin).
    fn top() -> Shape {
        plane(vec3(0.0, 0.0, 10.0), Vec3::Z)
    }
    fn bottom() -> Shape {
        plane(Vec3::ZERO, -Vec3::Z)
    }
    fn left() -> Shape {
        plane(Vec3::ZERO, -Vec3::X)
    }
    fn front() -> Shape {
        plane(Vec3::ZERO, -Vec3::Y)
    }

    #[test]
    fn stacking_a_block_on_a_fixed_block() {
        let mut p = vec![Frame::WORLD, at(3.0, -4.0, 25.0)];
        let fixed = [true, false];
        let mates = [
            rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), top()), (Some(1), bottom())),
            rel(MateKind::Coincident, Alignment::Aligned, (Some(0), left()), (Some(1), left())),
            rel(MateKind::Coincident, Alignment::Aligned, (Some(0), front()), (Some(1), front())),
        ];
        let rep = solve(&mut p, &fixed, &mates);
        assert!(rep.ok(), "{rep:?}");
        assert!((p[1].origin - vec3(0.0, 0.0, 10.0)).length() < 1e-7, "{:?}", p[1].origin);
        assert!((p[1].z - Vec3::Z).length() < 1e-7);
        assert!((p[1].x - Vec3::X).length() < 1e-7);
        assert_eq!(rep.components, vec![Definition::Fixed, Definition::FullyDefined]);
    }

    #[test]
    fn one_face_mate_leaves_three_freedoms() {
        let mut p = vec![Frame::WORLD, at(3.0, -4.0, 25.0)];
        let mates =
            [rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), top()), (Some(1), bottom()))];
        let rep = solve(&mut p, &[true, false], &mates);
        assert!(rep.ok());
        // It lands on the face without sliding sideways.
        assert!((p[1].origin - vec3(3.0, -4.0, 10.0)).length() < 1e-6, "{:?}", p[1].origin);
        assert_eq!(rep.components[1], Definition::UnderDefined(3));
    }

    #[test]
    fn a_turned_block_turns_over_to_meet_the_face() {
        // Upside down and tilted: the bottom face points up.
        let f = Frame {
            origin: vec3(0.0, 0.0, 30.0),
            x: Vec3::X,
            y: vec3(0.0, -0.8, 0.6),
            z: vec3(0.0, -0.6, -0.8),
        };
        let mut p = vec![Frame::WORLD, f];
        let mates =
            [rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), top()), (Some(1), bottom()))];
        let rep = solve(&mut p, &[true, false], &mates);
        assert!(rep.ok(), "{rep:?}");
        assert!((p[1].z - Vec3::Z).length() < 1e-7, "{:?}", p[1].z);
        assert!((p[1].origin.z - 10.0).abs() < 1e-7);
    }

    #[test]
    fn pin_in_hole_concentric_and_seated() {
        // A plate with a hole along z at (20, 10), top face at z = 5; a pin of radius 4
        // whose axis is its local z, with its shoulder face at local z = 0 facing down.
        let hole = Shape::Cylinder { origin: vec3(20.0, 10.0, 0.0), axis: Vec3::Z, radius: 4.0 };
        let plate_top = plane(vec3(0.0, 0.0, 5.0), Vec3::Z);
        let pin = Shape::Cylinder { origin: Vec3::ZERO, axis: Vec3::Z, radius: 4.0 };
        let shoulder = plane(Vec3::ZERO, -Vec3::Z);
        let mut p = vec![Frame::WORLD, at(-7.0, 30.0, 40.0)];
        let mates = [
            rel(MateKind::Concentric, Alignment::Closest, (Some(0), hole), (Some(1), pin)),
            rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), plate_top), (Some(1), shoulder)),
        ];
        let rep = solve(&mut p, &[true, false], &mates);
        assert!(rep.ok(), "{rep:?}");
        assert!((p[1].origin - vec3(20.0, 10.0, 5.0)).length() < 1e-6, "{:?}", p[1].origin);
        // Free to spin about the pin's axis only.
        assert_eq!(rep.components[1], Definition::UnderDefined(1));
    }

    #[test]
    fn distance_and_angle() {
        let mut p = vec![Frame::WORLD, at(0.0, 0.0, 50.0)];
        let mates = [
            rel(
                MateKind::Distance { value: 12.5, flip: false },
                Alignment::AntiAligned,
                (Some(0), top()),
                (Some(1), bottom()),
            ),
            rel(MateKind::Angle { degrees: 30.0 }, Alignment::Aligned, (Some(0), left()), (Some(1), left())),
        ];
        let rep = solve(&mut p, &[true, false], &mates);
        assert!(rep.ok(), "{rep:?}");
        assert!((p[1].origin.z - 22.5).abs() < 1e-7, "{:?}", p[1].origin);
        assert!((p[1].z - Vec3::Z).length() < 1e-7);
        let ang = p[1].x.dot(Vec3::X).clamp(-1.0, 1.0).acos().to_degrees();
        assert!((ang - 30.0).abs() < 1e-6, "{ang}");
        // The faces stay parallel at the distance and the angle sets the turn, so the
        // block can only slide in x and y.
        assert_eq!(rep.components[1], Definition::UnderDefined(2));
    }

    #[test]
    fn conflicting_mates_are_reported() {
        let mut p = vec![Frame::WORLD, at(0.0, 0.0, 20.0)];
        let mates = [
            rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), top()), (Some(1), bottom())),
            rel(
                MateKind::Distance { value: 5.0, flip: false },
                Alignment::AntiAligned,
                (Some(0), top()),
                (Some(1), bottom()),
            ),
        ];
        let rep = solve(&mut p, &[true, false], &mates);
        assert!(!rep.ok());
        assert!(rep.mates.iter().any(|m| matches!(m, MateState::Unsatisfied(_))));
        assert_eq!(rep.components[1], Definition::OverDefined);
    }

    #[test]
    fn a_distance_that_repeats_other_mates_over_defines() {
        // Coincident faces already fix the gap at zero; a 0 mm distance on the same faces
        // agrees but is redundant. A parallel mate repeating them is allowed.
        let mut p = vec![Frame::WORLD, at(0.0, 0.0, 20.0)];
        let mates = [
            rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), top()), (Some(1), bottom())),
            rel(MateKind::Parallel, Alignment::AntiAligned, (Some(0), top()), (Some(1), bottom())),
            rel(
                MateKind::Distance { value: 0.0, flip: false },
                Alignment::AntiAligned,
                (Some(0), top()),
                (Some(1), bottom()),
            ),
        ];
        let rep = solve(&mut p, &[true, false], &mates);
        assert_eq!(rep.mates, vec![MateState::Satisfied, MateState::Satisfied, MateState::Redundant]);
        assert_eq!(rep.components[1], Definition::OverDefined);
        assert!((p[1].origin.z - 10.0).abs() < 1e-7);
    }

    #[test]
    fn lock_keeps_relative_placement_and_chains() {
        // Component 1 sits on fixed 0; component 2 is locked to 1.
        let rel_frame = Frame { origin: vec3(5.0, 0.0, 0.0), x: Vec3::Y, y: -Vec3::X, z: Vec3::Z };
        let mut p = vec![Frame::WORLD, at(1.0, 2.0, 30.0), at(-50.0, 0.0, 0.0)];
        let mates = [
            rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), top()), (Some(1), bottom())),
            rel(MateKind::Coincident, Alignment::Aligned, (Some(0), left()), (Some(1), left())),
            rel(MateKind::Coincident, Alignment::Aligned, (Some(0), front()), (Some(1), front())),
            Relation {
                kind: MateKind::Lock { relative: rel_frame },
                alignment: Alignment::Closest,
                a: Side { component: Some(1), shape: Shape::Point(Vec3::ZERO) },
                b: Side { component: Some(2), shape: Shape::Point(Vec3::ZERO) },
            },
        ];
        let rep = solve(&mut p, &[true, false, false], &mates);
        assert!(rep.ok(), "{rep:?}");
        assert!((p[2].origin - vec3(5.0, 0.0, 10.0)).length() < 1e-6, "{:?}", p[2].origin);
        assert!((p[2].x - Vec3::Y).length() < 1e-6);
        assert_eq!(rep.components[2], Definition::FullyDefined);
    }

    #[test]
    fn tangent_cylinder_on_plane_and_sphere_on_sphere() {
        let roller = Shape::Cylinder { origin: Vec3::ZERO, axis: Vec3::X, radius: 6.0 };
        let ball = Shape::Sphere { center: Vec3::ZERO, radius: 3.0 };
        let socket = Shape::Sphere { center: vec3(0.0, 0.0, 0.0), radius: 2.0 };
        let mut p = vec![Frame::WORLD, at(0.0, 0.0, 40.0), at(10.0, 0.0, 0.0)];
        let mates = [
            rel(MateKind::Tangent, Alignment::Closest, (Some(0), top()), (Some(1), roller)),
            rel(MateKind::Tangent, Alignment::Closest, (Some(0), socket), (Some(2), ball)),
        ];
        let rep = solve(&mut p, &[true, false, false], &mates);
        assert!(rep.ok(), "{rep:?}");
        assert!((p[1].origin.z - 16.0).abs() < 1e-7, "{:?}", p[1].origin);
        assert!(p[1].dir_to_world(Vec3::X).z.abs() < 1e-7);
        assert!((p[2].origin.length() - 5.0).abs() < 1e-7, "{:?}", p[2].origin);
    }

    #[test]
    fn mating_to_the_assembly_and_invalid_pairs() {
        let mut p = vec![at(0.0, 0.0, 7.0)];
        let mates = [
            rel(
                MateKind::Coincident,
                Alignment::Aligned,
                (None, plane(Vec3::ZERO, Vec3::Z)),
                (Some(0), bottom()),
            ),
            rel(MateKind::Tangent, Alignment::Closest, (None, Shape::Point(Vec3::ZERO)), (Some(0), top())),
        ];
        let rep = solve(&mut p, &[false], &mates);
        assert_eq!(rep.mates[0], MateState::Satisfied);
        assert!(matches!(rep.mates[1], MateState::Invalid(_)));
        // Aligned: the bottom's outward normal (-z) points along +z, so the block flips.
        assert!((p[0].z + Vec3::Z).length() < 1e-7, "{:?}", p[0].z);
        assert!(p[0].origin.z.abs() < 1e-7);
    }

    #[test]
    fn measuring_before_mating() {
        let f = at(0.0, 0.0, 18.0);
        let d = measure_now(
            &MateKind::Distance { value: 0.0, flip: false },
            Alignment::AntiAligned,
            (&Frame::WORLD, &top()),
            (&f, &bottom()),
        );
        assert_eq!(d, Some(8.0));
        let below = at(0.0, 0.0, -18.0);
        let d = measure_now(
            &MateKind::Distance { value: 0.0, flip: false },
            Alignment::AntiAligned,
            (&Frame::WORLD, &top()),
            (&below, &bottom()),
        );
        assert_eq!(d, Some(-28.0));
        let turned =
            Frame { origin: Vec3::ZERO, x: vec3(0.6, 0.8, 0.0), y: vec3(-0.8, 0.6, 0.0), z: Vec3::Z };
        let a = measure_now(
            &MateKind::Angle { degrees: 0.0 },
            Alignment::Aligned,
            (&Frame::WORLD, &left()),
            (&turned, &left()),
        )
        .unwrap_or_default();
        assert!((a - 0.8f64.atan2(0.6).to_degrees()).abs() < 1e-9, "{a}");
    }

    #[test]
    fn frames_compose_and_relate() {
        let a = Frame { origin: vec3(1.0, 2.0, 3.0), x: Vec3::Y, y: -Vec3::X, z: Vec3::Z };
        let b = Frame { origin: vec3(-4.0, 0.5, 9.0), x: Vec3::Z, y: Vec3::X, z: Vec3::Y };
        let r = relative(&a, &b);
        let back = compose(&a, &r);
        assert!((back.origin - b.origin).length() < 1e-12);
        assert!((back.x - b.x).length() < 1e-12 && (back.z - b.z).length() < 1e-12);
    }

    fn assert_frame(f: &Frame, origin: Vec3, x: Vec3, z: Vec3) {
        let close = |a: Vec3, b: Vec3| (a - b).length() < 1e-9;
        assert!(close(f.origin, origin), "origin {:?}, want {origin:?}", f.origin);
        assert!(close(f.x, x), "x {:?}, want {x:?}", f.x);
        assert!(close(f.z, z), "z {:?}, want {z:?}", f.z);
    }

    /// A pin of radius 4 along its local z, held concentric in a hole along z at (20, 10):
    /// it can slide along the hole and turn in it.
    fn pin_in_hole() -> (Vec<Frame>, [bool; 2], Vec<Relation>) {
        let hole = Shape::Cylinder { origin: vec3(20.0, 10.0, 0.0), axis: Vec3::Z, radius: 4.0 };
        let pin = Shape::Cylinder { origin: Vec3::ZERO, axis: Vec3::Z, radius: 4.0 };
        let mates = vec![rel(MateKind::Concentric, Alignment::Closest, (Some(0), hole), (Some(1), pin))];
        let mut p = vec![Frame::WORLD, at(20.0, 10.0, 0.0)];
        let rep = solve(&mut p, &[true, false], &mates);
        assert!(rep.ok(), "{rep:?}");
        assert_eq!(rep.components[1], Definition::UnderDefined(2));
        (p, [true, false], mates)
    }

    #[test]
    fn dragging_a_pin_slides_and_turns_it_in_its_hole() {
        let (p, fixed, mates) = pin_in_hole();
        let mut drag = Drag::new(&p, &fixed, &mates, 1).unwrap();
        assert_eq!(drag.freedom(), 2);
        // Grab the pin's side at height 3 and pull it up 12 mm and round to the +y side,
        // further out than the pin reaches: it slides up 12 and turns a quarter turn, and
        // the grabbed point stops on the pin's radius.
        let point = vec3(4.0, 0.0, 3.0);
        let out = drag.to(DragGoal::Move { point, target: vec3(20.0, 18.0, 15.0) }).to_vec();
        assert_frame(&out[1], vec3(20.0, 10.0, 12.0), Vec3::Y, Vec3::Z);
        assert!((out[1].to_world3(point) - vec3(20.0, 14.0, 15.0)).length() < 1e-9);
        // The fixed plate never moves.
        assert_eq!(out[0], Frame::WORLD);
        // Pulling straight along the axis slides it back without turning it.
        let out = drag.to(DragGoal::Move { point, target: vec3(20.0, 14.0, -2.0) }).to_vec();
        assert_frame(&out[1], vec3(20.0, 10.0, -5.0), Vec3::Y, Vec3::Z);
    }

    #[test]
    fn turning_a_pin_keeps_only_the_turn_about_its_axis() {
        let (p, fixed, mates) = pin_in_hole();
        let pivot = vec3(0.0, 0.0, 5.0);
        let mut drag = Drag::new(&p, &fixed, &mates, 1).unwrap();
        let a = 0.7f64;
        let out = drag.to(DragGoal::Turn { pivot, turn: vec3(0.0, 0.0, a) }).to_vec();
        assert_frame(&out[1], vec3(20.0, 10.0, 0.0), vec3(a.cos(), a.sin(), 0.0), Vec3::Z);
        // A turn about an axis across the hole is not free: nothing moves.
        let mut drag = Drag::new(&p, &fixed, &mates, 1).unwrap();
        let out = drag.to(DragGoal::Turn { pivot, turn: vec3(0.5, 0.0, 0.0) }).to_vec();
        assert_frame(&out[1], vec3(20.0, 10.0, 0.0), Vec3::X, Vec3::Z);
    }

    /// A 10 mm block on a fixed block, its bottom on the top face and its left face flush
    /// with the left face: it can only slide along y.
    fn slider() -> (Vec<Frame>, Vec<bool>, Vec<Relation>) {
        let mates = vec![
            rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), top()), (Some(1), bottom())),
            rel(MateKind::Coincident, Alignment::Aligned, (Some(0), left()), (Some(1), left())),
        ];
        let mut p = vec![Frame::WORLD, at(0.0, 3.0, 10.0)];
        let rep = solve(&mut p, &[true, false], &mates);
        assert!(rep.ok(), "{rep:?}");
        assert_eq!(rep.components[1], Definition::UnderDefined(1));
        (p, vec![true, false], mates)
    }

    #[test]
    fn dragging_a_slider_moves_it_only_along_its_slide() {
        let (p, fixed, mates) = slider();
        let mut drag = Drag::new(&p, &fixed, &mates, 1).unwrap();
        assert_eq!(drag.freedom(), 1);
        // Grab the middle of its top and pull up, across and along: only the pull along y
        // is taken.
        let point = vec3(5.0, 5.0, 10.0);
        let out = drag.to(DragGoal::Move { point, target: vec3(30.0, 25.0, 40.0) }).to_vec();
        assert_frame(&out[1], vec3(0.0, 20.0, 10.0), Vec3::X, Vec3::Z);
        // A turn drag cannot turn it.
        let out = drag.to(DragGoal::Turn { pivot: point, turn: vec3(0.0, 0.0, 1.0) }).to_vec();
        assert_frame(&out[1], vec3(0.0, 20.0, 10.0), Vec3::X, Vec3::Z);
    }

    #[test]
    fn a_floating_component_slides_with_the_pointer_and_turns_about_its_pivot() {
        let p = vec![Frame::WORLD, at(5.0, 5.0, 5.0)];
        let fixed = [true, false];
        let mut drag = Drag::new(&p, &fixed, &[], 1).unwrap();
        assert_eq!(drag.freedom(), 6);
        let point = vec3(10.0, 2.0, 7.0);
        let out = drag.to(DragGoal::Move { point, target: vec3(-20.0, 4.0, 33.0) }).to_vec();
        // Pure translation: the grabbed point lands on the target and nothing turns.
        assert_frame(&out[1], vec3(-30.0, 2.0, 26.0), Vec3::X, Vec3::Z);
        let mut drag = Drag::new(&p, &fixed, &[], 1).unwrap();
        let pivot = vec3(5.0, 5.0, 5.0);
        let a = std::f64::consts::FRAC_PI_2;
        let out = drag.to(DragGoal::Turn { pivot, turn: vec3(a, 0.0, 0.0) }).to_vec();
        // A quarter turn about x through the pivot (10, 10, 10): the pivot stays put.
        assert!((out[1].to_world3(pivot) - vec3(10.0, 10.0, 10.0)).length() < 1e-9);
        assert_frame(&out[1], vec3(5.0, 15.0, 5.0), Vec3::X, -Vec3::Y);
    }

    #[test]
    fn components_mated_to_the_dragged_one_follow_it() {
        let (mut p, mut fixed, mut mates) = slider();
        // A third block stacked on the slider, flush with its left and front faces.
        p.push(at(0.0, 3.0, 20.0));
        fixed.push(false);
        mates.push(rel(MateKind::Coincident, Alignment::AntiAligned, (Some(1), top()), (Some(2), bottom())));
        mates.push(rel(MateKind::Coincident, Alignment::Aligned, (Some(1), left()), (Some(2), left())));
        mates.push(rel(MateKind::Coincident, Alignment::Aligned, (Some(1), front()), (Some(2), front())));
        let rep = solve(&mut p, &fixed, &mates);
        assert!(rep.ok(), "{rep:?}");
        // Dragging the top block slides both: it has the slider's freedom.
        let mut drag = Drag::new(&p, &fixed, &mates, 2).unwrap();
        assert_eq!(drag.freedom(), 1);
        let out =
            drag.to(DragGoal::Move { point: vec3(5.0, 5.0, 10.0), target: vec3(0.0, -2.0, 30.0) }).to_vec();
        assert_frame(&out[1], vec3(0.0, -7.0, 10.0), Vec3::X, Vec3::Z);
        assert_frame(&out[2], vec3(0.0, -7.0, 20.0), Vec3::X, Vec3::Z);
        assert_eq!(drag.start()[2].origin, vec3(0.0, 3.0, 20.0));
    }

    #[test]
    fn fixed_and_fully_defined_components_refuse_to_drag() {
        let mut p = vec![Frame::WORLD, at(3.0, -4.0, 25.0)];
        let fixed = [true, false];
        let mates = [
            rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), top()), (Some(1), bottom())),
            rel(MateKind::Coincident, Alignment::Aligned, (Some(0), left()), (Some(1), left())),
            rel(MateKind::Coincident, Alignment::Aligned, (Some(0), front()), (Some(1), front())),
        ];
        solve(&mut p, &fixed, &mates);
        assert_eq!(Drag::new(&p, &fixed, &mates, 0).err(), Some(DragRefusal::Fixed));
        assert_eq!(Drag::new(&p, &fixed, &mates, 1).err(), Some(DragRefusal::FullyDefined));
        assert_eq!(Drag::new(&p, &fixed, &mates, 7).err(), Some(DragRefusal::Missing));
        // Two faces held 10 mm and 12 mm apart cannot both hold: over defined.
        let mut p = vec![Frame::WORLD, at(0.0, 0.0, 30.0)];
        let mut clash = mates.to_vec();
        clash.push(rel(
            MateKind::Distance { value: 2.0, flip: false },
            Alignment::AntiAligned,
            (Some(0), top()),
            (Some(1), bottom()),
        ));
        solve(&mut p, &fixed, &clash);
        assert_eq!(Drag::new(&p, &fixed, &clash, 1).err(), Some(DragRefusal::OverDefined));
    }

    #[test]
    fn a_door_on_a_hinge_swings_to_follow_the_pointer() {
        // The hinge pin is 10 mm behind the door's origin along its x; the door's bottom
        // rests on the floor, so it can only swing about the hinge.
        let hinge = Shape::Cylinder { origin: Vec3::ZERO, axis: Vec3::Z, radius: 2.0 };
        let pin = Shape::Cylinder { origin: vec3(-10.0, 0.0, 0.0), axis: Vec3::Z, radius: 2.0 };
        let floor = plane(Vec3::ZERO, Vec3::Z);
        let mates = vec![
            rel(MateKind::Concentric, Alignment::Closest, (Some(0), hinge), (Some(1), pin)),
            rel(MateKind::Coincident, Alignment::AntiAligned, (Some(0), floor), (Some(1), bottom())),
        ];
        let mut p = vec![Frame::WORLD, at(10.0, 0.0, 0.0)];
        let fixed = [true, false];
        let rep = solve(&mut p, &fixed, &mates);
        assert!(rep.ok(), "{rep:?}");
        let mut drag = Drag::new(&p, &fixed, &mates, 1).unwrap();
        assert_eq!(drag.freedom(), 1);
        // Grab its far edge, 30 mm from the hinge, and pull it round past a quarter turn
        // and out of reach: it swings a quarter turn about the hinge.
        let point = vec3(20.0, 0.0, 5.0);
        let out = drag.to(DragGoal::Move { point, target: vec3(0.0, 50.0, 9.0) }).to_vec();
        assert_frame(&out[1], vec3(0.0, 10.0, 0.0), Vec3::Y, Vec3::Z);
    }
}
