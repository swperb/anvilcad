//! Rolling-ball fillets on any edge between two faces.
//!
//! The round is what a ball of the fillet's radius sweeps while rolling along the edge in
//! contact with both faces. Its centre runs where the two faces, offset by the radius
//! (into the part at a convex edge, out of it at a concave one), meet. Each cross-section
//! is exact: the section is solved in the plane square to the edge, by Newton's method on
//! the two faces' signed distances, and between the ball's two contact points the round
//! is a circular arc about the centre (a rational quadratic, exactly). The sections are
//! joined along the edge into a B-spline surface (cubic along the edge, rational
//! quadratic across it), with more sections where the surface between them strays
//! from the exact sections by more than [`FIT`].
//!
//! As for the other blends ([`crate::blend`]), the round is applied as an exact boolean
//! with a tool: the round closed by sides pushed off the faces, swept along the edge with
//! flat ends square to the ball's path. The round touches the two faces along its
//! contact curves by construction, so the boolean is told so rather than tracing a
//! touching contact.
//!
//! The behaviour is specified in `docs/re/fillet-curved-edges.md`.

use crate::blend::{Blend, Profile};
use crate::geom::{Curve, Frame, Surface};
use crate::patch::SplineSurface;
use crate::size_law::{RunLaw, SizeLaw, Transition};
use crate::spline::Spline;
use crate::topo::{Coedge, Edge, EdgeId, Face, FaceTag, Loop, Solid};
use crate::{KernelError, Result, boolean, check};
use glam::DVec3;
use std::sync::Arc;

/// How far the round may stray from the exact rolling-ball sections (mm).
const FIT: f64 = 1e-7;

/// A blend tool, whether its edge is convex (the tool is cut away) rather than concave
/// (the tool is added), and the (solid face, tool face) pairs it touches by construction.
pub type Tool = (Solid, bool, Vec<(usize, usize)>);

/// Most sections along one edge.
const MAX_SECTIONS: usize = 4000;

/// How many splits in a row an interval's error may stall before the round is refused.
const STALLS: u32 = 3;

/// The stall count of an interval of width `dt` (in legs) whose error is `err`, split
/// from one whose error was `parent` and whose count was `strikes`. Halving an interval
/// divides a smooth round's error by about 16 (the cubic between sections is good to
/// the fourth power of their spacing), and by 2 to 4 where the edge or a face is only
/// once or twice differentiable. One whose error falls by less than that, once the
/// intervals are short, has stalled: it is at the sections' noise and halving it again
/// will not help (#218, where the refinement ran for 90 s at such intervals before
/// reaching [`MAX_SECTIONS`]). A few stalls in a row refuse the round at once.
fn stalls(parent: f64, err: f64, dt: f64, strikes: u32) -> u32 {
    if dt <= 1.0 / 64.0 && err > 0.7 * parent { strikes + 1 } else { 0 }
}

fn refuse<T>(msg: impl Into<String>) -> Result<T> {
    Err(KernelError::Unsupported(msg.into()))
}

/// Signed distance from `x` to a face's surface, positive outside the part.
fn outside(face: &Face, x: DVec3) -> f64 {
    let d = match &face.surface {
        Surface::BSpline(sp) => {
            // On the patch extended a little past its edges, where an edge's end lies.
            let st = sp.closest_precise(x);
            (x - sp.eval_st(st)).dot(sp.normal_precise(st))
        }
        s => crate::freeform::signed(s, x),
    };
    if face.reversed { -d } else { d }
}

/// The point of a face's surface nearest `x`, and the outward normal there.
fn foot(face: &Face, x: DVec3) -> (DVec3, DVec3) {
    match &face.surface {
        Surface::BSpline(sp) => {
            let st = sp.closest_precise(x);
            let n = sp.normal_precise(st);
            (sp.eval_st(st), if face.reversed { -n } else { n })
        }
        _ => {
            let n = face.normal_at(x);
            (x - n * outside(face, x), n)
        }
    }
}

/// The curvature at the shoulder point (the middle, t = 1/2) of the rational quadratic
/// from `a` to `b` with corner `c` weighted `w`.
fn shoulder_curvature(a: DVec3, c: DVec3, b: DVec3, w: f64) -> f64 {
    // At t = 1/2 the weight's rate of change is zero, so x' = N'/W and x'' = (N'' - x W'')/W
    // for the homogeneous numerator N and weight W.
    let wm = 0.5 * (1.0 + w);
    let x = (a + c * (2.0 * w) + b) / (4.0 * wm);
    let d1 = (b - a) / wm;
    let d2 = ((a - c * (2.0 * w) + b) * 2.0 - x * (4.0 * (1.0 - w))) / wm;
    d1.cross(d2).length() / d1.length().powi(3)
}

/// The weight of the conic from `a` to `b` about corner `c` whose radius of curvature at
/// its shoulder point is `radius`, or `None` when no conic has it. The shoulder's
/// curvature grows with the weight, from nothing (the chord) to without bound (the
/// corner), so the weight is found by bisection on rho = w / (1 + w).
fn conic_weight_for(a: DVec3, c: DVec3, b: DVec3, radius: f64) -> Option<f64> {
    let want = 1.0 / radius;
    let k = |rho: f64| shoulder_curvature(a, c, b, rho / (1.0 - rho));
    let (mut lo, mut hi) = (1e-6, 1.0 - 1e-6);
    if !(k(lo) < want && k(hi) > want) {
        return None;
    }
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        if k(mid) < want {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo < 1e-15 {
            break;
        }
    }
    let rho = 0.5 * (lo + hi);
    Some(rho / (1.0 - rho))
}

/// The curvature of `face` at `p` (on it) along the unit tangent `d`, signed so that the
/// face bends towards its outward normal times the result: the normal's turn along `d`.
fn normal_curvature(face: &Face, p: DVec3, d: DVec3, size: f64) -> f64 {
    let h = 1e-4 * size;
    let (n0, n1) = (foot(face, p - d * h).1, foot(face, p + d * h).1);
    -(n1 - n0).dot(d) / (2.0 * h)
}

/// How far the quartic's first and last control legs run towards the corner, as a
/// fraction of the way from the contact.
const QUARTIC_REACH: f64 = 0.5;

/// The inner control points of the curvature-continuous round from `a` (on `fa`) to `b`
/// (on `fb`), whose tangents meet at `corner`: a quartic leaving each contact along the
/// tangent, its second and fourth control points half way to the corner, and its middle
/// one placed so that the curvature at each end is the face's own there.
fn continuous_quartic(a: DVec3, corner: DVec3, b: DVec3, fa: &Face, fb: &Face) -> Option<[DVec3; 3]> {
    let (la, lb) = ((corner - a).length() * QUARTIC_REACH, (corner - b).length() * QUARTIC_REACH);
    let (ta, tb) = ((corner - a).normalize_or_zero(), (corner - b).normalize_or_zero());
    let (na, nb) = (foot(fa, a).1, foot(fb, b).1);
    let size = la.max(lb);
    // A quartic's curvature at its start is 3/4 of its middle control point's offset
    // from the start tangent over the first leg squared.
    let (alpha, beta) = (
        4.0 / 3.0 * la * la * normal_curvature(fa, a, ta, size),
        4.0 / 3.0 * lb * lb * normal_curvature(fb, b, tb, size),
    );
    // The middle point is the corner moved along the tangents: along B's tangent to set
    // its offset from A's, and along A's to set its offset from B's.
    let (sa, sb) = (tb.dot(na), ta.dot(nb));
    if sa.abs() < 1e-9 || sb.abs() < 1e-9 {
        return None;
    }
    let mid = corner + tb * (alpha / sa) + ta * (beta / sb);
    Some([a + (corner - a) * QUARTIC_REACH, mid, b + (corner - b) * QUARTIC_REACH])
}

/// One cross-section of the tool: the ball's centre, its contact points on face A and B,
/// the corner where the round's end tangents meet (with the arc's middle weight), and
/// the corners of the sides pushed off the faces.
#[derive(Clone, Copy, Debug)]
struct Section {
    /// The point of the edge (or run) the section is square to.
    edge: DVec3,
    centre: DVec3,
    a: DVec3,
    b: DVec3,
    corner: DVec3,
    weight: f64,
    a_off: DVec3,
    b_off: DVec3,
    corner_off: DVec3,
    /// A curvature-continuous round's inner control points (a quartic from A to B), when
    /// the round is not a conic.
    quartic: Option<[DVec3; 3]>,
}

/// A section's rows: the round's control points from A to B, then B pushed, the corner
/// pushed and A pushed (the last row repeated to fill).
type Rows = [(DVec3, f64); 8];

impl Section {
    /// The section's rows in homogeneous form (point times weight, weight), in profile
    /// order: contact A, the round's inner control points (the conic's corner, weighted,
    /// or a quartic's three), contact B, then the pushed sides.
    fn rows(&self) -> Rows {
        let a_off = (self.a_off, 1.0);
        match self.quartic {
            None => [
                (self.a, 1.0),
                (self.corner * self.weight, self.weight),
                (self.b, 1.0),
                (self.b_off, 1.0),
                (self.corner_off, 1.0),
                a_off,
                a_off,
                a_off,
            ],
            Some([q1, q2, q3]) => [
                (self.a, 1.0),
                (q1, 1.0),
                (q2, 1.0),
                (q3, 1.0),
                (self.b, 1.0),
                (self.b_off, 1.0),
                (self.corner_off, 1.0),
                a_off,
            ],
        }
    }
}

/// One edge of the run the ball rolls along: its faces on the run's two sides, and its
/// parameter range and direction of travel.
struct Leg<'a> {
    id: EdgeId,
    edge: &'a Edge,
    fa: usize,
    fb: usize,
    lo: f64,
    hi: f64,
    dir: f64,
}

/// How a chamfer's bevel is set out in each section.
#[derive(Clone, Copy, PartialEq)]
enum BevelKind {
    /// The same distance from the edge on both faces (as a chord in the section).
    Equal,
    /// The distance from the edge on side A's face, leaving it at this angle (radians).
    Angle(f64),
    /// Between where a ball of the distance would touch the faces: the faces offset by
    /// the distance meet at its centre.
    Offset,
    /// `radius` from the edge on side A's face and this on side B's (each as a chord in
    /// the section).
    Distances(f64),
}

/// Rates of change of a section's rows along the run.
type Rates = Rows;

struct Roller<'a> {
    solid: &'a Solid,
    /// The run's edges in order of travel. The run's parameter `t` goes from 0 to the
    /// number of legs, leg `k` taking `k..k + 1`.
    legs: Vec<Leg<'a>>,
    /// The fillet's radius, or the chamfer's distance (the largest, for a variable one).
    radius: f64,
    /// A two-distance chamfer's second distance (when the size does not vary).
    other: f64,
    /// How the size varies along the run, for a variable blend (see
    /// `docs/re/variable-size-blends.md`), with each leg's length and where along the run
    /// it starts.
    law: Option<Varying>,
    /// A chamfer's straight bevel rather than a fillet's round.
    bevel: bool,
    /// A round's profile, when it is not the ball's circular arc.
    profile: Option<Profile>,
    /// Which bevel.
    kind: BevelKind,
    /// Whether the run is convex (the tool is cut away).
    convex: bool,
    /// How far the sides are pushed off the faces.
    push: f64,
    /// The run closes on itself (round a hole's rim, a slot's outline): its parameter
    /// wraps instead of carrying on past its ends.
    closed: bool,
    size: f64,
}

/// A variable blend's sizes along its run, laid out by length.
struct Varying {
    law: RunLaw,
    /// Each leg's length, and the length of the run before it.
    lens: Vec<f64>,
    offs: Vec<f64>,
    /// Each leg's parameter speed is constant (a line or a circle), so length along it is
    /// in proportion to the parameter.
    uniform: Vec<bool>,
    /// Past an open run's start and end: the size and second distance at the end, and
    /// their rates of change with length going outwards.
    ends: [(f64, f64, f64, f64); 2],
}

/// Gauss-Legendre nodes and weights on [0, 1] (eight points).
const GAUSS: [(f64, f64); 8] = [
    (0.019_855_071_751_231_856, 0.050_614_268_145_188_1),
    (0.101_666_761_293_186_63, 0.111_190_517_226_687_24),
    (0.237_233_795_041_835_5, 0.156_853_322_938_943_64),
    (0.408_282_678_752_175, 0.181_341_891_689_181),
    (0.591_717_321_247_825, 0.181_341_891_689_181),
    (0.762_766_204_958_164_5, 0.156_853_322_938_943_64),
    (0.898_333_238_706_813_4, 0.111_190_517_226_687_24),
    (0.980_144_928_248_768_1, 0.050_614_268_145_188_1),
];

/// Pieces each leg's length is integrated over.
const LENGTH_PIECES: usize = 16;

impl Roller<'_> {
    fn span(&self) -> f64 {
        self.legs.len() as f64
    }

    /// The fraction of leg `k`'s parameter at which its length from its start is the
    /// fraction `f` of its whole length.
    fn leg_param(&self, k: usize, f: f64) -> f64 {
        match &self.law {
            Some(v) if !v.uniform[k] => self.legs[k].param_for(f * v.lens[k]),
            _ => f,
        }
    }

    /// Length along the run at `t`: negative before an open run's start, past its whole
    /// length after its end.
    fn length_at(&self, v: &Varying, t: f64) -> f64 {
        let n = self.span();
        let total = v.offs[self.legs.len() - 1] + v.lens[self.legs.len() - 1];
        if !self.closed && t < 0.0 {
            return t * self.on_leg(0, 0.0).1.length();
        }
        if !self.closed && t > n {
            return total + (t - n) * self.on_leg(self.legs.len() - 1, 1.0).1.length();
        }
        let tt = if self.closed { t.rem_euclid(n) } else { t };
        let (k, u) = self.leg_of(tt);
        let along = if v.uniform[k] { u * v.lens[k] } else { self.legs[k].length_to(u) };
        v.offs[k] + along
    }

    /// The size (the fillet's radius, or the chamfer's distance) and a two-distance
    /// chamfer's second distance at `t`.
    fn size_at(&self, t: f64) -> (f64, f64) {
        let Some(v) = &self.law else { return (self.radius, self.other) };
        let x = self.length_at(v, t);
        let total = v.offs[self.legs.len() - 1] + v.lens[self.legs.len() - 1];
        if !self.closed && (x < 0.0 || x > total) {
            let (s, o, ds, dout) = if x < 0.0 { v.ends[0] } else { v.ends[1] };
            let out = if x < 0.0 { -x } else { x - total };
            return (s + ds * out, o + dout * out);
        }
        v.law.at(x)
    }

    /// The centre's signed distance from both faces at `t`: inside at a convex edge.
    fn target(&self, t: f64) -> f64 {
        let r = self.size_at(t).0;
        if self.convex { -r } else { r }
    }

    /// The degree of the round (or bevel) across the section: the row of contact B.
    fn degree(&self) -> usize {
        if self.profile == Some(Profile::CurvatureContinuous) { 4 } else { 2 }
    }

    /// The leg at `t` within the run, and the point and direction of travel (per unit of
    /// `t`) at the fraction `u` along it.
    fn on_leg(&self, k: usize, u: f64) -> (DVec3, DVec3) {
        self.legs[k].at(u)
    }

    /// Which leg holds `t`, and how far along it. An end of a leg belongs to the leg it
    /// starts, except the run's last end.
    fn leg_of(&self, t: f64) -> (usize, f64) {
        let n = self.legs.len();
        let k = (t.floor().max(0.0) as usize).min(n - 1);
        (k, t - k as f64)
    }

    /// The point of the run at `t`: wrapping round a closed run, carried on in a straight
    /// line past an open run's ends.
    fn position(&self, t: f64) -> DVec3 {
        let n = self.span();
        let t = if self.closed { t.rem_euclid(n) } else { t };
        if !self.closed && t < 0.0 {
            let (p, d) = self.on_leg(0, 0.0);
            return p + d * t;
        }
        if !self.closed && t > n {
            let (p, d) = self.on_leg(self.legs.len() - 1, 1.0);
            return p + d * (t - n);
        }
        let (k, u) = self.leg_of(t);
        self.on_leg(k, u).0
    }

    /// A point of the run at `t` and its unit direction of travel, from the leg there.
    fn point(&self, t: f64) -> (DVec3, DVec3) {
        let n = self.span();
        // Past an open run's ends it carries on straight.
        if !self.closed && (t < 0.0 || t > n) {
            let (k, u) = if t < 0.0 { (0, 0.0) } else { (self.legs.len() - 1, 1.0) };
            return (self.position(t), self.on_leg(k, u).1.normalize_or_zero());
        }
        // From the leg holding `t` alone: the legs meet smoothly, but their speeds
        // differ, so a difference taken across a join would be a little off.
        let tt = if self.closed { t.rem_euclid(n) } else { t };
        let (k, u) = self.leg_of(tt);
        let (p, d) = self.on_leg(k, u);
        (p, d.normalize_or_zero())
    }

    /// The exact section in the plane square to the run at `t`, its centre found from
    /// `guess`, between the faces of the leg there.
    fn section(&self, t: f64, near: &Section) -> Option<Section> {
        match (self.bevel, self.kind) {
            (false, _) => self.round_section(t, near),
            (true, BevelKind::Equal) => {
                let c = self.size_at(t).0;
                self.bevel_section(t, c, c)
            }
            (true, BevelKind::Distances(_)) => {
                let (c, other) = self.size_at(t);
                self.bevel_section(t, c, other)
            }
            (true, BevelKind::Angle(angle)) => self.angle_section(t, angle),
            (true, BevelKind::Offset) => {
                // The ball's contacts, joined straight.
                let s = self.round_section(t, near)?;
                let leg = &self.legs[self.leg_at(t)];
                Some(self.bevel_between(s.edge, s.a, s.b, leg))
            }
        }
    }

    /// The leg the section at `t` uses.
    fn leg_at(&self, t: f64) -> usize {
        let n = self.span();
        let tt = if self.closed { t.rem_euclid(n) } else { t.clamp(0.0, n) };
        self.leg_of(tt).0
    }

    /// A bevel section from `a` (on side A's face) straight to `b` (on side B's), the
    /// edge's point there being `e`, its sides pushed off the faces (out of the part at a
    /// convex edge, into it at a concave one).
    fn bevel_between(&self, e: DVec3, a: DVec3, b: DVec3, leg: &Leg) -> Section {
        let (fa, fb) = (&self.solid.faces[leg.fa], &self.solid.faces[leg.fb]);
        let sign = if self.convex { 1.0 } else { -1.0 };
        let (da, db) = (foot(fa, a).1 * sign, foot(fb, b).1 * sign);
        let corner = (a + b) * 0.5;
        Section {
            edge: e,
            centre: corner,
            a,
            b,
            corner,
            weight: 1.0,
            a_off: a + da * self.push,
            b_off: b + db * self.push,
            corner_off: e + (da + db) * self.push,
            quartic: None,
        }
    }

    /// The exact angle-distance chamfer section at `t`: the point on side A's face the
    /// chamfer's distance from the edge (as for an equal-distance bevel), and from it a
    /// straight line leaving that face at `angle` across the corner to side B's face.
    fn angle_section(&self, t: f64, angle: f64) -> Option<Section> {
        let c = self.size_at(t).0;
        let first = self.bevel_section(t, c, c)?;
        let (e, a) = (first.edge, first.a);
        let leg = &self.legs[self.leg_at(t)];
        let (fa, fb) = (&self.solid.faces[leg.fa], &self.solid.faces[leg.fb]);
        let na = foot(fa, a).1;
        // Along face A back towards the edge, then turned by the angle across the corner
        // (into the part at a convex edge, out of it at a concave one).
        let back = ((e - a) - na * (e - a).dot(na)).normalize_or_zero();
        let across = if self.convex { -na } else { na };
        let dir = back * angle.cos() + across * angle.sin();
        // Where that line meets side B's face, by Newton's method from the flat estimate.
        let mut l = (e - a).length();
        let tol = 1e-13 * self.size;
        for _ in 0..60 {
            let p = a + dir * l;
            let f = outside(fb, p);
            if f.abs() < tol {
                let b = p;
                return Some(self.bevel_between(e, a, b, leg));
            }
            let d = foot(fb, p).1.dot(dir);
            if d.abs() < 1e-12 {
                return None;
            }
            l -= f / d;
            if l <= 0.0 {
                return None;
            }
        }
        None
    }

    /// The exact rolling-ball section at `t`, its centre found from `near`'s.
    fn round_section(&self, t: f64, near: &Section) -> Option<Section> {
        let guess = near.centre;
        let (e, tangent) = self.point(t);
        let n = self.span();
        let tt = if self.closed { t.rem_euclid(n) } else { t.clamp(0.0, n) };
        let leg = &self.legs[self.leg_of(tt).0];
        let u1 = tangent.any_orthonormal_vector();
        let u2 = tangent.cross(u1);
        let (fa, fb) = (&self.solid.faces[leg.fa], &self.solid.faces[leg.fb]);
        let mut x = glam::DVec2::new((guess - e).dot(u1), (guess - e).dot(u2));
        let tol = 1e-13 * self.size;
        let mut ok = false;
        let target = self.target(t);
        for _ in 0..60 {
            let c = e + u1 * x.x + u2 * x.y;
            let (ra, rb) = (outside(fa, c) - target, outside(fb, c) - target);
            if ra.abs() < tol && rb.abs() < tol {
                ok = true;
                break;
            }
            let (na, nb) = (foot(fa, c).1, foot(fb, c).1);
            let (j11, j12, j21, j22) = (na.dot(u1), na.dot(u2), nb.dot(u1), nb.dot(u2));
            let det = j11 * j22 - j12 * j21;
            if det.abs() < 1e-12 {
                return None;
            }
            x -= glam::DVec2::new((j22 * ra - j12 * rb) / det, (j11 * rb - j21 * ra) / det);
        }
        if !ok {
            return None;
        }
        let centre = e + u1 * x.x + u2 * x.y;
        let (a, _) = foot(fa, centre);
        let (b, _) = foot(fb, centre);
        let r = target.abs();
        let (da, db) = ((a - centre) / r, (b - centre) / r);
        let half = 0.5 * da.angle_between(db);
        if !(half > 1e-6 && half < 0.5 * std::f64::consts::PI - 1e-6) {
            return None;
        }
        let bis = (da + db).normalize();
        let corner = centre + bis * (r / half.cos());
        let (weight, quartic) = match self.profile {
            None => (half.cos(), None),
            Some(Profile::ConicRho(rho)) => (rho / (1.0 - rho), None),
            Some(Profile::ConicRadius(radius)) => (conic_weight_for(a, corner, b, radius)?, None),
            Some(Profile::CurvatureContinuous) => (1.0, Some(continuous_quartic(a, corner, b, fa, fb)?)),
        };
        Some(Section {
            edge: e,
            centre,
            a,
            b,
            corner,
            weight,
            a_off: a + da * self.push,
            b_off: b + db * self.push,
            corner_off: corner + bis * (self.push / half.cos()),
            quartic,
        })
    }
}

impl Roller<'_> {
    /// The bevel's section at `t`: from the point `ca` from the edge on side A's face to
    /// the point `cb` from it on side B's, each a chord in the plane square to the run.
    fn bevel_section(&self, t: f64, ca: f64, cb: f64) -> Option<Section> {
        let (e, tangent) = self.point(t);
        let n = self.span();
        let tt = if self.closed { t.rem_euclid(n) } else { t.clamp(0.0, n) };
        let leg = &self.legs[self.leg_of(tt).0];
        let u1 = tangent.any_orthonormal_vector();
        let u2 = tangent.cross(u1);
        let tol = 1e-13 * self.size;
        let on = |face: &Face, guess: DVec3, c: f64| -> Option<DVec3> {
            let mut x = glam::DVec2::new((guess - e).dot(u1), (guess - e).dot(u2));
            for _ in 0..60 {
                let p = e + u1 * x.x + u2 * x.y;
                let (f1, f2) = (outside(face, p), (p - e).length_squared() - c * c);
                if f1.abs() < tol && f2.abs() < tol * c {
                    return Some(p);
                }
                let nf = foot(face, p).1;
                let d = (p - e) * 2.0;
                let (j11, j12, j21, j22) = (nf.dot(u1), nf.dot(u2), d.dot(u1), d.dot(u2));
                let det = j11 * j22 - j12 * j21;
                if det.abs() < 1e-14 {
                    return None;
                }
                x -= glam::DVec2::new((j22 * f1 - j12 * f2) / det, (j11 * f2 - j21 * f1) / det);
            }
            None
        };
        let (fa, fb) = (&self.solid.faces[leg.fa], &self.solid.faces[leg.fb]);
        // A first guess along each face, square to the run and the face's normal, away
        // from the other face (as at a convex edge, or towards it at a concave one).
        let (na, nb) = (foot(fa, e).1, foot(fb, e).1);
        let away = |n: DVec3, other: DVec3| {
            let w = tangent.cross(n).normalize_or_zero();
            if (w.dot(other) < 0.0) == self.convex { w } else { -w }
        };
        let a = on(fa, e + away(na, nb) * ca, ca)?;
        let b = on(fb, e + away(nb, na) * cb, cb)?;
        Some(self.bevel_between(e, a, b, leg))
    }
}

/// The tool for a rolling-ball fillet of `radius` on `edge`, whether the edge is convex
/// (the tool is cut away) or concave (the tool is added), and the (solid face, tool face)
/// pairs that touch along the round's contact curves. Tool faces are tagged as the other
/// blends' are (`tag_base`, `tag_base + 2` for the round, `tag_base + 4`).
pub fn rolling_tool(solid: &Solid, edge: EdgeId, blend: Blend, tag_base: u32) -> Result<Tool> {
    rolling_run_tool(solid, &[edge], blend, tag_base)
}

/// Like [`rolling_tool`], for edges that run smoothly one into the next (in any order):
/// one ball rolls along the whole run, touching the faces of each edge in turn, so the
/// round is one face from end to end.
pub fn rolling_run_tool(solid: &Solid, edges: &[EdgeId], blend: Blend, tag_base: u32) -> Result<Tool> {
    rolling_run_tool_varying(solid, edges, blend, None, tag_base)
}

/// Like [`rolling_run_tool`], with the size varying along the run as `law` sets it (a
/// variable fillet or chamfer, `docs/re/variable-size-blends.md`). The law's sizes replace
/// the blend's own; a station with no second distance takes a two-distance chamfer's own.
pub fn rolling_run_tool_varying(
    solid: &Solid,
    edges: &[EdgeId],
    blend: Blend,
    law: Option<&SizeLaw>,
    tag_base: u32,
) -> Result<Tool> {
    let (radius, bevel, kind, along) = match blend {
        Blend::Fillet(r) => (r, false, BevelKind::Equal, None),
        Blend::Profiled { radius, profile } => {
            profile.check()?;
            (radius, false, BevelKind::Equal, None)
        }
        Blend::Chamfer(c) => (c, true, BevelKind::Equal, None),
        Blend::ChamferOffset(d) => (d, true, BevelKind::Offset, None),
        Blend::ChamferAngle { distance, angle, along } => {
            if !(angle > 0.0 && angle < std::f64::consts::PI) {
                return Err(KernelError::InvalidInput(
                    "the chamfer's angle must be between 0 and 180 degrees".into(),
                ));
            }
            (distance, true, BevelKind::Angle(angle), Some(along))
        }
        Blend::ChamferDistances { distance, other, along } => {
            if !(other.is_finite() && other > 0.0) {
                return Err(KernelError::InvalidInput(
                    "the chamfer's second distance must be a positive number".into(),
                ));
            }
            (distance, true, BevelKind::Distances(other), Some(along))
        }
    };
    if !(radius.is_finite() && radius > 0.0) {
        return Err(KernelError::InvalidInput("the size must be a positive number".into()));
    }
    let size = solid.bounds().map_or(1.0, |(lo, hi)| (hi - lo).length().max(1.0));
    let (legs, closed) = run_in_order(solid, edges)?;
    let other = if let BevelKind::Distances(o) = kind { o } else { radius };
    let mut roller = Roller {
        solid,
        legs,
        radius,
        other,
        law: None,
        bevel,
        profile: match blend {
            Blend::Profiled { profile, .. } => Some(profile),
            _ => None,
        },
        kind,
        convex: true,
        push: 0.5 * radius,
        closed,
        size,
    };
    if let Some(law) = law {
        lay_out(&mut roller, law)?;
    }
    let radius = roller.radius;
    // The faces at the first leg's middle, which way the run bends, and a first centre.
    let (pm, dm) = roller.on_leg(0, 0.5);
    let first_leg = roller.legs[0].id;
    let sides =
        crate::blend::edge_sides(solid, first_leg, pm, dm.normalize_or_zero() * roller.legs[0].edge_sign());
    let [(_, _, wa), (_, nb, wb)] = sides[..] else {
        return Err(KernelError::InvalidInput("the edge is not shared by exactly two faces".into()));
    };
    let bend = wa.dot(nb);
    if bend.abs() < 1e-6 {
        return Err(KernelError::InvalidInput(
            "the faces at this edge are tangent; there is nothing to blend".into(),
        ));
    }
    let convex = bend < 0.0;
    roller.convex = convex;
    // The same side of the run on every leg, and the same bend.
    assign_sides(solid, &mut roller.legs, convex)?;
    // An angle-distance bevel measures along a chosen face: that side is side A.
    if let Some(f) = along {
        if roller.legs[0].fb == f {
            for leg in &mut roller.legs {
                std::mem::swap(&mut leg.fa, &mut leg.fb);
            }
        } else if roller.legs[0].fa != f {
            return Err(KernelError::InvalidInput(
                "the face the chamfer's distance is measured along is not at this edge".into(),
            ));
        }
    }
    let (wa, wb) = {
        let s = crate::blend::edge_sides(
            solid,
            first_leg,
            pm,
            dm.normalize_or_zero() * roller.legs[0].edge_sign(),
        );
        let w = |f: usize| s.iter().find(|x| x.0 == f).map(|x| x.2);
        (w(roller.legs[0].fa).unwrap_or(wa), w(roller.legs[0].fb).unwrap_or(wb))
    };
    let phi = wa.dot(wb).clamp(-1.0, 1.0).acos();
    let (r_mid, other_mid) = roller.size_at(0.5);
    let first = Section {
        edge: pm,
        centre: pm + (wa + wb).normalize() * (r_mid / (0.5 * phi).sin()),
        a: pm + wa * r_mid,
        b: pm + wb * if let BevelKind::Distances(_) = kind { other_mid } else { r_mid },
        corner: pm,
        weight: 1.0,
        a_off: pm,
        b_off: pm,
        corner_off: pm,
        quartic: None,
    };

    // Carry the round past an open run's ends only where nothing lies beyond them (as the
    // other blends do), never where the run carries on smoothly into an edge not in it.
    let margin = 2.0 * radius;
    let n = roller.span();
    let extend = |sign: f64| -> Result<f64> {
        let (k, u) = if sign < 0.0 { (0, 0.0) } else { (roller.legs.len() - 1, 1.0) };
        let (end, d) = roller.on_leg(k, u);
        let out = d.normalize_or_zero() * sign;
        if crate::blend::runs_on(solid, roller.legs[k].id, end, out) {
            return Ok(0.0);
        }
        let probe = end + out * (0.5 * margin) + (wa + wb) * (0.25 * radius);
        let inside = boolean::contains_point(solid, probe)?;
        Ok(if inside != convex { margin / d.length().max(1e-300) } else { 0.0 })
    };
    // A closed run starts half way along its first edge, so the tool's seam (where its
    // sections start and end) is clear of the part's edges at the joins.
    let (s0, s1) = if closed {
        (0.5, n + 0.5)
    } else {
        (roller.room_past(0.0, -extend(-1.0)?, &first), n + roller.room_past(n, extend(1.0)?, &first))
    };

    // Sections, refined until the cubic between them follows the exact ones. Every join
    // between legs is a section, where the run's speed may change.
    let mut ts: Vec<f64> = (0..=8).map(|k| s0 + (s1 - s0) * k as f64 / 8.0).collect();
    ts.extend((0..=roller.legs.len()).map(|k| k as f64).filter(|t| *t > s0 && *t < s1));
    // A variable blend's stations, where the size's rate of change may jump, are sections
    // too, with rates taken on each side apart.
    let stations = roller.station_params();
    ts.extend(
        stations.iter().map(|t| if closed && *t < s0 { *t + n } else { *t }).filter(|t| *t > s0 && *t < s1),
    );
    ts.sort_by(f64::total_cmp);
    ts.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    let mid = 0.5;
    let solve = |ts: &[f64]| -> Result<Vec<Section>> {
        let mut guess = first;
        // From the first leg's middle outwards, so each guess is a neighbour's centre.
        let m = ts.iter().position(|t| *t >= mid).unwrap_or(0);
        let mut by_index: Vec<Option<Section>> = vec![None; ts.len()];
        for k in (m..ts.len()).chain((0..m).rev()) {
            if k + 1 == m {
                guess = by_index[m].unwrap_or(first);
            }
            let s = roller.section(ts[k], &guess).ok_or_else(|| {
                KernelError::Unsupported(if matches!(roller.profile, Some(Profile::ConicRadius(_))) {
                    "the conic's radius cannot be reached between these faces, or the ball cannot roll along this edge".into()
                } else {
                    "the ball cannot roll along this edge (the faces do not leave room for it)".into()
                })
            })?;
            guess = s;
            by_index[k] = Some(s);
        }
        let mut out: Vec<Section> = Vec::with_capacity(ts.len());
        for s in by_index {
            out.push(s.ok_or_else(|| KernelError::Unsupported("a section is missing".into()))?);
        }
        // Round a closed run the last section is the first, exactly.
        if closed && let (Some(first), Some(last)) = (out.first().copied(), out.last_mut()) {
            *last = first;
        }
        Ok(out)
    };
    let h = 1e-5;
    let rows_at = |t: f64, near: &Section| -> Option<Rates> { roller.section(t, near).map(|s| s.rows()) };
    let at_station = |t: f64| {
        stations.iter().any(|s| {
            let d = if closed { (t - s).rem_euclid(n) } else { t - s };
            d.abs() < 1e-9 || (closed && (d - n).abs() < 1e-9)
        })
    };
    let is_join = |t: f64| ((t - t.round()).abs() < 1e-9 && t > s0 && t < s1) || at_station(t);
    // For a section within two steps of a join but not on it, which way lies away from
    // the join: +1 after it, -1 before it. (A closed run's start is a join too when the
    // run has more than one leg.)
    let beside_join = |t: f64| -> Option<f64> {
        let j = t.round();
        let joins = (j > s0 && j < s1) || (closed && roller.legs.len() > 1);
        let off = t - j;
        if joins && off.abs() >= 1e-9 && off.abs() < 2.0 * h && roller.legs.len() > 1 {
            return Some(off.signum());
        }
        // Beside a station of a variable blend.
        stations.iter().find_map(|s| {
            let mut off = t - s;
            if closed {
                off = (off + 0.5 * n).rem_euclid(n) - 0.5 * n;
            }
            (off.abs() >= 1e-9 && off.abs() < 2.0 * h).then_some(off.signum())
        })
    };
    let sections = solve(&ts)?;
    // Rates of change of each row on either side of a section: central differences, but
    // one-sided at a join (a leg's speed may differ from the next).
    let rates_at = |t: f64, s: &Section| -> Result<(Rates, Rates)> {
        let diff = |a: &Rates, b: &Rates, w: f64| -> Rates {
            std::array::from_fn(|j| ((b[j].0 - a[j].0) / w, (b[j].1 - a[j].1) / w))
        };
        let here = s.rows();
        if is_join(t) || (closed && (t == s0 || t == s1) && roller.legs.len() > 1) {
            let (Some(a2), Some(a1), Some(b1), Some(b2)) =
                (rows_at(t - 2.0 * h, s), rows_at(t - h, s), rows_at(t + h, s), rows_at(t + 2.0 * h, s))
            else {
                return refuse("the ball cannot roll along this edge");
            };
            // Second-order one-sided differences.
            let left: Rates = std::array::from_fn(|j| {
                (
                    (here[j].0 * 3.0 - a1[j].0 * 4.0 + a2[j].0) / (2.0 * h),
                    (here[j].1 * 3.0 - a1[j].1 * 4.0 + a2[j].1) / (2.0 * h),
                )
            });
            let right: Rates = std::array::from_fn(|j| {
                (
                    (b1[j].0 * 4.0 - here[j].0 * 3.0 - b2[j].0) / (2.0 * h),
                    (b1[j].1 * 4.0 - here[j].1 * 3.0 - b2[j].1) / (2.0 * h),
                )
            });
            Ok((left, right))
        } else if let Some(side) = beside_join(t) {
            // Close beside a join: differences on this side of it only, as across it the
            // run's speed may change.
            let (Some(a1), Some(a2)) = (rows_at(t + side * h, s), rows_at(t + side * 2.0 * h, s)) else {
                return refuse("the ball cannot roll along this edge");
            };
            let d: Rates = std::array::from_fn(|j| {
                (
                    (a1[j].0 * 4.0 - here[j].0 * 3.0 - a2[j].0) * (side / (2.0 * h)),
                    (a1[j].1 * 4.0 - here[j].1 * 3.0 - a2[j].1) * (side / (2.0 * h)),
                )
            });
            Ok((d, d))
        } else {
            let (Some(a), Some(b)) = (rows_at(t - h, s), rows_at(t + h, s)) else {
                return refuse("the ball cannot roll along this edge");
            };
            let d = diff(&a, &b, 2.0 * h);
            Ok((d, d))
        }
    };
    let mut rates = ts.iter().zip(&sections).map(|(t, s)| rates_at(*t, s)).collect::<Result<Vec<_>>>()?;
    if closed && let (Some(first), Some(last)) = (rates.first().copied(), rates.last_mut()) {
        *last = first;
    }
    let mut sections = sections;
    // Intervals already found to follow the exact sections: splitting others leaves them
    // as they are, so each pass checks only the new ones (rechecking every interval each
    // pass made a long run's refinement quadratic).
    let mut fits = vec![false; ts.len() - 1];
    // For an interval just made by a split: its parent's error, and for how many splits
    // in a row the error has stalled (see [`stalls`]).
    let mut born: Vec<Option<(f64, u32)>> = vec![None; fits.len()];
    loop {
        // Check each interval's middle against the exact section; one that is off by
        // more than FIT is split there.
        let mut split = vec![false; fits.len()];
        for k in 0..ts.len() - 1 {
            if fits[k] {
                continue;
            }
            let (t0, t1) = (ts[k], ts[k + 1]);
            let dt = t1 - t0;
            let tm = 0.5 * (t0 + t1);
            let Some(exact) = roller.section(tm, &sections[k]) else {
                return refuse("the ball cannot roll along this edge");
            };
            let (r0, r1) = (sections[k].rows(), sections[k + 1].rows());
            let hermite = |j: usize| {
                let (p0, w0) = r0[j];
                let (p1, w1) = r1[j];
                let (d0, dw0) = rates[k].1[j];
                let (d1, dw1) = rates[k + 1].0[j];
                // Cubic Hermite at the middle.
                let p = (p0 + p1) * 0.5 + (d0 - d1) * (dt / 8.0);
                let w = (w0 + w1) * 0.5 + (dw0 - dw1) * (dt / 8.0);
                (p, w)
            };
            let er = exact.rows();
            let mut err: f64 = 0.0;
            for (j, row) in er.iter().enumerate() {
                let (p, w) = hermite(j);
                err = err.max((p / w - row.0 / row.1).length());
            }
            // The arc's own middle, which the weight's error also moves.
            let (pa, _) = hermite(0);
            let (pc, wc) = hermite(1);
            let (pb, _) = hermite(2);
            let arc_mid = (pa + pc * 2.0 + pb) / (2.0 + 2.0 * wc);
            if !bevel && roller.profile.is_none() {
                err = err.max(((arc_mid - exact.centre).length() - roller.size_at(tm).0).abs());
            }
            if err > FIT {
                let strikes = born[k].map_or(0, |(parent, strikes)| stalls(parent, err, dt, strikes));
                if strikes >= STALLS {
                    return refuse(
                        "a rolling-ball fillet cannot follow this edge: its sections stop \
                         converging (a face along the edge may not be smooth there). Try a \
                         chamfer instead",
                    );
                }
                born[k] = Some((err, strikes));
                split[k] = true;
            } else {
                fits[k] = true;
                born[k] = None;
            }
        }
        if !split.contains(&true) {
            roller.check_fit(&ts, &sections, blend)?;
            let mut contacts: Vec<usize> = roller.legs.iter().flat_map(|l| [l.fa, l.fb]).collect();
            contacts.sort_unstable();
            contacts.dedup();
            return build(&roller, &ts, &sections, &rates, convex, closed, tag_base, &contacts);
        }
        // Refused before the sections are solved, which is most of the work.
        if ts.len() + split.iter().filter(|x| **x).count() > MAX_SECTIONS {
            return refuse(
                "a rolling-ball fillet needs too many sections: the edge is too long or too \
                 curved for this radius to follow in one round. Split the edge, or use a \
                 chamfer",
            );
        }
        let n = ts.len();
        let (mut ts2, mut cached, mut fits2, mut born2) =
            (Vec::with_capacity(2 * n), Vec::with_capacity(2 * n), Vec::with_capacity(2 * n), Vec::new());
        for k in 0..n {
            ts2.push(ts[k]);
            cached.push(Some((sections[k], rates[k])));
            let Some(fit) = fits.get(k) else { break };
            if split[k] {
                ts2.push(0.5 * (ts[k] + ts[k + 1]));
                cached.push(None);
                fits2.extend([false, false]);
                born2.extend([born[k], born[k]]);
            } else {
                fits2.push(*fit);
                born2.push(None);
            }
        }
        // Every section is solved again, each from its neighbour: one solved from a guess
        // far off (the first, coarse pass) can land on another solution, which the closer
        // guesses then correct. The rates are worked out again, and the intervals beside
        // it checked again, only where a section moved.
        let fresh = solve(&ts2)?;
        let moved = |a: &Section, b: &Section| {
            a.rows().iter().zip(b.rows().iter()).any(|(x, y)| (x.0 / x.1 - y.0 / y.1).length() > 1e-3 * FIT)
        };
        let mut rates2 = Vec::with_capacity(ts2.len());
        for (k, (t, s)) in ts2.iter().zip(&fresh).enumerate() {
            match cached[k] {
                Some((old, r)) if !moved(&old, s) => rates2.push(r),
                _ => {
                    rates2.push(rates_at(*t, s)?);
                    if k > 0 {
                        fits2[k - 1] = false;
                    }
                    if let Some(f) = fits2.get_mut(k) {
                        *f = false;
                    }
                }
            }
        }
        if closed && let (Some(first), Some(last)) = (rates2.first().copied(), rates2.last_mut()) {
            *last = first;
        }
        let sections2 = fresh;
        (ts, sections, rates, fits, born) = (ts2, sections2, rates2, fits2, born2);
    }
}

impl Roller<'_> {
    /// Checks that the blend fits on the faces, as the closed-form tools must: where it
    /// meets each face at the middle of every leg has to lie on that face. Without this a
    /// blend wider than a face cuts or adds material far from the edge (issue #200).
    /// `ts` and `sections` are the run's sections once refined: each middle is solved from
    /// the section nearest it, as one solved from a guess far off can land on another
    /// solution of the faces' surfaces.
    fn check_fit(&self, ts: &[f64], sections: &[Section], blend: Blend) -> Result<()> {
        for (k, leg) in self.legs.iter().enumerate() {
            let t = k as f64 + 0.5;
            let Some(near) = ts
                .iter()
                .zip(sections)
                .min_by(|x, y| (x.0 - t).abs().total_cmp(&(y.0 - t).abs()))
                .map(|x| *x.1)
            else {
                continue;
            };
            let s = self
                .section(t, &near)
                .ok_or_else(|| KernelError::Unsupported("the ball cannot roll along this edge".into()))?;
            if !crate::blend::on_smooth_face(self.solid, leg.fa, s.a)
                || !crate::blend::on_smooth_face(self.solid, leg.fb, s.b)
            {
                return Err(KernelError::BlendTooLarge {
                    edge: leg.id,
                    blend: blend.name(),
                    size: self.radius,
                    limit: None,
                });
            }
        }
        Ok(())
    }
}

impl Roller<'_> {
    /// How far past the open run's end at `end` (0 or its span) the tool can carry on, at
    /// most `want` (in the run's parameter, signed outwards): where the run curves, its
    /// straight continuation can leave a curved face, so that a ball of the blend's size
    /// no longer fits between the faces (the rim of a half cylinder, whose continuation
    /// runs out across the cylinder). The extension is halved until every section along it
    /// solves, marching out from `first` (the first leg's middle), each section solved from
    /// the one before. Past the end the tool only has to clear the part's face there, so a
    /// shorter extension does as well.
    fn room_past(&self, end: f64, want: f64, first: &Section) -> f64 {
        if want == 0.0 {
            return 0.0;
        }
        // As far apart as the first, coarse sections the tool is solved at (an eighth of the
        // run), but no further than a quarter of a leg.
        let spacing = (self.span() / 8.0).min(0.25);
        let march = |to: f64| -> bool {
            let from = 0.5;
            let steps = (((to - from).abs() / spacing).ceil() as usize).max(1);
            let mut guess = *first;
            (1..=steps).all(|k| {
                let t = from + (to - from) * k as f64 / steps as f64;
                match self.section(t, &guess) {
                    Some(s) => {
                        guess = s;
                        true
                    }
                    None => false,
                }
            })
        };
        let mut ext = want;
        for _ in 0..6 {
            if march(end + ext) {
                return ext;
            }
            ext *= 0.5;
        }
        ext
    }

    /// Where along the run (as its parameter `t`) a variable blend's stations lie.
    fn station_params(&self) -> Vec<f64> {
        let Some(v) = &self.law else { return Vec::new() };
        let mut out = Vec::new();
        for &x in &v.law.knots {
            // The leg holding length `x`, and the fraction along it.
            let k = v.offs.iter().rposition(|o| *o <= x).unwrap_or(0);
            let f = ((x - v.offs[k]) / v.lens[k]).clamp(0.0, 1.0);
            out.push(k as f64 + self.leg_param(k, f));
        }
        out
    }
}

/// Lays out a variable blend's `law` along the roller's run: each leg's length, the
/// stations placed by length, and the size past an open run's ends. The roller's size
/// becomes the largest the law reaches, which sets how far the tool's sides are pushed.
fn lay_out(roller: &mut Roller, law: &SizeLaw) -> Result<()> {
    let n = roller.legs.len();
    let uniform: Vec<bool> = roller
        .legs
        .iter()
        .map(|l| matches!(l.edge.curve, Curve::Line { .. } | Curve::Circle { .. }))
        .collect();
    let lens: Vec<f64> = roller.legs.iter().map(|l| l.length_to(1.0)).collect();
    let mut offs = Vec::with_capacity(n);
    let mut total = 0.0;
    for l in &lens {
        offs.push(total);
        total += l;
    }
    let mut placed = Vec::with_capacity(law.stations.len());
    for st in &law.stations {
        let ok = |v: f64| v.is_finite() && v > 0.0;
        if !(st.at.is_finite() && (0.0..=1.0).contains(&st.at)) {
            return Err(KernelError::InvalidInput(
                "a variable blend's point must lie on its edge, from 0 to 100 percent along it".into(),
            ));
        }
        if !ok(st.size) || st.other.is_some_and(|o| !ok(o)) {
            return Err(KernelError::InvalidInput(
                "a variable fillet's or chamfer's sizes must be more than zero (bringing a \
                 round to a point is not supported yet)"
                    .into(),
            ));
        }
        let Some(k) = roller.legs.iter().position(|l| l.id == st.edge) else {
            return Err(KernelError::InvalidInput(
                "a variable blend's point is on an edge that is not blended".into(),
            ));
        };
        let leg = &roller.legs[k];
        // Fraction from the edge's start vertex, turned to the direction of travel.
        let forward = leg.dir == (leg.edge.t1 - leg.edge.t0).signum();
        let f = if forward { st.at } else { 1.0 - st.at };
        placed.push((offs[k] + f * lens[k], st.size, st.other.unwrap_or(roller.other)));
    }
    let run = RunLaw::new(placed, total, roller.closed, law.transition == Transition::Smooth)?;
    let (largest, largest_other) = run.largest();
    // Past each open end: the end's size, carried on at its rate of change outwards, but
    // never falling below half the end's size within the tool's reach past the end.
    let reach = 2.0 * largest;
    let h = 1e-6 * total;
    let end = |at: f64, out: f64| -> (f64, f64, f64, f64) {
        let (s, o) = run.at(at);
        let (s1, o1) = run.at(at - out * h);
        let limit = |v: f64, dv: f64| dv.max(-0.5 * v / reach);
        (s, o, limit(s, (s - s1) / h), limit(o, (o - o1) / h))
    };
    let ends = [end(0.0, -1.0), end(total, 1.0)];
    roller.radius = largest;
    roller.push = 0.5 * largest;
    if matches!(roller.kind, BevelKind::Distances(_)) {
        roller.push = 0.5 * largest.max(largest_other);
    }
    roller.law = Some(Varying { law: run, lens, offs, uniform, ends });
    Ok(())
}

impl Leg<'_> {
    /// The point and direction of travel (per unit of `u`) at the fraction `u` along the
    /// leg.
    fn at(&self, u: f64) -> (DVec3, DVec3) {
        let leg = self;
        let param = |u: f64| {
            let t = leg.lo + (leg.hi - leg.lo) * u;
            if leg.dir > 0.0 { t } else { leg.lo + leg.hi - t }
        };
        let h = 1e-6;
        let at = |u: f64| leg.edge.curve.eval(param(u));
        let p = at(u);
        // Central differences, or second-order one-sided ones at the leg's ends.
        let d = if u - h < 0.0 {
            (at(u + h) * 4.0 - p * 3.0 - at(u + 2.0 * h)) / (2.0 * h)
        } else if u + h > 1.0 {
            (p * 3.0 - at(u - h) * 4.0 + at(u - 2.0 * h)) / (2.0 * h)
        } else {
            (at(u + h) - at(u - h)) / (2.0 * h)
        };
        (p, d)
    }

    /// The leg's length from its start (in the direction of travel) to the fraction `u` of
    /// its parameter.
    fn length_to(&self, u: f64) -> f64 {
        let speed = |u: f64| self.at(u).1.length();
        let piece = 1.0 / LENGTH_PIECES as f64;
        let whole = ((u / piece).floor().max(0.0) as usize).min(LENGTH_PIECES);
        let mut total = 0.0;
        let mut integrate = |a: f64, b: f64| {
            for (x, w) in GAUSS {
                total += w * (b - a) * speed(a + (b - a) * x);
            }
        };
        for j in 0..whole {
            integrate(j as f64 * piece, (j + 1) as f64 * piece);
        }
        let start = whole as f64 * piece;
        if u > start {
            integrate(start, u);
        }
        total
    }

    /// The fraction of the leg's parameter at which its length from its start is `want`.
    fn param_for(&self, want: f64) -> f64 {
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..60 {
            let mid = 0.5 * (lo + hi);
            if self.length_to(mid) < want {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    }

    /// +1 where the run goes the way the edge does (from its start vertex to its end),
    /// which is the direction [`crate::blend::edge_sides`] takes. An edge's parameter can
    /// fall from start to end (an arc swept clockwise), so this is not `dir`.
    fn edge_sign(&self) -> f64 {
        self.dir * (self.edge.t1 - self.edge.t0).signum()
    }
}

/// The run's edges as legs in order of travel, and whether the run closes on itself.
/// Consecutive edges share an end where one runs smoothly on into the next.
fn run_in_order<'a>(solid: &'a Solid, edges: &[EdgeId]) -> Result<(Vec<Leg<'a>>, bool)> {
    let get = |id: EdgeId| {
        solid.edge(id).ok_or_else(|| KernelError::InvalidInput("the edge does not exist".into()))
    };
    let mut left: Vec<EdgeId> = edges.to_vec();
    left.dedup();
    let ends = |id: EdgeId| -> Result<(crate::VertexId, crate::VertexId)> {
        let e = get(id)?;
        Ok((e.start, e.end))
    };
    // Start from an edge with a free end (an open run), or anywhere (a closed one).
    let touches = |id: EdgeId, v: crate::VertexId, others: &[EdgeId]| -> Result<bool> {
        for &o in others {
            if o != id {
                let (a, b) = ends(o)?;
                if a == v || b == v {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    };
    let mut start = (left[0], ends(left[0])?.0);
    for &id in &left {
        let (a, b) = ends(id)?;
        if !touches(id, a, &left)? {
            start = (id, a);
            break;
        }
        if !touches(id, b, &left)? {
            start = (id, b);
            break;
        }
    }
    let mut legs = Vec::new();
    let (mut id, mut entry) = start;
    loop {
        let e = get(id)?;
        let forward = e.start == entry;
        let exit = if forward { e.end } else { e.start };
        legs.push(Leg {
            id,
            edge: e,
            fa: 0,
            fb: 0,
            lo: e.t0.min(e.t1),
            hi: e.t0.max(e.t1),
            dir: if forward { (e.t1 - e.t0).signum() } else { -(e.t1 - e.t0).signum() },
        });
        left.retain(|x| *x != id);
        let next =
            left.iter().copied().find(|o| ends(*o).map(|(a, b)| a == exit || b == exit).unwrap_or(false));
        match next {
            Some(o) => {
                id = o;
                entry = exit;
            }
            None => {
                if !left.is_empty() {
                    return refuse("the edges do not make one run");
                }
                let closed = exit == start.1 && (legs.len() > 1 || e.start == e.end);
                return Ok((legs, closed));
            }
        }
    }
}

/// Gives each leg its faces on the run's two sides: the first leg's as found, then each
/// next leg's face that is the previous side's face, or meets it smoothly at the join.
fn assign_sides(solid: &Solid, legs: &mut [Leg], convex: bool) -> Result<()> {
    for k in 0..legs.len() {
        let leg = &legs[k];
        let mid = 0.5 * (leg.lo + leg.hi);
        let p = leg.edge.curve.eval(mid);
        let h = (leg.hi - leg.lo) * 1e-6;
        // The edge's own direction, which its parameter may run against.
        let along = (leg.edge.curve.eval(mid + h) - leg.edge.curve.eval(mid - h)).normalize_or_zero()
            * (leg.edge.t1 - leg.edge.t0).signum();
        let sides = crate::blend::edge_sides(solid, leg.id, p, along);
        let [(f1, _, w1), (f2, n2, _)] = sides[..] else {
            return Err(KernelError::InvalidInput("an edge is not shared by exactly two faces".into()));
        };
        if (w1.dot(n2) < 0.0) != convex {
            return refuse("blending a smooth run of edges that are convex in part and concave in part");
        }
        if k == 0 {
            legs[0].fa = f1;
            legs[0].fb = f2;
            continue;
        }
        // The join with the previous leg, and its side A face's normal there.
        let prev = &legs[k - 1];
        let join = {
            let t = if prev.dir > 0.0 { prev.hi } else { prev.lo };
            prev.edge.curve.eval(t)
        };
        let na = solid.faces[prev.fa].normal_at(join);
        let same = |f: usize| f == prev.fa || solid.faces[f].normal_at(join).dot(na) > 1.0 - 1e-6;
        let (fa, fb) = if same(f1) && f2 != prev.fa {
            (f1, f2)
        } else if same(f2) {
            (f2, f1)
        } else {
            return refuse("the edges do not run smoothly one into the next");
        };
        legs[k].fa = fa;
        legs[k].fb = fb;
    }
    Ok(())
}

/// Assembles the tool from its sections (see [`rolling_tool`]).
#[allow(clippy::too_many_arguments)]
fn build(
    roller: &Roller,
    ts: &[f64],
    sections: &[Section],
    rates: &[(Rates, Rates)],
    convex: bool,
    closed: bool,
    tag_base: u32,
    contacts: &[usize],
) -> Result<Tool> {
    let n = ts.len() - 1;
    // Knots and control points of each row as a piecewise cubic (Hermite to Bezier).
    let mut knots = vec![ts[0]; 4];
    for t in &ts[1..n] {
        knots.extend([*t; 3]);
    }
    knots.extend([ts[n]; 4]);
    let control = |j: usize| -> Vec<(DVec3, f64)> {
        let mut out = vec![sections[0].rows()[j]];
        for k in 0..n {
            let dt = ts[k + 1] - ts[k];
            let (p0, w0) = sections[k].rows()[j];
            let (p1, w1) = sections[k + 1].rows()[j];
            let (d0, dw0) = rates[k].1[j];
            let (d1, dw1) = rates[k + 1].0[j];
            out.push((p0 + d0 * (dt / 3.0), w0 + dw0 * (dt / 3.0)));
            out.push((p1 - d1 * (dt / 3.0), w1 - dw1 * (dt / 3.0)));
            out.push((p1, w1));
        }
        out
    };
    let rows: Vec<Vec<(DVec3, f64)>> = (0..8).map(control).collect();
    // Contact B's row; the pushed sides follow it.
    let deg = roller.degree();
    let curve = |j: usize| -> Result<Curve> {
        let pts = rows[j].iter().map(|(p, _)| *p).collect();
        Ok(Curve::Spline(Arc::new(Spline::new(3, knots.clone(), pts, Vec::new())?)))
    };
    let m = rows[0].len();
    // The round: its control rows from A to B across (a conic's corner weighted).
    let mut points = Vec::with_capacity((deg + 1) * m);
    let mut weights = Vec::with_capacity((deg + 1) * m);
    for i in 0..m {
        for row in &rows[..=deg] {
            let (p, w) = row[i];
            points.push(p / w);
            weights.push(w);
        }
    }
    let mut across_knots = vec![0.0; deg + 1];
    across_knots.extend(vec![1.0; deg + 1]);
    let round =
        SplineSurface::new((3, deg), knots.clone(), across_knots.clone(), (m, deg + 1), points, weights)?;
    // A side running off a contact curve (rows 0 and 2) carries on straight past it, as
    // far again, so the contact lies inside its patch: a face meets the side along it,
    // and an intersection traced along a patch's own boundary would break up.
    let ruled = |j0: usize, j1: usize| -> Result<Surface> {
        let contact = |j: usize| j == 0 || j == deg;
        let mut points = Vec::with_capacity(2 * m);
        for (r0, r1) in rows[j0].iter().zip(&rows[j1]) {
            let (p0, p1) = (r0.0, r1.0);
            points.push(if contact(j0) { p0 * 2.0 - p1 } else { p0 });
            points.push(if contact(j1) { p1 * 2.0 - p0 } else { p1 });
        }
        Ok(Surface::BSpline(Arc::new(SplineSurface::new(
            (3, 1),
            knots.clone(),
            vec![0.0, 0.0, 1.0, 1.0],
            (m, 2),
            points,
            Vec::new(),
        )?)))
    };

    // The profile: corners in order round the section (A, B, B pushed, corner pushed,
    // A pushed), and the segments between them (the arc first). It must turn
    // counter-clockwise about the direction of travel, as an extrusion's profile does
    // about its direction.
    let corner_rows = [0usize, deg, deg + 1, deg + 2, deg + 3];
    let (_, t_start) = roller.point(ts[0]);
    let s = &sections[0];
    let poly = [s.a, s.b, s.b_off, s.corner_off, s.a_off];
    let turn: DVec3 = (0..5).map(|k| poly[k].cross(poly[(k + 1) % 5])).fold(DVec3::ZERO, |x, y| x + y);
    let order: Vec<usize> = if turn.dot(t_start) > 0.0 { vec![0, 1, 2, 3, 4] } else { vec![0, 4, 3, 2, 1] };
    let rows_in_order: Vec<usize> = order.iter().map(|&k| corner_rows[k]).collect();

    let mut tool = Solid::default();
    // Round a closed edge, the start section is also the end, and its profile edges are
    // the side faces' seams.
    let ends: Vec<usize> = if closed { vec![0] } else { vec![0, n] };
    // Vertices at each end, by profile position.
    let mut vertex = Vec::new();
    for &k in &ends {
        let rs = sections[k].rows();
        vertex.push(rows_in_order.iter().map(|&j| tool.add_vertex(rs[j].0 / rs[j].1)).collect::<Vec<_>>());
    }
    // The long edges along the edge, one per corner.
    let long: Vec<EdgeId> = rows_in_order
        .iter()
        .enumerate()
        .map(|(k, &j)| {
            curve(j).map(|c| {
                let end = vertex[vertex.len() - 1][k];
                tool.add_edge(Edge { curve: c, start: vertex[0][k], end, t0: ts[0], t1: ts[n] })
            })
        })
        .collect::<Result<_>>()?;
    // The section edges at each end, by profile segment.
    let mut across: Vec<Vec<EdgeId>> = Vec::new();
    for (end, &k) in ends.iter().enumerate() {
        let s = &sections[k];
        let mut list = Vec::new();
        for i in 0..5 {
            let (j0, j1) = (rows_in_order[i], rows_in_order[(i + 1) % 5]);
            let (p0, p1) = (s.rows()[j0], s.rows()[j1]);
            let (p0, p1) = (p0.0 / p0.1, p1.0 / p1.1);
            let is_arc = (j0 == 0 && j1 == deg) || (j0 == deg && j1 == 0);
            let (curve, t0, t1) = if is_arc && !roller.bevel && roller.profile.is_some() {
                // The section's own curve: a conic or the quartic, from A to B.
                let rs = s.rows();
                let pts = rs[..=deg].iter().map(|(p, w)| *p / *w).collect();
                let ws = rs[..=deg].iter().map(|(_, w)| *w).collect();
                let c = Spline::new(deg, across_knots.clone(), pts, ws)?;
                let (t0, t1) = if j0 == 0 { (0.0, 1.0) } else { (1.0, 0.0) };
                (Curve::Spline(Arc::new(c)), t0, t1)
            } else if is_arc && !roller.bevel {
                let r = (s.a - s.centre).length();
                let x = (s.a - s.centre) / r;
                let y = ((s.b - s.centre) - x * (s.b - s.centre).dot(x)).normalize();
                let theta = (s.a - s.centre).angle_between(s.b - s.centre);
                let frame = Frame { origin: s.centre, x, y, z: x.cross(y) };
                let (t0, t1) = if j0 == 0 { (0.0, theta) } else { (theta, 0.0) };
                (Curve::Circle { frame, radius: r }, t0, t1)
            } else {
                let d = p1 - p0;
                (Curve::Line { origin: p0, dir: d / d.length() }, 0.0, d.length())
            };
            list.push(tool.add_edge(Edge {
                curve,
                start: vertex[end][i],
                end: vertex[end][(i + 1) % 5],
                t0,
                t1,
            }));
        }
        across.push(list);
    }
    let fwd = |edge| Coedge { edge, reversed: false };
    let rev = |edge| Coedge { edge, reversed: true };
    // The ends: flat, in the sections' planes.
    let (_, t_end) = roller.point(ts[n]);
    for (end, outward) in [(0usize, -t_start), (1, t_end)] {
        if closed {
            break;
        }
        let s = &sections[ends[end]];
        // The section's plane: through the ball's centre for a round, through the edge
        // for a bevel (whose middle lies on the line between its ends).
        let o = if roller.bevel { s.edge } else { s.centre };
        let z = (s.a - o).cross(s.b - o).normalize();
        let z = if z.dot(outward) < 0.0 { -z } else { z };
        let frame = Frame::new(o, z, s.a - o)?;
        let coedges = if end == 1 {
            across[1].iter().copied().map(fwd).collect()
        } else {
            across[0].iter().rev().copied().map(rev).collect()
        };
        tool.add_face(Face {
            surface: Surface::Plane { frame },
            reversed: false,
            outer: Loop { coedges },
            inners: Vec::new(),
            tag: if end == 0 { FaceTag::StartCap } else { FaceTag::EndCap },
            owner: 0,
        });
    }
    // The sides, the round among them.
    let mut round_face = 0;
    let km = n / 2;
    let sm = &sections[km];
    let (_, t_mid) = roller.point(ts[km]);
    for i in 0..5 {
        let (j0, j1) = (rows_in_order[i], rows_in_order[(i + 1) % 5]);
        let is_arc = (j0 == 0 && j1 == deg) || (j0 == deg && j1 == 0);
        let surface = if is_arc { Surface::BSpline(Arc::new(round.clone())) } else { ruled(j0, j1)? };
        // A point on the side and its outward direction: right of the profile's travel.
        let rs = sm.rows();
        let (p0, p1) = (rs[j0].0 / rs[j0].1, rs[j1].0 / rs[j1].1);
        let (p, out) = if is_arc && roller.bevel {
            // The bevel faces away from the edge's corner, which the tool holds.
            let p = (p0 + p1) * 0.5;
            (p, p - sm.edge)
        } else if is_arc {
            // The round's middle; the ball's centre lies on the tool's outer side of it.
            let p = round.eval_st(glam::DVec2::new(ts[km], 0.5));
            (p, sm.centre - p)
        } else {
            ((p0 + p1) * 0.5, (p1 - p0).cross(t_mid))
        };
        let reversed = surface.normal_at(p).dot(out) < 0.0;
        if is_arc {
            round_face = tool.faces.len();
        }
        let tag = match (is_arc, j0) {
            (true, _) => tag_base + 2,
            (false, j) if j == deg || j == deg + 1 => tag_base + 4,
            _ => tag_base,
        };
        tool.add_face(Face {
            surface,
            reversed,
            outer: Loop {
                coedges: vec![
                    fwd(across[0][i]),
                    fwd(long[(i + 1) % 5]),
                    rev(across[across.len() - 1][i]),
                    rev(long[i]),
                ],
            },
            inners: Vec::new(),
            tag: FaceTag::Side { contour: 0, segment: tag },
            owner: 0,
        });
    }
    check::validate(&tool)?;
    Ok((tool, convex, contacts.iter().map(|&f| (f, round_face)).collect()))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod variable_tests;
