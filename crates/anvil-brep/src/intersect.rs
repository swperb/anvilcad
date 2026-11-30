//! Surface-surface and curve-surface intersection.

use crate::geom::{Curve, Frame, Surface};
use crate::{KernelError, Result};
use glam::{DVec2, DVec3};
use std::f64::consts::PI;

/// Directions closer than this to parallel are treated as parallel.
const PARALLEL: f64 = 1e-9;

#[derive(Debug, Clone, PartialEq)]
pub enum Ssi {
    /// The surfaces do not meet.
    None,
    /// The surfaces are the same point set.
    Coincident,
    /// Intersection curves, unbounded (lines) or closed (circles, ellipses).
    Curves(Vec<Curve>),
}

/// Intersects two surfaces. `tol` decides tangency and coincidence.
pub fn surfaces(a: &Surface, b: &Surface, tol: f64) -> Result<Ssi> {
    surfaces_within(a, b, tol, None)
}

/// Like [`surfaces`], with the box (lowest and highest corners) that the faces being
/// intersected lie in. Curves that run off to infinity (a plane cutting a cone in a
/// hyperbola or parabola) need it: they are returned as the piece reaching past the
/// box, where [`surfaces`] reports them unsupported.
pub fn surfaces_within(a: &Surface, b: &Surface, tol: f64, window: Option<(DVec3, DVec3)>) -> Result<Ssi> {
    if a.coincident(b, tol) {
        return Ok(Ssi::Coincident);
    }
    match (a, b) {
        (Surface::BSpline(p), other) | (other, Surface::BSpline(p)) => {
            let curves = crate::freeform::intersect(p, other)?;
            Ok(if curves.is_empty() { Ssi::None } else { Ssi::Curves(curves) })
        }
        (Surface::Plane { frame: fa }, Surface::Plane { frame: fb }) => Ok(plane_plane(fa, fb)),
        (Surface::Plane { frame: fp }, Surface::Cylinder { frame, radius })
        | (Surface::Cylinder { frame, radius }, Surface::Plane { frame: fp }) => {
            plane_cylinder(fp, frame, *radius, tol)
        }
        (Surface::Cylinder { frame: fa, radius: ra }, Surface::Cylinder { frame: fb, radius: rb }) => {
            cylinder_cylinder(fa, *ra, fb, *rb, tol)
        }
        (Surface::Plane { frame: fp }, Surface::Cone { frame, radius, half_angle, .. })
        | (Surface::Cone { frame, radius, half_angle, .. }, Surface::Plane { frame: fp }) => {
            plane_cone(fp, frame, *radius, *half_angle, tol, window)
        }
        (Surface::Cylinder { frame: fc, radius: rc }, Surface::Cone { frame, radius, half_angle, .. })
        | (Surface::Cone { frame, radius, half_angle, .. }, Surface::Cylinder { frame: fc, radius: rc }) => {
            // A cylinder is a cone that does not open.
            coaxial_cones(frame, *radius, *half_angle, fc, *rc, 0.0, tol)
        }
        (
            Surface::Cone { frame: fa, radius: ra, half_angle: ha, .. },
            Surface::Cone { frame: fb, radius: rb, half_angle: hb, .. },
        ) => coaxial_cones(fa, *ra, *ha, fb, *rb, *hb, tol),
        (Surface::Sphere { frame, radius }, other) | (other, Surface::Sphere { frame, radius }) => {
            sphere_with(frame.origin, *radius, other, tol)
        }
        (Surface::Torus { frame, major, minor, .. }, other)
        | (other, Surface::Torus { frame, major, minor, .. }) => {
            torus_with(frame, *major, *minor, other, tol)
        }
    }
}

/// A surface of revolution seen in a half-plane through an axis, with coordinates
/// (distance from the axis, height along it).
#[derive(Debug, Clone, Copy)]
enum Meridian {
    Line { p: DVec2, d: DVec2 },
    Circle { c: DVec2, r: f64 },
}

/// The meridian of `s` about the axis of `axis`, if `s` is a plane across that
/// axis or a surface of revolution about it.
fn meridian(axis: &Frame, s: &Surface, tol: f64) -> Option<Meridian> {
    let f = s.frame();
    let d = f.origin - axis.origin;
    let z0 = d.dot(axis.z);
    let parallel = axis.z.cross(f.z).length() < PARALLEL;
    let on_axis = (d - axis.z * z0).length() < tol;
    let sign = axis.z.dot(f.z).signum();
    match *s {
        Surface::Plane { .. } if parallel => Some(Meridian::Line { p: DVec2::new(0.0, z0), d: DVec2::X }),
        Surface::Cylinder { radius, .. } if parallel && on_axis => {
            Some(Meridian::Line { p: DVec2::new(radius, 0.0), d: DVec2::Y })
        }
        Surface::Cone { radius, half_angle, .. } if parallel && on_axis => {
            Some(Meridian::Line { p: DVec2::new(radius, z0), d: DVec2::new(half_angle.tan() * sign, 1.0) })
        }
        Surface::Torus { major, minor, .. } if parallel && on_axis => {
            Some(Meridian::Circle { c: DVec2::new(major, z0), r: minor })
        }
        // A sphere is a surface of revolution about any axis through its centre.
        Surface::Sphere { radius, .. } if on_axis => {
            Some(Meridian::Circle { c: DVec2::new(0.0, z0), r: radius })
        }
        _ => None,
    }
}

/// Where two meridians cross.
fn meridian_points(a: Meridian, b: Meridian, tol: f64) -> Vec<DVec2> {
    use Meridian::*;
    let line_circle = |p: DVec2, d: DVec2, c: DVec2, r: f64| -> Vec<DVec2> {
        let d = d.normalize();
        let foot = p + d * (c - p).dot(d);
        let h2 = r * r - (foot - c).length_squared();
        if h2 < -tol * tol {
            Vec::new()
        } else if h2 <= tol * tol {
            vec![foot]
        } else {
            let h = h2.sqrt();
            vec![foot + d * h, foot - d * h]
        }
    };
    match (a, b) {
        (Line { p: p1, d: d1 }, Line { p: p2, d: d2 }) => {
            let den = d1.perp_dot(d2);
            if den.abs() < PARALLEL {
                return Vec::new();
            }
            vec![p1 + d1 * ((p2 - p1).perp_dot(d2) / den)]
        }
        (Line { p, d }, Circle { c, r }) | (Circle { c, r }, Line { p, d }) => line_circle(p, d, c, r),
        (Circle { c: c1, r: r1 }, Circle { c: c2, r: r2 }) => {
            let v = c2 - c1;
            let dist = v.length();
            if dist < tol || dist > r1 + r2 + tol || dist < (r1 - r2).abs() - tol {
                return Vec::new();
            }
            let x = (dist * dist + r1 * r1 - r2 * r2) / (2.0 * dist);
            let u = v / dist;
            let h2 = r1 * r1 - x * x;
            if h2 <= tol * tol {
                vec![c1 + u * x]
            } else {
                let h = h2.sqrt();
                vec![c1 + u * x + u.perp() * h, c1 + u * x - u.perp() * h]
            }
        }
    }
}

/// The circles where two meridians about `axis` cross.
fn coaxial_circles(axis: &Frame, a: Meridian, b: Meridian, tol: f64) -> Ssi {
    let curves: Vec<Curve> = meridian_points(a, b, tol)
        .into_iter()
        .filter(|q| q.x > tol)
        .map(|q| Curve::Circle { frame: axis.with_origin(axis.origin + axis.z * q.y), radius: q.x })
        .collect();
    if curves.is_empty() { Ssi::None } else { Ssi::Curves(curves) }
}

/// A sphere with any other surface. A plane, another sphere, or a surface of
/// revolution whose axis passes through the centre meets it in circles; other
/// cylinders and cones are traced.
fn sphere_with(centre: DVec3, radius: f64, other: &Surface, tol: f64) -> Result<Ssi> {
    let sphere = Surface::Sphere { frame: Frame::world().with_origin(centre), radius };
    let axis = match other {
        Surface::Plane { frame } => Some(frame.with_origin(centre)),
        Surface::Sphere { frame, .. } => {
            let d = frame.origin - centre;
            if d.length() < tol {
                return Ok(Ssi::None); // Concentric with another radius.
            }
            let hint = if d.x.abs() < 0.9 * d.length() { DVec3::X } else { DVec3::Y };
            Some(Frame::new(centre, d, hint)?)
        }
        _ => meridian(other.frame(), &sphere, tol).map(|_| *other.frame()),
    };
    if let Some(axis) = axis
        && let (Some(a), Some(b)) = (meridian(&axis, &sphere, tol), meridian(&axis, other, tol))
    {
        return Ok(coaxial_circles(&axis, a, b, tol));
    }
    match other {
        Surface::Cylinder { .. } | Surface::Cone { .. } => {
            Ok(Ssi::Curves(crate::ssi::intersect(&sphere, other)?))
        }
        Surface::Torus { frame, major, minor, .. } => {
            if let Some(section) = tube_section(frame, *major, *minor, centre, radius, tol) {
                return Ok(Ssi::Curves(vec![section]));
            }
            let patch = crate::freeform::torus_surface_patch(frame, *major, *minor)?;
            let curves = crate::freeform::intersect(&patch, &sphere)?;
            Ok(if curves.is_empty() { Ssi::None } else { Ssi::Curves(curves) })
        }
        _ => Err(KernelError::Unsupported("intersection of a sphere with this surface".into())),
    }
}

/// The circle along which a ball of the tube's radius, centred on the tube's centre
/// circle, touches the torus: the tube's cross-section there. The torus is the envelope
/// of that ball swung about its axis, so the two meet nowhere else, for a ring torus and
/// for a horn or spindle one, whose cross-section runs through both poles. `None` when
/// the ball is not such a ball.
fn tube_section(t: &Frame, major: f64, minor: f64, centre: DVec3, radius: f64, tol: f64) -> Option<Curve> {
    if (radius - minor).abs() >= tol {
        return None;
    }
    let l = t.to_local(centre);
    let rho = DVec2::new(l.x, l.y).length();
    if l.z.abs() >= tol || (rho - major.abs()).abs() >= tol || rho < tol {
        return None;
    }
    // The cross-section lies in the plane through the axis and the ball's centre.
    let s = (t.x * l.x + t.y * l.y) / rho;
    Some(Curve::Circle { frame: Frame { origin: centre, x: s, y: t.z, z: s.cross(t.z) }, radius: minor })
}

/// A torus with any other surface. Planes across its axis and surfaces of
/// revolution about it meet it in circles, planes through its axis in two circles
/// round the tube; anything else is not supported yet.
fn torus_with(t: &Frame, major: f64, minor: f64, other: &Surface, tol: f64) -> Result<Ssi> {
    let torus = Meridian::Circle { c: DVec2::ZERO + DVec2::new(major, 0.0), r: minor };
    if let Some(m) = meridian(t, other, tol) {
        let curves = meridian_points(torus, m, tol)
            .into_iter()
            .filter(|q| q.x > tol)
            .map(|q| Curve::Circle { frame: t.with_origin(t.origin + t.z * q.y), radius: q.x })
            .collect::<Vec<_>>();
        return Ok(if curves.is_empty() { Ssi::None } else { Ssi::Curves(curves) });
    }
    if let Surface::Plane { frame: p } = other
        && p.z.dot(t.z).abs() < PARALLEL
        && (t.origin - p.origin).dot(p.z).abs() < tol
    {
        // Through the axis: the tube's cross-sections on either side.
        let side = p.z.cross(t.z).normalize();
        let circles = [side, -side]
            .into_iter()
            .map(|s| Curve::Circle {
                frame: Frame { origin: t.origin + s * major, x: s, y: t.z, z: s.cross(t.z) },
                radius: minor,
            })
            .collect();
        return Ok(Ssi::Curves(circles));
    }
    // A plane along the axis as far from it as the tube reaches (or farther) touches the
    // torus at most at a point on its outer equator: nothing to cut along.
    if let Surface::Plane { frame: p } = other
        && p.z.dot(t.z).abs() < PARALLEL
        && (t.origin - p.origin).dot(p.z).abs() >= major + minor - tol
    {
        return Ok(Ssi::None);
    }
    // A cylinder of the tube's radius whose axis runs along the tube's centre circle,
    // touching it (where a straight round meets a round turning a corner, as fillets
    // along a line and an arc that join smoothly do): the surfaces touch along the
    // tube's cross-section there, and cross nowhere else.
    if let Surface::Cylinder { frame: c, radius } = other
        && (radius - minor).abs() < tol
        && c.z.dot(t.z).abs() < PARALLEL
    {
        let d = c.origin - t.origin;
        if d.dot(t.z).abs() < tol {
            // The point of the axis nearest the torus's centre.
            let foot = c.origin - c.z * d.dot(c.z);
            let off = foot - t.origin;
            if (off.length() - major).abs() < tol {
                let s = off / off.length();
                return Ok(Ssi::Curves(vec![Curve::Circle {
                    frame: Frame { origin: foot, x: s, y: t.z, z: s.cross(t.z) },
                    radius: minor,
                }]));
            }
        }
    }
    // Off the axis: trace it on the torus written as an exact patch.
    let patch = crate::freeform::torus_surface_patch(t, major, minor)?;
    let curves = crate::freeform::intersect(&patch, other)?;
    Ok(if curves.is_empty() { Ssi::None } else { Ssi::Curves(curves) })
}

fn plane_cone(
    plane: &Frame,
    cone: &Frame,
    r: f64,
    half_angle: f64,
    tol: f64,
    window: Option<(DVec3, DVec3)>,
) -> Result<Ssi> {
    let n = plane.z;
    let axis = cone.z;
    let cos = n.dot(axis);
    let tan = half_angle.tan();
    if (1.0 - cos.abs()) < PARALLEL {
        // Perpendicular to the axis: one circle, unless the plane misses the nappe.
        let h = (plane.origin - cone.origin).dot(axis);
        let radius = r + h * tan;
        if radius <= tol {
            return Ok(Ssi::None);
        }
        let center = cone.origin + axis * h;
        return Ok(Ssi::Curves(vec![Curve::Circle { frame: cone.with_origin(center), radius }]));
    }
    let apex = crate::geom::cone_apex(cone, r, half_angle);
    if (apex - plane.origin).dot(n).abs() < tol {
        // A plane through the apex: the generators in it, where n . g = 0 for the
        // generator g = axis cos(a) + (x cos(t) + y sin(t)) sin(a). Two where the plane
        // cuts into the cone, one where it touches it along a generator (the bevel plane
        // of a straight edge's chamfer running on into an arc's), none where it misses.
        let (c, s) = (half_angle.cos(), half_angle.sin());
        let (ca, cb, cc) = (n.dot(cone.x) * s, n.dot(cone.y) * s, -cos * c);
        let len = (ca * ca + cb * cb).sqrt();
        let generator = |t: f64| axis * c + (cone.x * t.cos() + cone.y * t.sin()) * s;
        if len < PARALLEL || len < cc.abs() * (1.0 - 1e-9) {
            return Ok(Ssi::None);
        }
        let phase = cb.atan2(ca);
        let spread = (cc / len).clamp(-1.0, 1.0).acos();
        let mut curves = vec![Curve::Line { origin: apex, dir: generator(phase + spread) }];
        if spread > 1e-9 {
            curves.push(Curve::Line { origin: apex, dir: generator(phase - spread) });
        }
        return Ok(Ssi::Curves(curves));
    }
    // Steeper than the cone's side: a hyperbola or parabola, unbounded, so only the
    // piece reaching across the faces' box is returned, exactly.
    if let Some(window) = window
        && let Some(curves) =
            open_conic(plane, apex, axis * half_angle.tan().signum(), half_angle.abs(), window)
    {
        return Ok(Ssi::Curves(curves));
    }
    // At an angle: an ellipse when the plane cuts every generator, traced in general.
    Ok(Ssi::Curves(crate::ssi::intersect(
        &Surface::Plane { frame: *plane },
        &cone_surface(cone, r, half_angle),
    )?))
}

/// Where a plane steeper than a cone's side meets the cone's own nappe (the one `w`
/// points into from the `apex`): one branch of a hyperbola, or a parabola where the
/// plane is parallel to a generator. `None` when the plane is shallower (an ellipse,
/// traced in general) or passes through the apex (handled before). The curve is an
/// exact rational quadratic spline, long enough to reach past `window`.
///
/// In the plane, with its origin where the apex projects onto it, `e1` along the axis's
/// projection and `e2` across it, a point `(x, y)` is on the cone when
/// `(q s + p x)^2 = cos^2(a) (s^2 + x^2 + y^2)`: `s` is the apex's height over the plane,
/// `q` and `p` the axis's components along the normal and `e1`, `a` the half angle.
/// That is `k x^2 - c^2 y^2 + 2 q s p x + (q^2 - c^2) s^2 = 0` with `c = cos(a)` and
/// `k = p^2 - c^2`: a hyperbola for `k > 0`, a parabola for `k = 0`.
fn open_conic(
    plane: &Frame,
    apex: DVec3,
    w: DVec3,
    half_angle: f64,
    window: (DVec3, DVec3),
) -> Option<Vec<Curve>> {
    let n = plane.z;
    let c = half_angle.cos();
    let q = w.dot(n);
    let along = w - n * q;
    let p = along.length();
    let k = p * p - c * c;
    if k < -1e-12 || p < 1e-12 {
        return None;
    }
    let e1 = along / p;
    let e2 = n.cross(e1);
    let s = n.dot(plane.origin - apex);
    if s.abs() < 1e-12 {
        return None;
    }
    let origin = apex + n * s;
    let at = |x: f64, y: f64| origin + e1 * x + e2 * y;
    // Points farther than this from the plane's origin are past the window.
    let (lo, hi) = window;
    let reach = ((lo + hi) * 0.5 - origin).length() + (hi - lo).length() * 0.5 + 1.0;
    let own = |x: f64| q * s + p * x > 0.0;
    let mut points = Vec::new();
    let mut weights = Vec::new();
    let mut knots = Vec::new();
    if k > 1e-9 {
        // k (x - x0)^2 - c^2 y^2 = R, with R = s^2 c^2 sin^2(a) / k.
        let x0 = -q * s * p / k;
        let big_r = s * s * c * c * (1.0 - c * c) / k;
        let (ah, bh) = ((big_r / k).sqrt(), big_r.sqrt() / c);
        if !(ah > 0.0 && bh > 0.0) {
            return None;
        }
        // The branch on the cone's own nappe.
        let sigma = if own(x0 + ah) {
            1.0
        } else if own(x0 - ah) {
            -1.0
        } else {
            return None;
        };
        let t_end = (reach / bh).asinh() + 0.5;
        let m = ((2.0 * t_end / 0.5).ceil() as usize).max(2);
        let ts: Vec<f64> = (0..=m).map(|i| -t_end + 2.0 * t_end * i as f64 / m as f64).collect();
        let point = |t: f64| at(x0 + sigma * ah * t.cosh(), bh * t.sinh());
        for (i, pair) in ts.windows(2).enumerate() {
            let (mid, half) = (0.5 * (pair[0] + pair[1]), 0.5 * (pair[1] - pair[0]));
            if i == 0 {
                points.push(point(pair[0]));
                weights.push(1.0);
                knots.extend([pair[0]; 3]);
            }
            // Where the tangents at the ends meet; its weight is cosh of half the step.
            points.push(at(x0 + sigma * ah * mid.cosh() / half.cosh(), bh * mid.sinh() / half.cosh()));
            weights.push(half.cosh());
            points.push(point(pair[1]));
            weights.push(1.0);
            knots.extend(if i + 2 == ts.len() { [pair[1]; 3].to_vec() } else { vec![pair[1]; 2] });
        }
    } else {
        // Parallel to a generator: x = (c^2 y^2 - (q^2 - c^2) s^2) / (2 q s p).
        let den = 2.0 * q * s * p;
        if den.abs() < 1e-12 {
            return None;
        }
        let x_of = |y: f64| (c * c * y * y - (q * q - c * c) * s * s) / den;
        if !own(x_of(0.0)) {
            return Some(Vec::new());
        }
        let m = 16;
        let ys: Vec<f64> = (0..=m).map(|i| -reach + 2.0 * reach * i as f64 / m as f64).collect();
        for (i, pair) in ys.windows(2).enumerate() {
            let (y0, y1) = (pair[0], pair[1]);
            if i == 0 {
                points.push(at(x_of(y0), y0));
                weights.push(1.0);
                knots.extend([y0; 3]);
            }
            // A parabola is a polynomial quadratic: its middle control point is where
            // the end tangents meet, half way along in y.
            let slope = c * c * y0 / den * 2.0;
            let half = 0.5 * (y1 - y0);
            points.push(at(x_of(y0) + slope * half, y0 + half));
            weights.push(1.0);
            points.push(at(x_of(y1), y1));
            weights.push(1.0);
            knots.extend(if i + 2 == ys.len() { [y1; 3].to_vec() } else { vec![y1; 2] });
        }
    }
    let spline = crate::spline::Spline::new(2, knots, points, weights).ok()?;
    Some(vec![Curve::Spline(std::sync::Arc::new(spline))])
}

fn cone_surface(frame: &Frame, radius: f64, half_angle: f64) -> Surface {
    Surface::Cone { frame: *frame, radius, half_angle, apex: false }
}

/// Two surfaces of revolution about the same axis, each given as a cone (a
/// cylinder has `half_angle` 0): they meet in circles where their radii agree.
fn coaxial_cones(a: &Frame, ra: f64, ha: f64, b: &Frame, rb: f64, hb: f64, tol: f64) -> Result<Ssi> {
    let d = b.origin - a.origin;
    if a.z.cross(b.z).length() > PARALLEL || (d - a.z * d.dot(a.z)).length() > tol {
        let sa = cone_surface(a, ra, ha);
        let sb =
            if hb == 0.0 { Surface::Cylinder { frame: *b, radius: rb } } else { cone_surface(b, rb, hb) };
        return Ok(Ssi::Curves(crate::ssi::intersect(&sa, &sb)?));
    }
    // Heights along a's axis: b's radius is rb + sign * (z - z0) * tan(hb).
    let sign = a.z.dot(b.z).signum();
    let z0 = d.dot(a.z);
    let (ta, tb) = (ha.tan(), hb.tan() * sign);
    let slope = ta - tb;
    if slope.abs() < PARALLEL {
        return Ok(Ssi::None);
    }
    let z = (rb - z0 * tb - ra) / slope;
    let radius = ra + z * ta;
    if radius <= tol || rb + (z - z0) * tb <= tol {
        return Ok(Ssi::None);
    }
    Ok(Ssi::Curves(vec![Curve::Circle { frame: a.with_origin(a.origin + a.z * z), radius }]))
}

fn plane_plane(a: &Frame, b: &Frame) -> Ssi {
    let dir = a.z.cross(b.z);
    let len = dir.length();
    if len < PARALLEL {
        return Ssi::None;
    }
    let dir = dir / len;
    // Point on both planes closest to a's origin.
    let da = a.origin.dot(a.z);
    let db = b.origin.dot(b.z);
    let n1n2 = a.z.dot(b.z);
    let det = 1.0 - n1n2 * n1n2;
    let c1 = (da - db * n1n2) / det;
    let c2 = (db - da * n1n2) / det;
    let p = a.z * c1 + b.z * c2;
    let origin = p + dir * (a.origin - p).dot(dir);
    Ssi::Curves(vec![Curve::Line { origin, dir }])
}

fn plane_cylinder(plane: &Frame, cyl: &Frame, r: f64, tol: f64) -> Result<Ssi> {
    let n = plane.z;
    let axis = cyl.z;
    let cos = n.dot(axis);
    if cos.abs() < PARALLEL {
        // Plane parallel to the axis: zero, one or two lines.
        let d = (cyl.origin - plane.origin).dot(n);
        if d.abs() > r + tol {
            return Ok(Ssi::None);
        }
        let foot = cyl.origin - n * d;
        let side = n.cross(axis).normalize();
        let h2 = r * r - d * d;
        if h2 <= tol * tol || (r - d.abs()) < tol {
            return Ok(Ssi::Curves(vec![Curve::Line { origin: foot, dir: axis }]));
        }
        let h = h2.sqrt();
        return Ok(Ssi::Curves(vec![
            Curve::Line { origin: foot + side * h, dir: axis },
            Curve::Line { origin: foot - side * h, dir: axis },
        ]));
    }
    // Where the axis pierces the plane.
    let t = (plane.origin - cyl.origin).dot(n) / cos;
    let center = cyl.origin + axis * t;
    if (1.0 - cos.abs()) < PARALLEL {
        // Perpendicular: a circle parameterised like the cylinder itself.
        return Ok(Ssi::Curves(vec![Curve::Circle { frame: cyl.with_origin(center), radius: r }]));
    }
    let minor = axis.cross(n).normalize();
    let major = n.cross(minor).normalize();
    let frame = Frame { origin: center, x: major, y: minor, z: major.cross(minor) };
    Ok(Ssi::Curves(vec![Curve::Ellipse { frame, a: r / cos.abs(), b: r }]))
}

fn cylinder_cylinder(a: &Frame, ra: f64, b: &Frame, rb: f64, tol: f64) -> Result<Ssi> {
    let cross = a.z.cross(b.z);
    if cross.length() > PARALLEL {
        return crossing_cylinders(a, ra, b, rb, tol);
    }
    // Parallel axes: intersect the circular cross-sections.
    let la = DVec2::ZERO;
    let lb3 = a.to_local(b.origin);
    let lb = DVec2::new(lb3.x, lb3.y);
    let dv = lb - la;
    let d = dv.length();
    if d < tol {
        return Ok(Ssi::None); // Coaxial with different radii.
    }
    if d > ra + rb + tol || d < (ra - rb).abs() - tol {
        return Ok(Ssi::None);
    }
    let x = (d * d + ra * ra - rb * rb) / (2.0 * d);
    let h2 = ra * ra - x * x;
    let u = dv / d;
    let base = u * x;
    let pts: Vec<DVec2> = if h2 <= tol * tol {
        vec![base]
    } else {
        let h = h2.sqrt();
        vec![base + u.perp() * h, base - u.perp() * h]
    };
    Ok(Ssi::Curves(pts.into_iter().map(|p| Curve::Line { origin: a.to_world(p), dir: a.z }).collect()))
}

/// Cylinders whose axes are not parallel. The case that edge blends need,
/// equal radii with intersecting axes, meets in two plane ellipses: the planes
/// through the axes' crossing point with normals `a1 - a2` and `a1 + a2`.
/// Anything else is a general quartic curve.
fn crossing_cylinders(a: &Frame, ra: f64, b: &Frame, rb: f64, tol: f64) -> Result<Ssi> {
    // Anything but equal radii with meeting axes is a quartic, traced in general.
    let general = || {
        Ok(Ssi::Curves(crate::ssi::intersect(
            &Surface::Cylinder { frame: *a, radius: ra },
            &Surface::Cylinder { frame: *b, radius: rb },
        )?))
    };
    if (ra - rb).abs() > tol {
        return general();
    }
    let n = a.z.cross(b.z);
    let d = b.origin - a.origin;
    if d.dot(n).abs() / n.length() > tol {
        return general();
    }
    // Crossing point: a.origin + a.z * s with s from the closest-point solve.
    let s = d.cross(b.z).dot(n) / n.length_squared();
    let p = a.origin + a.z * s;
    let mut curves = Vec::new();
    for normal in [a.z - b.z, a.z + b.z] {
        let Ok(frame) = Frame::new(p, normal, a.z.cross(normal).normalize_or(a.x)) else {
            continue;
        };
        if let Ssi::Curves(cs) = plane_cylinder(&frame, a, ra, tol)? {
            curves.extend(cs);
        }
    }
    Ok(Ssi::Curves(curves))
}

/// Result of intersecting a curve piece with a surface.
#[derive(Debug, Clone, PartialEq)]
pub enum CurveHit {
    /// Parameters, within the piece's range, where the curve crosses or
    /// touches the surface.
    Params(Vec<f64>),
    /// The whole curve lies on the surface.
    LiesOn,
}

/// Intersects the piece of `curve` between `t0` and `t1` with `surface`.
pub fn curve_surface(curve: &Curve, t0: f64, t1: f64, surface: &Surface, tol: f64) -> CurveHit {
    let (lo, hi) = (t0.min(t1), t0.max(t1));
    let eps = match curve {
        Curve::Line { .. } => tol,
        _ => 1e-9,
    };
    let in_range = |t: &f64| *t >= lo - eps && *t <= hi + eps;
    // Lies on: check a few samples.
    let lies_on = (0..=4).all(|i| {
        let t = lo + (hi - lo) * i as f64 / 4.0;
        surface.distance(curve.eval(t)) < tol
    });
    if lies_on {
        return CurveHit::LiesOn;
    }
    let params: Vec<f64> = match (curve, surface) {
        (Curve::Line { origin, dir }, Surface::Plane { frame }) => {
            let den = dir.dot(frame.z);
            if den.abs() < PARALLEL { Vec::new() } else { vec![(frame.origin - *origin).dot(frame.z) / den] }
        }
        (Curve::Line { origin, dir }, Surface::Cylinder { frame, radius }) => {
            line_cylinder(*origin, *dir, frame, *radius, tol)
        }
        (Curve::Line { origin, dir }, Surface::Cone { frame, radius, half_angle, .. }) => {
            line_cone(*origin, *dir, frame, *radius, *half_angle, tol)
        }
        (Curve::Circle { frame: cf, radius }, Surface::Plane { frame }) => {
            // (c + r cos t x + r sin t y - o) . n = 0
            let n = frame.z;
            trig_roots(radius * cf.x.dot(n), radius * cf.y.dot(n), (cf.origin - frame.origin).dot(n), tol)
        }
        (Curve::Ellipse { frame: cf, a, b }, Surface::Plane { frame }) => {
            let n = frame.z;
            trig_roots(a * cf.x.dot(n), b * cf.y.dot(n), (cf.origin - frame.origin).dot(n), tol)
        }
        (_, Surface::Cylinder { .. } | Surface::Cone { .. }) => numeric_roots(curve, lo, hi, surface, tol),
        (Curve::Line { origin, dir }, Surface::Torus { frame, major, minor, .. }) => {
            // Only the stretch of the line inside the torus's bounding sphere can hit it.
            let (o, r) = (*origin - frame.origin, major.abs() + minor);
            let b = o.dot(*dir);
            let disc = b * b - (o.length_squared() - r * r);
            if disc <= 0.0 {
                Vec::new()
            } else {
                let (a, c) = ((-b - disc.sqrt()).max(lo), (-b + disc.sqrt()).min(hi));
                if a < c { numeric_roots(curve, a, c, surface, tol) } else { Vec::new() }
            }
        }
        (_, Surface::Torus { .. }) => numeric_roots(curve, lo, hi, surface, tol),
        (Curve::Line { origin, dir }, Surface::Sphere { frame, radius }) => {
            let r = *origin - frame.origin;
            let (b, c) = (dir.dot(r), r.dot(r) - radius * radius);
            let disc = b * b - c;
            if disc < -tol * tol {
                Vec::new()
            } else if disc <= tol * tol {
                vec![-b]
            } else {
                vec![-b - disc.sqrt(), -b + disc.sqrt()]
            }
        }
        (_, Surface::Sphere { .. }) => numeric_roots(curve, lo, hi, surface, tol),
        (Curve::Line { origin, dir }, Surface::BSpline(s)) => s.line_hits(*origin, *dir, lo, hi),
        (_, Surface::BSpline(_)) => numeric_roots(curve, lo, hi, surface, tol),
        (Curve::Spline(_), Surface::Plane { .. }) => numeric_roots(curve, lo, hi, surface, tol),
    };
    let mut out: Vec<f64> = Vec::new();
    for t in params {
        // Bring periodic parameters into the piece's range.
        let t = if curve.is_periodic() { curve.param_in_range(curve.eval(t), lo, hi) } else { t };
        if in_range(&t) && surface.distance(curve.eval(t)) < tol * 10.0 {
            let t = t.clamp(lo, hi);
            if !out.iter().any(|o| (curve.eval(*o) - curve.eval(t)).length() < tol) {
                out.push(t);
            }
        }
    }
    CurveHit::Params(out)
}

fn line_cylinder(o: DVec3, d: DVec3, cyl: &Frame, r: f64, tol: f64) -> Vec<f64> {
    let lo = cyl.to_local(o);
    let ld = DVec3::new(d.dot(cyl.x), d.dot(cyl.y), d.dot(cyl.z));
    let a = ld.x * ld.x + ld.y * ld.y;
    if a < PARALLEL {
        return Vec::new();
    }
    let b = 2.0 * (lo.x * ld.x + lo.y * ld.y);
    let c = lo.x * lo.x + lo.y * lo.y - r * r;
    let disc = b * b - 4.0 * a * c;
    // Distance from the axis to the line, for tangency.
    let closest = -b / (2.0 * a);
    let p = lo + ld * closest;
    let dist = DVec2::new(p.x, p.y).length();
    if dist > r + tol {
        return Vec::new();
    }
    if disc <= 0.0 || (r - dist) < tol {
        return vec![closest];
    }
    let sq = disc.sqrt();
    vec![(-b - sq) / (2.0 * a), (-b + sq) / (2.0 * a)]
}

fn line_cone(o: DVec3, d: DVec3, cone: &Frame, r: f64, half_angle: f64, tol: f64) -> Vec<f64> {
    // x^2 + y^2 = (r + k z)^2 on the line o + d t, in the cone's frame.
    let k = half_angle.tan();
    let lo = cone.to_local(o);
    let ld = DVec3::new(d.dot(cone.x), d.dot(cone.y), d.dot(cone.z));
    let (w0, w1) = (r + k * lo.z, k * ld.z);
    let a = ld.x * ld.x + ld.y * ld.y - w1 * w1;
    let b = 2.0 * (lo.x * ld.x + lo.y * ld.y - w0 * w1);
    let c = lo.x * lo.x + lo.y * lo.y - w0 * w0;
    let mut roots = Vec::new();
    if a.abs() < PARALLEL {
        if b.abs() > PARALLEL {
            roots.push(-c / b);
        }
    } else {
        let disc = b * b - 4.0 * a * c;
        if disc >= 0.0 {
            let sq = disc.sqrt();
            roots.push((-b - sq) / (2.0 * a));
            if sq > 1e-12 {
                roots.push((-b + sq) / (2.0 * a));
            }
        } else if disc > -tol * tol * a.abs() {
            roots.push(-b / (2.0 * a));
        }
    }
    // Keep hits on the cone's own nappe, not its mirror past the apex.
    roots.retain(|t| w0 + w1 * t > -tol);
    roots
}

/// Roots of `a cos t + b sin t + c = 0` in `(-PI, PI]`.
fn trig_roots(a: f64, b: f64, c: f64, tol: f64) -> Vec<f64> {
    let r = (a * a + b * b).sqrt();
    if r < PARALLEL {
        return Vec::new();
    }
    let phi = b.atan2(a);
    let k = -c / r;
    if k.abs() > 1.0 + tol / r.max(1.0) {
        return Vec::new();
    }
    let k = k.clamp(-1.0, 1.0);
    let alpha = k.acos();
    if alpha < 1e-7 || (PI - alpha) < 1e-7 {
        return vec![phi + alpha];
    }
    vec![phi + alpha, phi - alpha]
}

/// Roots of the signed distance to a curved surface along a curve, by sampling and
/// bisection. Tangent touches are found from sampled minima.
fn numeric_roots(curve: &Curve, lo: f64, hi: f64, surface: &Surface, tol: f64) -> Vec<f64> {
    let f = |t: f64| {
        let p = curve.eval(t);
        match surface {
            Surface::Cylinder { frame, radius } => {
                let l = frame.to_local(p);
                DVec2::new(l.x, l.y).length() - radius
            }
            Surface::Cone { .. } => surface.cone_offset(p),
            Surface::Torus { .. } => surface.torus_offset(p),
            Surface::Sphere { frame, radius } => (p - frame.origin).length() - radius,
            // Signed along the normal at the nearest point.
            Surface::BSpline(s) => {
                let st = s.closest(p);
                (p - s.eval_st(st)).dot(s.normal_st(st))
            }
            Surface::Plane { frame } => (p - frame.origin).dot(frame.z),
        }
    };
    let n = if matches!(curve, Curve::Spline(_)) || matches!(surface, Surface::Torus { .. }) {
        1024
    } else {
        256
    };
    let span = match curve.period() {
        Some(per) if (hi - lo) >= per - 1e-12 => per,
        _ => hi - lo,
    };
    let ts: Vec<f64> = (0..=n).map(|i| lo + span * i as f64 / n as f64).collect();
    let fs: Vec<f64> = ts.iter().map(|t| f(*t)).collect();
    let bisect = |t0: f64, t1: f64, f0: f64| {
        let (mut a, mut b, mut fa) = (t0, t1, f0);
        for _ in 0..80 {
            let m = 0.5 * (a + b);
            let fm = f(m);
            if fm.signum() == fa.signum() {
                a = m;
                fa = fm;
            } else {
                b = m;
            }
        }
        0.5 * (a + b)
    };
    let mut roots = Vec::new();
    let mut i = 0;
    while i <= n {
        if fs[i].abs() < tol {
            // A run of samples within `tol` of the surface is one meeting: where the curve
            // crosses inside it, or else where it comes closest. (A curve leaving a
            // surface it touches with no curvature to spare, as a curvature-continuous
            // round's edge does, stays within `tol` of it for a while.)
            let mut j = i;
            while j < n && fs[j + 1].abs() < tol {
                j += 1;
            }
            // A run reaching an end of the piece is the curve touching at that end (where
            // it meets the face it leaves).
            let crossing =
                (i..j).find(|&k| fs[k] != 0.0 && fs[k + 1] != 0.0 && fs[k].signum() != fs[k + 1].signum());
            roots.push(match crossing {
                _ if i == 0 => ts[0],
                _ if j == n => ts[n],
                Some(k) => bisect(ts[k], ts[k + 1], fs[k]),
                None => (i..=j).min_by(|&a, &b| fs[a].abs().total_cmp(&fs[b].abs())).map_or(ts[i], |k| ts[k]),
            });
            i = j + 1;
            continue;
        }
        if i < n && fs[i].signum() != fs[i + 1].signum() && fs[i + 1].abs() >= tol {
            roots.push(bisect(ts[i], ts[i + 1], fs[i]));
        }
        i += 1;
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn plane(origin: DVec3, n: DVec3) -> Surface {
        Surface::Plane {
            frame: Frame::new(origin, n, if n.x.abs() < 0.9 { DVec3::X } else { DVec3::Y }).expect("frame"),
        }
    }

    fn cyl(origin: DVec3, axis: DVec3, r: f64) -> Surface {
        Surface::Cylinder {
            frame: Frame::new(origin, axis, if axis.x.abs() < 0.9 { DVec3::X } else { DVec3::Y })
                .expect("frame"),
            radius: r,
        }
    }

    fn on_both(c: &Curve, a: &Surface, b: &Surface) {
        for i in 0..16 {
            let p = c.eval(-3.0 + 6.0 * i as f64 / 15.0);
            assert!(a.distance(p) < 1e-9 && b.distance(p) < 1e-9, "{p:?}");
        }
    }

    #[test]
    fn ball_on_the_tube_touches_along_its_section() {
        // A ball of the tube's radius centred on the tube's centre circle touches the torus
        // along the tube's cross-section there: for a ring torus, and for an apple, horn
        // and lemon, where that circle runs through both poles.
        let frame =
            Frame::new(DVec3::new(1.0, -2.0, 0.5), DVec3::new(0.0, 1.0, 1.0), DVec3::X).expect("frame");
        for (major, minor) in [(6.0, 1.5), (1.0, 2.0), (2.0, 2.0), (-1.0, 2.0)] {
            let torus = Surface::Torus { frame, major, minor, v_mid: 0.0 };
            let dir = frame.x * 0.6 + frame.y * 0.8;
            let centre = frame.origin + dir * major.abs();
            let ball = Surface::Sphere { frame: Frame::world().with_origin(centre), radius: minor };
            let Ok(Ssi::Curves(cs)) = surfaces(&torus, &ball, 1e-9) else { panic!("{major}: no curves") };
            assert_eq!(cs.len(), 1);
            let Curve::Circle { frame: c, radius } = cs[0] else { panic!("not a circle") };
            assert!((c.origin - centre).length() < 1e-12 && (radius - minor).abs() < 1e-12);
            // On the ball and the whole torus (past the poles of a pinched one the circle
            // runs on the other sheet, which the torus's distance does not measure to):
            // (rho^2 + z^2 + R^2 - r^2)^2 = 4 R^2 rho^2.
            for k in 0..16 {
                let p = cs[0].eval(k as f64 * TAU / 16.0);
                let l = frame.to_local(p);
                let rho2 = l.x * l.x + l.y * l.y;
                let lhs = rho2 + l.z * l.z + major * major - minor * minor;
                assert!((lhs * lhs - 4.0 * major * major * rho2).abs() < 1e-9 && ball.distance(p) < 1e-12);
            }
            // In the plane through the axis and the centre.
            assert!(c.z.dot(frame.z).abs() < 1e-12 && c.z.dot(dir).abs() < 1e-12);
        }
    }

    #[test]
    fn plane_plane_line_lies_on_both() {
        let a = plane(DVec3::new(0.0, 0.0, 2.0), DVec3::Z);
        let b = plane(DVec3::new(3.0, 0.0, 0.0), DVec3::new(1.0, 1.0, 0.0));
        let Ok(Ssi::Curves(c)) = surfaces(&a, &b, 1e-6) else { panic!() };
        assert_eq!(c.len(), 1);
        on_both(&c[0], &a, &b);
    }

    #[test]
    fn coplanar_and_parallel_planes() {
        let a = plane(DVec3::ZERO, DVec3::Z);
        let b = plane(DVec3::new(5.0, 1.0, 0.0), DVec3::NEG_Z);
        assert_eq!(surfaces(&a, &b, 1e-6), Ok(Ssi::Coincident));
        let c = plane(DVec3::new(0.0, 0.0, 1.0), DVec3::Z);
        assert_eq!(surfaces(&a, &c, 1e-6), Ok(Ssi::None));
    }

    #[test]
    fn plane_cylinder_cases() {
        let c = cyl(DVec3::ZERO, DVec3::Z, 2.0);
        for (p, n, count) in [
            (plane(DVec3::new(0.0, 0.0, 3.0), DVec3::Z), 0, 1),
            (plane(DVec3::new(1.0, 0.0, 0.0), DVec3::X), 1, 2),
            (plane(DVec3::new(2.0, 0.0, 0.0), DVec3::X), 2, 1),
            (plane(DVec3::ZERO, DVec3::new(1.0, 0.0, 1.0)), 3, 1),
        ] {
            let Ok(Ssi::Curves(cs)) = surfaces(&p, &c, 1e-6) else { panic!("case {n}") };
            assert_eq!(cs.len(), count, "case {n}");
            for curve in &cs {
                on_both(curve, &p, &c);
            }
        }
        let far = plane(DVec3::new(5.0, 0.0, 0.0), DVec3::X);
        assert_eq!(surfaces(&far, &c, 1e-6), Ok(Ssi::None));
    }

    #[test]
    fn parallel_cylinders() {
        let a = cyl(DVec3::ZERO, DVec3::Z, 2.0);
        let b = cyl(DVec3::new(3.0, 0.0, 5.0), DVec3::Z, 2.0);
        let Ok(Ssi::Curves(cs)) = surfaces(&a, &b, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 2);
        for c in &cs {
            on_both(c, &a, &b);
        }
        // Unequal radii crossing: two traced loops where the thin one goes through.
        let skew = cyl(DVec3::new(0.0, 0.0, 3.0), DVec3::X, 1.0);
        let Ok(Ssi::Curves(cs)) = surfaces(&a, &skew, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 2);
        // Equal radii, axes meeting at a right angle: two ellipses.
        let cross = cyl(DVec3::new(-5.0, 0.0, 3.0), DVec3::X, 2.0);
        let Ok(Ssi::Curves(cs)) = surfaces(&a, &cross, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 2);
        for c in &cs {
            on_both(c, &a, &cross);
        }
    }

    fn cone(half_angle: f64) -> Surface {
        Surface::Cone { frame: Frame::world(), radius: 2.0, half_angle, apex: false }
    }

    #[test]
    fn planes_steeper_than_a_cone_meet_it_in_open_conics() {
        let c = cone(0.4);
        let window = (DVec3::splat(-20.0), DVec3::splat(20.0));
        // Parallel to the axis, off it: one hyperbola branch (on the cone's own nappe).
        // Tilted to the side's slope: a parabola.
        for p in [
            plane(DVec3::new(0.7, 0.0, 0.0), DVec3::X),
            plane(DVec3::new(0.5, 0.3, 2.0), DVec3::new(1.0, 0.0, 0.2)),
            plane(DVec3::new(1.0, 0.0, 0.0), DVec3::new(0.4f64.cos(), 0.0, -0.4f64.sin())),
        ] {
            let Ok(Ssi::Curves(cs)) = surfaces_within(&p, &c, 1e-6, Some(window)) else { panic!("{p:?}") };
            assert_eq!(cs.len(), 1, "{p:?}");
            let Curve::Spline(sp) = &cs[0] else { panic!("not a spline") };
            let (lo, hi) = sp.domain();
            for i in 0..=400 {
                let x = sp.eval(lo + (hi - lo) * i as f64 / 400.0);
                assert!(c.distance(x) < 1e-9 * (1.0 + x.length()), "off the cone by {}", c.distance(x));
                assert!(p.distance(x) < 1e-9 * (1.0 + x.length()), "off the plane by {}", p.distance(x));
                // On the cone's own nappe (radius 1 at z = 0, growing with z).
                let Surface::Cone { frame, radius, half_angle, .. } = c else { unreachable!() };
                assert!(radius + frame.to_local(x).z * half_angle.tan() > -1e-9);
            }
            // Long enough to leave the window at both ends.
            for end in [sp.eval(lo), sp.eval(hi)] {
                assert!(end.abs().max_element() > 20.0, "{end}");
            }
        }
        // Without a window the open curve is still refused.
        let p = plane(DVec3::new(0.7, 0.0, 0.0), DVec3::X);
        assert!(surfaces(&p, &c, 1e-6).is_err());
    }

    #[test]
    fn plane_cone_cases() {
        let c = cone(0.4);
        // Across the axis: a circle.
        let p = plane(DVec3::new(0.0, 0.0, 1.5), DVec3::Z);
        let Ok(Ssi::Curves(cs)) = surfaces(&p, &c, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 1);
        on_both(&cs[0], &p, &c);
        // Past the apex there is nothing.
        let below = plane(DVec3::new(0.0, 0.0, -10.0), DVec3::Z);
        assert_eq!(surfaces(&below, &c, 1e-6), Ok(Ssi::None));
        // Through the axis: two generators.
        let through = plane(DVec3::ZERO, DVec3::X);
        let Ok(Ssi::Curves(cs)) = surfaces(&through, &c, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 2);
        for curve in &cs {
            for t in [0.5, 2.0, 5.0] {
                let p = curve.eval(t);
                assert!(c.distance(p) < 1e-9 && through.distance(p) < 1e-9);
            }
        }
        // An oblique plane cutting every generator: one closed traced curve.
        let oblique = plane(DVec3::ZERO, DVec3::new(1.0, 0.0, 1.0));
        let Ok(Ssi::Curves(cs)) = surfaces(&oblique, &c, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 1);
        assert!(matches!(cs[0], Curve::Spline(_)));
    }

    #[test]
    fn coaxial_cone_cases() {
        let c = cone(0.4);
        let cy = cyl(DVec3::new(0.0, 0.0, 7.0), DVec3::NEG_Z, 3.0);
        let Ok(Ssi::Curves(cs)) = surfaces(&c, &cy, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 1);
        on_both(&cs[0], &c, &cy);
        let other = Surface::Cone {
            frame: Frame { origin: DVec3::new(0.0, 0.0, 4.0), x: DVec3::X, y: DVec3::NEG_Y, z: DVec3::NEG_Z },
            radius: 2.5,
            half_angle: 0.2,
            apex: false,
        };
        let Ok(Ssi::Curves(cs)) = surfaces(&c, &other, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 1);
        on_both(&cs[0], &c, &other);
        assert_eq!(surfaces(&c, &c, 1e-6), Ok(Ssi::Coincident));
    }

    #[test]
    fn torus_cases() {
        let t = Surface::Torus { frame: Frame::world(), major: 6.0, minor: 1.5, v_mid: 0.0 };
        let on_torus = |cs: &[Curve], other: &Surface| {
            for c in cs {
                // Traced curves are fitted to 1e-7, closed forms are exact.
                let ((a, b), tol) = match c {
                    Curve::Spline(sp) => (sp.domain(), 1e-7),
                    _ => ((0.0, 5.5), 1e-9),
                };
                for i in 0..12 {
                    let p = c.eval(a + (b - a) * i as f64 / 11.0);
                    assert!(t.distance(p) < tol && other.distance(p) < tol, "{p:?}");
                }
            }
        };
        // Across the axis through the tube: an outer and an inner circle.
        let across = plane(DVec3::new(0.0, 0.0, 0.5), DVec3::Z);
        let Ok(Ssi::Curves(cs)) = surfaces(&across, &t, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 2);
        on_torus(&cs, &across);
        assert_eq!(surfaces(&plane(DVec3::new(0.0, 0.0, 3.0), DVec3::Z), &t, 1e-6), Ok(Ssi::None));
        // Through the axis: the tube's two cross-sections.
        let through = plane(DVec3::ZERO, DVec3::Y);
        let Ok(Ssi::Curves(cs)) = surfaces(&t, &through, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 2);
        on_torus(&cs, &through);
        // A coaxial cylinder and cone through the tube.
        let c = cyl(DVec3::ZERO, DVec3::Z, 6.5);
        let Ok(Ssi::Curves(cs)) = surfaces(&c, &t, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 2);
        on_torus(&cs, &c);
        let k = Surface::Cone { frame: Frame::world(), radius: 6.0, half_angle: 0.3, apex: false };
        let Ok(Ssi::Curves(cs)) = surfaces(&t, &k, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 2);
        on_torus(&cs, &k);
        // Off its axis, traced on the torus as an exact patch: a pin through the tube
        // along x crosses the tube at both ends (four loops), a tilted plane through the
        // centre cuts it too.
        let pin = cyl(DVec3::new(6.0, 0.0, 0.0), DVec3::X, 0.5);
        let Ok(Ssi::Curves(cs)) = surfaces(&t, &pin, 1e-6) else { panic!() };
        assert_eq!(cs.len(), 4);
        on_torus(&cs, &pin);
        let tilt = plane(DVec3::ZERO, DVec3::new(1.0, 0.0, 1.0));
        let Ok(Ssi::Curves(cs)) = surfaces(&t, &tilt, 1e-6) else { panic!() };
        assert!(!cs.is_empty());
        on_torus(&cs, &tilt);
    }

    #[test]
    fn line_cone_hits() {
        let c = cone(0.4);
        let line = Curve::Line { origin: DVec3::new(-10.0, 0.3, 1.0), dir: DVec3::X };
        let CurveHit::Params(ts) = curve_surface(&line, 0.0, 20.0, &c, 1e-6) else { panic!() };
        assert_eq!(ts.len(), 2);
        for t in ts {
            assert!(c.distance(line.eval(t)) < 1e-9);
        }
        // A line along the axis meets only the cone's own nappe, at its apex.
        let axis = Curve::Line { origin: DVec3::new(0.0, 0.0, -20.0), dir: DVec3::Z };
        let CurveHit::Params(ts) = curve_surface(&axis, 0.0, 40.0, &c, 1e-6) else { panic!() };
        assert!(ts.len() <= 1);
    }

    #[test]
    fn curve_surface_hits() {
        let line = Curve::Line { origin: DVec3::new(-10.0, 0.5, 0.0), dir: DVec3::X };
        let c = cyl(DVec3::ZERO, DVec3::Z, 2.0);
        let CurveHit::Params(ts) = curve_surface(&line, 0.0, 20.0, &c, 1e-6) else { panic!() };
        assert_eq!(ts.len(), 2);
        let circle = Curve::Circle { frame: Frame::world(), radius: 3.0 };
        let p = plane(DVec3::new(1.0, 0.0, 0.0), DVec3::X);
        let CurveHit::Params(ts) = curve_surface(&circle, 0.0, TAU, &p, 1e-6) else { panic!() };
        assert_eq!(ts.len(), 2);
        for t in ts {
            assert!((circle.eval(t).x - 1.0).abs() < 1e-9);
        }
        // A circle crossing a cylinder of another axis, found numerically.
        let side = cyl(DVec3::new(3.0, 0.0, 0.0), DVec3::Z, 1.0);
        let CurveHit::Params(ts) = curve_surface(&circle, 0.0, TAU, &side, 1e-6) else { panic!() };
        assert_eq!(ts.len(), 2);
        let on = plane(DVec3::ZERO, DVec3::Z);
        assert_eq!(curve_surface(&circle, 0.0, TAU, &on, 1e-6), CurveHit::LiesOn);
    }
}
